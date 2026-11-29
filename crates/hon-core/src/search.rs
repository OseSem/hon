use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use futures::future::join_all;

use crate::model::{ChapterNo, ChapterRef, MangaRef, SourceId, normalize_title};
use crate::sources::Source;

const SOURCE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_GROUPS: usize = 8;

#[derive(Clone, Debug)]
pub struct SourceSummary {
    pub manga: MangaRef,
    pub chapters: Vec<ChapterRef>,
    pub latest: Option<ChapterNo>,
    pub gaps: Vec<(u32, u32)>,
    pub updated: Option<jiff::Timestamp>,
}

impl SourceSummary {
    pub fn new(manga: MangaRef, chapters: Vec<ChapterRef>) -> SourceSummary {
        SourceSummary {
            latest: chapters.iter().map(|c| c.number).max(),
            gaps: find_gaps(&chapters),
            updated: chapters.iter().filter_map(|c| c.published).max(),
            manga,
            chapters,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TitleGroup {
    /// Every normalized title and alt title of every member; the display title's first.
    /// The database finds the series by any of them.
    pub keys: Vec<String>,
    pub title: String,
    /// Sorted by `latest` descending.
    pub sources: Vec<SourceSummary>,
    /// Sources that failed, so they may have this title too.
    pub unavailable: Vec<SourceId>,
}

impl TitleGroup {
    pub fn source(&self, id: &SourceId) -> Option<&SourceSummary> {
        self.sources.iter().find(|s| s.manga.source == *id)
    }

    pub fn best_source(&self) -> SourceId {
        self.sources[0].manga.source.clone()
    }
}

#[derive(Debug)]
pub struct SearchOutcome {
    pub groups: Vec<TitleGroup>,
    pub failures: Vec<(SourceId, String)>,
}

async fn timed<T>(fut: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::time::timeout(SOURCE_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| Err(anyhow!("timed out after {}s", SOURCE_TIMEOUT.as_secs())))
}

/// The error chain, except a rejected TLS certificate, whose OS error means nothing to
/// people; it's nearly always a network filter or antivirus intercepting HTTPS.
fn describe(e: &anyhow::Error) -> String {
    let full = format!("{e:#}");
    if full.contains("invalid peer certificate") {
        return "certificate rejected (a school or work network filter, or antivirus, may be in the way)".into();
    }
    full
}

pub async fn search_all(sources: &[Arc<dyn Source>], query: &str) -> SearchOutcome {
    let mut failures = Vec::new();
    let mut failed_search = Vec::new();
    let mut results = Vec::new();
    let searches = join_all(
        sources
            .iter()
            .map(|s| async move { (s.id(), timed(s.search(query)).await) }),
    )
    .await;
    for (id, res) in searches {
        match res {
            Ok(found) => results.extend(found),
            Err(e) => {
                failed_search.push(id.clone());
                failures.push((id, describe(&e)));
            }
        }
    }

    let mut grouped = group(results);
    rank(&mut grouped, query);
    grouped.truncate(MAX_GROUPS);

    let fetches = grouped.iter().enumerate().flat_map(|(gi, candidate)| {
        candidate.members.iter().filter_map(move |m| {
            let src = sources.iter().find(|s| s.id() == m.source)?;
            Some(async move { (gi, m, timed(src.chapters(m)).await) })
        })
    });
    let mut summaries: Vec<Vec<SourceSummary>> = vec![Vec::new(); grouped.len()];
    let mut unavailable: Vec<Vec<SourceId>> = vec![failed_search; grouped.len()];
    for (gi, manga, res) in join_all(fetches).await {
        match res {
            Ok(chapters) => summaries[gi].push(SourceSummary::new(manga.clone(), chapters)),
            Err(e) => {
                unavailable[gi].push(manga.source.clone());
                failures.push((manga.source.clone(), describe(&e)));
            }
        }
    }

    let groups = grouped
        .into_iter()
        .zip(summaries)
        .zip(unavailable)
        .filter(|((_, sources), _)| !sources.is_empty())
        .map(|((candidate, mut sources), unavailable)| {
            sources.sort_by_key(|s| Reverse(s.latest));
            TitleGroup {
                keys: candidate.keys,
                title: candidate.title,
                sources,
                unavailable,
            }
        })
        .collect();
    SearchOutcome { groups, failures }
}

/// The group for a title whose entries on its sources are already known, as remembered
/// from an earlier search: each entry's chapters fetched again, nothing searched. `None`
/// when none of the sources answered.
pub async fn known(entries: &[(Arc<dyn Source>, MangaRef)], title: &str) -> Option<TitleGroup> {
    let fetches = entries
        .iter()
        .map(|(src, m)| async move { (m, timed(src.chapters(m)).await) });
    let mut sources = Vec::new();
    let mut unavailable = Vec::new();
    for (manga, res) in join_all(fetches).await {
        match res {
            Ok(chapters) => sources.push(SourceSummary::new(manga.clone(), chapters)),
            Err(_) => unavailable.push(manga.source.clone()),
        }
    }
    if sources.is_empty() {
        return None;
    }
    sources.sort_by_key(|s| Reverse(s.latest));
    let mut keys = vec![normalize_title(title)];
    for key in entries.iter().flat_map(|(_, m)| title_keys(m)) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Some(TitleGroup {
        keys,
        title: title.to_string(),
        sources,
        unavailable,
    })
}

fn title_keys(m: &MangaRef) -> impl Iterator<Item = String> + '_ {
    std::iter::once(&m.title)
        .chain(&m.alt_titles)
        .map(|t| normalize_title(t))
        .filter(|k| !k.is_empty())
}

/// Search results from several sources that name the same title.
#[derive(Debug)]
struct Candidate {
    /// The display title's normalized key first, then the rest sorted.
    keys: Vec<String>,
    title: String,
    members: Vec<MangaRef>,
    /// The best position any member had in its own source's results.
    rank: usize,
}

/// Groups results (in source registration order), ordered by first appearance.
fn group(results: Vec<MangaRef>) -> Vec<Candidate> {
    let mut groups: Vec<(BTreeSet<String>, Vec<MangaRef>, usize)> = Vec::new();
    let mut seen: HashMap<SourceId, usize> = HashMap::new();
    for m in results {
        let position = seen.entry(m.source.clone()).or_default();
        let rank = *position;
        *position += 1;
        let keys: BTreeSet<String> = title_keys(&m).collect();
        let existing = groups.iter_mut().find(|(gkeys, members, _)| {
            members.iter().all(|o| o.source != m.source) && !gkeys.is_disjoint(&keys)
        });
        match existing {
            Some((gkeys, members, best)) => {
                gkeys.extend(keys);
                members.push(m);
                *best = (*best).min(rank);
            }
            None => groups.push((keys, vec![m], rank)),
        }
    }
    groups
        .into_iter()
        .map(|(gkeys, members, rank)| {
            let title = members[0].title.clone();
            let primary = normalize_title(&title);
            let mut keys = vec![primary.clone()];
            keys.extend(gkeys.into_iter().filter(|k| *k != primary));
            Candidate {
                keys,
                title,
                members,
                rank,
            }
        })
        .collect()
}

/// Groups with a key equal to the normalized query first; then the sources take turns
/// (each one's first result, then each one's second, …), so one source's long result
/// list can't push every other source's titles out.
fn rank(groups: &mut [Candidate], query: &str) {
    let q = normalize_title(query);
    groups.sort_by_key(|c| (!c.keys.contains(&q), c.rank));
}

/// Inclusive ranges of integer chapter numbers missing between the lowest and highest
/// integer chapter present. Fractional chapters are ignored.
pub fn find_gaps(chapters: &[ChapterRef]) -> Vec<(u32, u32)> {
    let ints: BTreeSet<u32> = chapters
        .iter()
        .map(|c| c.number.value())
        .filter(|v| v.fract() == 0.0)
        .map(|v| v as u32)
        .collect();
    ints.iter()
        .zip(ints.iter().skip(1))
        .filter(|(a, b)| **b - **a > 1)
        .map(|(a, b)| (a + 1, b - 1))
        .collect()
}

/// The group `query` names: the only one with it as a title, or among several, the only
/// one that has `source`; else the only group there is.
pub fn resolve<'a>(
    query: &str,
    groups: &'a [TitleGroup],
    source: Option<&SourceId>,
) -> Result<&'a TitleGroup, Vec<String>> {
    let q = normalize_title(query);
    let exact: Vec<&TitleGroup> = groups.iter().filter(|g| g.keys.contains(&q)).collect();
    // The same title twice: one source has two entries (say, an original and a colored
    // edition) and the other sources each grouped with one of them.
    let on_source: Vec<&TitleGroup> = exact
        .iter()
        .copied()
        .filter(|g| source.is_some_and(|id| g.source(id).is_some()))
        .collect();
    if let ([g], _) | (_, [g]) = (exact.as_slice(), on_source.as_slice()) {
        return Ok(g);
    }
    if let [g] = groups {
        return Ok(g);
    }
    Err(groups.iter().map(|g| g.title.clone()).collect())
}

/// For each wanted chapter not on `on`, the first other source (in `group.sources` order)
/// that has it. Chapters no source has are left out.
pub fn missing_elsewhere(
    group: &TitleGroup,
    on: &SourceId,
    wanted: &[ChapterNo],
) -> Vec<(ChapterNo, SourceId)> {
    let has = |s: &SourceSummary, n: ChapterNo| s.chapters.iter().any(|c| c.number == n);
    wanted
        .iter()
        .filter(|&&n| !group.source(on).is_some_and(|s| has(s, n)))
        .filter_map(|&n| {
            group
                .sources
                .iter()
                .find(|s| s.manga.source != *on && has(s, n))
                .map(|s| (n, s.manga.source.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PageRef;
    use crate::model::test_ids::*;
    use anyhow::anyhow;

    fn manga(source: SourceId, id: &str, title: &str, alts: &[&str]) -> MangaRef {
        MangaRef {
            source,
            id: id.into(),
            title: title.into(),
            alt_titles: alts.iter().map(|s| s.to_string()).collect(),
            url: format!("https://example.test/{id}"),
        }
    }

    fn chs_on(source: &SourceId, nums: &[&str]) -> Vec<ChapterRef> {
        nums.iter()
            .map(|n| ChapterRef {
                source: source.clone(),
                id: format!("c{n}"),
                number: ChapterNo::parse(n).unwrap(),
                title: None,
                published: None,
            })
            .collect()
    }

    fn chs(nums: &[&str]) -> Vec<ChapterRef> {
        chs_on(&alpha(), nums)
    }

    fn no(n: &str) -> ChapterNo {
        ChapterNo::parse(n).unwrap()
    }

    fn summary(m: MangaRef, nums: &[&str]) -> SourceSummary {
        let chapters = chs_on(&m.source, nums);
        SourceSummary {
            latest: chapters.iter().map(|c| c.number).max(),
            gaps: Vec::new(),
            updated: None,
            manga: m,
            chapters,
        }
    }

    fn title_group(title: &str, sources: Vec<SourceSummary>) -> TitleGroup {
        TitleGroup {
            keys: vec![crate::model::normalize_title(title)],
            title: title.into(),
            sources,
            unavailable: Vec::new(),
        }
    }

    #[test]
    fn groups_by_alt_title_across_sources() {
        let groups = group(vec![
            manga(alpha(), "md1", "Solo Leveling", &["Na Honjaman Level-Up"]),
            manga(beta(), "mk1", "Na Honjaman Level Up", &[]),
            manga(beta(), "mk2", "Solo Leveling: Ragnarok", &[]),
        ]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].keys, ["solo leveling", "na honjaman level up"]);
        assert_eq!(groups[0].title, "Solo Leveling");
        let ids: Vec<_> = groups[0].members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["md1", "mk1"]);
        assert_eq!(groups[1].title, "Solo Leveling: Ragnarok");
        assert_eq!(groups[1].members.len(), 1);
    }

    #[test]
    fn same_source_never_merged() {
        let groups = group(vec![
            manga(alpha(), "a", "Solo Leveling", &[]),
            manga(alpha(), "b", "Solo Leveling", &[]),
        ]);
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().all(|g| g.members.len() == 1));
    }

    #[test]
    fn exact_match_ranks_first() {
        let mut groups = group(vec![
            manga(alpha(), "r", "Solo Leveling: Ragnarok", &[]),
            manga(alpha(), "s", "Solo Leveling", &[]),
        ]);
        rank(&mut groups, "solo leveling");
        assert_eq!(groups[0].title, "Solo Leveling");
        assert_eq!(groups[1].title, "Solo Leveling: Ragnarok");
    }

    #[test]
    fn alt_title_match_ranks_first() {
        let mut groups = group(vec![
            manga(alpha(), "r", "Solo Leveling: Ragnarok", &[]),
            manga(alpha(), "s", "Na Honjaman Level-Up", &["Solo Leveling"]),
        ]);
        rank(&mut groups, "Solo Leveling");
        assert_eq!(groups[0].title, "Na Honjaman Level-Up");
    }

    #[test]
    fn gaps_found() {
        assert_eq!(
            find_gaps(&chs(&["1", "2", "5", "6", "6.5", "9"])),
            vec![(3, 4), (7, 8)]
        );
        assert_eq!(find_gaps(&chs(&["0.5", "1", "1.5", "2"])), vec![]);
        assert_eq!(find_gaps(&[]), vec![]);
    }

    #[test]
    fn resolve_exact_single_and_ambiguous() {
        let md = |id: &str, t: &str| manga(alpha(), id, t, &[]);
        let exact = [
            title_group("Solo Leveling: Ragnarok", vec![summary(md("r", "x"), &[])]),
            title_group("Solo Leveling", vec![summary(md("s", "x"), &[])]),
        ];
        assert_eq!(
            resolve("solo leveling", &exact, None).unwrap().title,
            "Solo Leveling"
        );

        let single = [title_group(
            "Solo Leveling: Ragnarok",
            vec![summary(md("r", "x"), &[])],
        )];
        assert_eq!(
            resolve("ragnarok", &single, None).unwrap().title,
            "Solo Leveling: Ragnarok"
        );

        let ambiguous = [
            title_group("Solo Leveling: Ragnarok", vec![summary(md("r", "x"), &[])]),
            title_group(
                "Solo Leveling: Side Story",
                vec![summary(md("s", "x"), &[])],
            ),
        ];
        assert_eq!(
            resolve("solo leveling", &ambiguous, None).unwrap_err(),
            ["Solo Leveling: Ragnarok", "Solo Leveling: Side Story"]
        );

        assert_eq!(
            resolve("anything", &[], None).unwrap_err(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn resolve_same_title_twice_by_source() {
        // Alpha has the original and a fan-colored edition under one English title;
        // Gamma grouped with one, Beta with the other.
        let md = |id: &str| manga(alpha(), id, "Kaoru", &[]);
        let wc = manga(gamma(), "wc", "Kaoru", &[]);
        let mk = manga(beta(), "mk", "Kaoru", &[]);
        let groups = [
            title_group("Kaoru", vec![summary(wc, &[]), summary(md("a"), &[])]),
            title_group("Kaoru", vec![summary(mk, &[]), summary(md("b"), &[])]),
        ];
        let picked = |source: Option<&SourceId>| {
            resolve("kaoru", &groups, source).map(|g| &g.sources[0].manga.id)
        };
        assert_eq!(picked(Some(&gamma())).unwrap(), "wc");
        assert_eq!(picked(Some(&beta())).unwrap(), "mk");
        assert!(picked(Some(&alpha())).is_err(), "both have Alpha");
        assert!(picked(None).is_err());
    }

    #[test]
    fn resolve_matches_an_alt_title() {
        let md = |id: &str, t: &str| manga(alpha(), id, t, &[]);
        let mut romaji = title_group("Na Honjaman Level-Up", vec![summary(md("s", "x"), &[])]);
        romaji.keys.push("solo leveling".into());
        let groups = [
            title_group("Solo Leveling: Ragnarok", vec![summary(md("r", "x"), &[])]),
            romaji,
        ];
        assert_eq!(
            resolve("Solo Leveling", &groups, None).unwrap().title,
            "Na Honjaman Level-Up"
        );
    }

    #[test]
    fn missing_elsewhere_points_to_other_source() {
        let g = title_group(
            "Solo Leveling",
            vec![
                summary(manga(alpha(), "md", "Solo Leveling", &[]), &["44", "46"]),
                summary(manga(beta(), "mk", "Solo Leveling", &[]), &["44", "45"]),
            ],
        );
        assert_eq!(
            missing_elsewhere(&g, &alpha(), &[no("44"), no("45"), no("47")]),
            vec![(no("45"), beta())]
        );
    }

    struct Fake {
        id: SourceId,
        search: Result<Vec<MangaRef>, String>,
        chapters: Vec<&'static str>,
    }

    #[async_trait::async_trait]
    impl Source for Fake {
        fn id(&self) -> SourceId {
            self.id.clone()
        }

        async fn search(&self, _query: &str) -> anyhow::Result<Vec<MangaRef>> {
            self.search.clone().map_err(|e| anyhow!(e))
        }

        async fn chapters(&self, _manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
            Ok(chs_on(&self.id, &self.chapters))
        }

        async fn pages(&self, _chapter: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
            unimplemented!()
        }

        async fn fetch_page(&self, _page: &PageRef) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }
    }

    /// A source whose chapter list can't be fetched.
    struct Down(SourceId);

    #[async_trait::async_trait]
    impl Source for Down {
        fn id(&self) -> SourceId {
            self.0.clone()
        }

        async fn search(&self, _query: &str) -> anyhow::Result<Vec<MangaRef>> {
            unimplemented!("known sources aren't searched")
        }

        async fn chapters(&self, _manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
            Err(anyhow!("down"))
        }

        async fn pages(&self, _chapter: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
            unimplemented!()
        }

        async fn fetch_page(&self, _page: &PageRef) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }
    }

    #[tokio::test]
    async fn known_entries_are_fetched_without_searching() {
        let fake = |id: SourceId, chapters| -> Arc<dyn Source> {
            Arc::new(Fake {
                id,
                search: Err("searched".into()),
                chapters,
            })
        };
        let entries = vec![
            (
                fake(alpha(), vec!["1", "2"]),
                manga(alpha(), "a", "Solo Leveling", &["Na Honjaman"]),
            ),
            (
                fake(beta(), vec!["1", "2", "3"]),
                manga(beta(), "b", "Solo Leveling", &[]),
            ),
            (
                Arc::new(Down(gamma())) as Arc<dyn Source>,
                manga(gamma(), "c", "Solo Leveling", &[]),
            ),
        ];
        let group = known(&entries, "Solo Leveling").await.unwrap();
        assert_eq!(group.title, "Solo Leveling");
        assert_eq!(group.keys, ["solo leveling", "na honjaman"]);
        let order: Vec<SourceId> = group
            .sources
            .iter()
            .map(|s| s.manga.source.clone())
            .collect();
        assert_eq!(order, [beta(), alpha()], "most chapters first");
        assert_eq!(group.unavailable, [gamma()]);

        let all_down = vec![(
            Arc::new(Down(gamma())) as Arc<dyn Source>,
            manga(gamma(), "c", "X", &[]),
        )];
        assert!(known(&all_down, "X").await.is_none());
        assert!(known(&[], "X").await.is_none());
    }

    #[tokio::test]
    async fn one_failing_source_keeps_others() {
        let sources: Vec<Arc<dyn Source>> = vec![
            Arc::new(Fake {
                id: alpha(),
                search: Ok(vec![manga(alpha(), "md", "Solo Leveling", &[])]),
                chapters: vec!["1", "2"],
            }),
            Arc::new(Fake {
                id: beta(),
                search: Err("boom".into()),
                chapters: vec![],
            }),
        ];
        let out = search_all(&sources, "solo leveling").await;
        assert_eq!(out.groups.len(), 1);
        assert_eq!(out.groups[0].sources.len(), 1);
        assert_eq!(out.groups[0].sources[0].latest, Some(no("2")));
        assert_eq!(out.failures.len(), 1);
        assert_eq!(out.failures[0].0, beta());
        assert!(out.failures[0].1.contains("boom"), "{:?}", out.failures);
        assert_eq!(out.groups[0].unavailable, [beta()]);
    }

    #[tokio::test]
    async fn rejected_certificate_explained() {
        let sources: Vec<Arc<dyn Source>> = vec![Arc::new(Fake {
            id: alpha(),
            search: Err("error sending request: client error (Connect): \
                         invalid peer certificate: Other(OtherError(..))"
                .into()),
            chapters: vec![],
        })];
        let out = search_all(&sources, "takamine").await;
        assert_eq!(
            out.failures[0].1,
            "certificate rejected (a school or work network filter, or antivirus, may be in the way)"
        );
    }

    #[tokio::test]
    async fn sources_take_turns_in_the_top_groups() {
        let titles = |source: SourceId, prefix: &str, count: usize| -> Vec<MangaRef> {
            (0..count)
                .map(|i| {
                    let t = format!("{prefix} {i}");
                    manga(source.clone(), &t, &t, &[])
                })
                .collect()
        };
        let sources: Vec<Arc<dyn Source>> = vec![
            Arc::new(Fake {
                id: alpha(),
                search: Ok(titles(alpha(), "Alpha", 20)),
                chapters: vec!["1"],
            }),
            Arc::new(Fake {
                id: beta(),
                search: Ok(titles(beta(), "Beta", 3)),
                chapters: vec!["1"],
            }),
        ];
        let shown = |out: SearchOutcome| -> Vec<String> {
            out.groups.into_iter().map(|g| g.title).collect()
        };
        assert_eq!(
            shown(search_all(&sources, "something").await),
            [
                "Alpha 0", "Beta 0", "Alpha 1", "Beta 1", "Alpha 2", "Beta 2", "Alpha 3", "Alpha 4"
            ]
        );
        assert_eq!(
            shown(search_all(&sources, "alpha 12").await)[..3],
            ["Alpha 12", "Alpha 0", "Beta 0"],
            "an exact match still leads"
        );
    }

    #[tokio::test]
    async fn sources_sorted_by_latest() {
        let sources: Vec<Arc<dyn Source>> = vec![
            Arc::new(Fake {
                id: alpha(),
                search: Ok(vec![manga(alpha(), "md", "Solo Leveling", &[])]),
                chapters: vec!["1", "2", "40"],
            }),
            Arc::new(Fake {
                id: beta(),
                search: Ok(vec![manga(beta(), "mk", "Solo Leveling", &[])]),
                chapters: vec!["1", "50"],
            }),
        ];
        let out = search_all(&sources, "solo leveling").await;
        assert!(out.failures.is_empty());
        assert_eq!(out.groups.len(), 1);
        let g = &out.groups[0];
        assert_eq!(g.title, "Solo Leveling");
        assert_eq!(g.sources.len(), 2);
        assert!(g.sources[0].latest >= g.sources[1].latest);
        assert_eq!(g.best_source(), beta());
        assert_eq!(g.sources[1].gaps, vec![(3, 39)]);
    }
}
