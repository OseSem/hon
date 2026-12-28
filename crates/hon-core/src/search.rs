use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use futures::FutureExt;
use futures::future::{BoxFuture, join_all};
use futures::stream::{FuturesUnordered, StreamExt};

use crate::model::{ChapterNo, ChapterRef, Kind, MangaRef, SourceId, normalize_title};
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
    pub kind: Kind,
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

pub(crate) async fn timed<T>(fut: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::time::timeout(SOURCE_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| Err(anyhow!("timed out after {}s", SOURCE_TIMEOUT.as_secs())))
}

/// The error chain, except a rejected TLS certificate, whose OS error means nothing to
/// people; it's nearly always a network filter or antivirus intercepting HTTPS.
pub(crate) fn describe(e: &anyhow::Error) -> String {
    let full = format!("{e:#}");
    if full.contains("invalid peer certificate") {
        return "certificate rejected (a school or work network filter, or antivirus, may be in the way)".into();
    }
    full
}

pub async fn search_all(sources: &[Arc<dyn Source>], query: &str) -> SearchOutcome {
    search_progress(sources, query, |_| {}).await
}

/// A search or a chapter list come in.
enum Answer {
    Search(usize, anyhow::Result<Vec<MangaRef>>),
    Chapters(MangaRef, anyhow::Result<Vec<ChapterRef>>),
}

/// [`search_all`], showing `seen` what's found so far whenever more comes in, so what the
/// fast sources find doesn't wait for the slowest. A title's chapters are fetched as soon
/// as it's among the top titles, while other sources may still be searching; one pushed
/// out of the top by later answers may have had them fetched for nothing. The outcome at
/// the end is [`search_all`]'s.
pub async fn search_progress(
    sources: &[Arc<dyn Source>],
    query: &str,
    mut seen: impl FnMut(SearchOutcome),
) -> SearchOutcome {
    let mut pending: FuturesUnordered<BoxFuture<'_, Answer>> = sources
        .iter()
        .enumerate()
        .map(|(i, s)| async move { Answer::Search(i, timed(s.search(query)).await) }.boxed())
        .collect();
    let mut searched: Vec<Option<anyhow::Result<Vec<MangaRef>>>> =
        sources.iter().map(|_| None).collect();
    let mut chapters = HashMap::new();
    let mut asked = BTreeSet::new();
    let mut grouped = Vec::new();
    let kind = |id: &SourceId| {
        let source = sources.iter().find(|s| s.id() == *id);
        source.map(|s| s.kind()).unwrap_or_default()
    };
    while let Some(answer) = pending.next().await {
        match answer {
            Answer::Search(i, res) => searched[i] = Some(res),
            Answer::Chapters(m, res) => {
                chapters.insert(key(&m), res);
            }
        }
        // In source order, as `group` wants them, however they came in.
        let results = searched.iter().flatten().flat_map(|r| r.iter().flatten());
        grouped = group(results.cloned().collect(), &kind);
        rank(&mut grouped, query);
        grouped.truncate(MAX_GROUPS);
        for m in grouped.iter().flat_map(|c| &c.members) {
            let Some(src) = sources.iter().find(|s| s.id() == m.source) else {
                continue;
            };
            if asked.insert(key(m)) {
                let m = m.clone();
                pending.push(
                    async move {
                        let res = timed(src.chapters(&m)).await;
                        Answer::Chapters(m, res)
                    }
                    .boxed(),
                );
            }
        }
        let done = searched.iter().all(Option::is_some)
            && (grouped.iter().flat_map(|c| &c.members)).all(|m| chapters.contains_key(&key(m)));
        if done {
            break;
        }
        let outcome = gather(sources, &searched, &grouped, &chapters);
        if !outcome.groups.is_empty() {
            seen(outcome);
        }
    }
    gather(sources, &searched, &grouped, &chapters)
}

fn key(m: &MangaRef) -> (SourceId, String) {
    (m.source.clone(), m.id.clone())
}

/// The outcome of the searches and chapter lists in so far: the groups with at least
/// one source's chapters in.
fn gather(
    sources: &[Arc<dyn Source>],
    searched: &[Option<anyhow::Result<Vec<MangaRef>>>],
    grouped: &[Candidate],
    chapters: &HashMap<(SourceId, String), anyhow::Result<Vec<ChapterRef>>>,
) -> SearchOutcome {
    let mut failures = Vec::new();
    let mut failed_search = Vec::new();
    for (src, res) in sources.iter().zip(searched) {
        if let Some(Err(e)) = res {
            failed_search.push(src.id());
            failures.push((src.id(), describe(e)));
        }
    }
    let mut groups = Vec::new();
    for candidate in grouped {
        let mut summaries = Vec::new();
        let mut unavailable = failed_search.clone();
        for m in &candidate.members {
            match chapters.get(&key(m)) {
                Some(Ok(list)) => summaries.push(SourceSummary::new(m.clone(), list.clone())),
                Some(Err(e)) => {
                    unavailable.push(m.source.clone());
                    failures.push((m.source.clone(), describe(e)));
                }
                None => {}
            }
        }
        if summaries.is_empty() {
            continue;
        }
        summaries.sort_by_key(|s| Reverse(s.latest));
        groups.push(TitleGroup {
            kind: candidate.kind,
            keys: candidate.keys.clone(),
            title: candidate.title.clone(),
            sources: summaries,
            unavailable,
        });
    }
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
        kind: entries[0].0.kind(),
        keys,
        title: title.to_string(),
        sources,
        unavailable,
    })
}

/// The keys `m`'s titles are known by, its main title's first.
pub fn title_keys(m: &MangaRef) -> impl Iterator<Item = String> + '_ {
    std::iter::once(&m.title)
        .chain(&m.alt_titles)
        .map(|t| normalize_title(t))
        .filter(|k| !k.is_empty())
}

/// Search results from several sources that name the same title.
#[derive(Debug)]
struct Candidate {
    kind: Kind,
    /// The display title's normalized key first, then the rest sorted.
    keys: Vec<String>,
    title: String,
    members: Vec<MangaRef>,
    /// The best position any member had in its own source's results.
    rank: usize,
}

/// Groups results (in source registration order), ordered by first appearance. A novel and the
/// manga made from it share a title, but never a group.
fn group(results: Vec<MangaRef>, kind: &dyn Fn(&SourceId) -> Kind) -> Vec<Candidate> {
    let mut groups: Vec<(BTreeSet<String>, Vec<MangaRef>, usize)> = Vec::new();
    let mut seen: HashMap<SourceId, usize> = HashMap::new();
    for m in results {
        let position = seen.entry(m.source.clone()).or_default();
        let rank = *position;
        *position += 1;
        let keys: BTreeSet<String> = title_keys(&m).collect();
        let existing = groups.iter_mut().find(|(gkeys, members, _)| {
            members.iter().all(|o| o.source != m.source)
                && kind(&members[0].source) == kind(&m.source)
                && !gkeys.is_disjoint(&keys)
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
                kind: kind(&members[0].source),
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
/// integer chapter present. Fractional chapters are ignored, and so are those in a volume,
/// which may start over at 1 or go on from the last one.
pub fn find_gaps(chapters: &[ChapterRef]) -> Vec<(u32, u32)> {
    let ints: BTreeSet<u32> = chapters
        .iter()
        .filter(|c| c.number.volume().is_none())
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
            kind: Kind::Manga,
            keys: vec![crate::model::normalize_title(title)],
            title: title.into(),
            sources,
            unavailable: Vec::new(),
        }
    }

    #[test]
    fn groups_by_alt_title_across_sources() {
        let groups = group(
            vec![
                manga(alpha(), "md1", "Solo Leveling", &["Na Honjaman Level-Up"]),
                manga(beta(), "mk1", "Na Honjaman Level Up", &[]),
                manga(beta(), "mk2", "Solo Leveling: Ragnarok", &[]),
            ],
            &|_| Kind::Manga,
        );
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].keys, ["solo leveling", "na honjaman level up"]);
        assert_eq!(groups[0].title, "Solo Leveling");
        let ids: Vec<_> = groups[0].members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["md1", "mk1"]);
        assert_eq!(groups[1].title, "Solo Leveling: Ragnarok");
        assert_eq!(groups[1].members.len(), 1);
    }

    #[test]
    fn a_novel_and_its_manga_are_two_groups() {
        let results = vec![
            manga(alpha(), "m", "Overlord", &[]),
            manga(beta(), "n", "Overlord", &[]),
            manga(gamma(), "n2", "Overlord", &[]),
        ];
        let groups = group(results, &|id| match *id == alpha() {
            true => Kind::Manga,
            false => Kind::Novel,
        });
        let found: Vec<_> = groups.iter().map(|g| (g.kind, g.members.len())).collect();
        assert_eq!(found, [(Kind::Manga, 1), (Kind::Novel, 2)]);
    }

    #[test]
    fn same_source_never_merged() {
        let groups = group(
            vec![
                manga(alpha(), "a", "Solo Leveling", &[]),
                manga(alpha(), "b", "Solo Leveling", &[]),
            ],
            &|_| Kind::Manga,
        );
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().all(|g| g.members.len() == 1));
    }

    #[test]
    fn alt_title_match_ranks_first() {
        let mut groups = group(
            vec![
                manga(alpha(), "r", "Solo Leveling: Ragnarok", &[]),
                manga(alpha(), "s", "Na Honjaman Level-Up", &["Solo Leveling"]),
            ],
            &|_| Kind::Manga,
        );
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

    /// A source that answers a search only once let go.
    struct Held(Fake, Arc<tokio::sync::Notify>);

    #[async_trait::async_trait]
    impl Source for Held {
        fn id(&self) -> SourceId {
            self.0.id()
        }

        async fn search(&self, query: &str) -> anyhow::Result<Vec<MangaRef>> {
            self.1.notified().await;
            self.0.search(query).await
        }

        async fn chapters(&self, manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
            self.0.chapters(manga).await
        }

        async fn pages(&self, _chapter: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
            unimplemented!()
        }

        async fn fetch_page(&self, _page: &PageRef) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }
    }

    #[tokio::test]
    async fn fast_sources_show_before_slow_ones_answer() {
        let fast = || Fake {
            id: alpha(),
            search: Ok(vec![manga(alpha(), "md", "Solo Leveling", &[])]),
            chapters: vec!["1", "2"],
        };
        let slow = || Fake {
            id: beta(),
            search: Ok(vec![
                manga(beta(), "x", "Other", &[]),
                manga(beta(), "mk", "Solo Leveling", &[]),
            ]),
            chapters: vec!["1", "50"],
        };
        let go = Arc::new(tokio::sync::Notify::new());
        let sources: Vec<Arc<dyn Source>> =
            vec![Arc::new(fast()), Arc::new(Held(slow(), go.clone()))];
        let mut shown = Vec::new();
        let search = search_progress(&sources, "solo leveling", |o| {
            shown.push(o);
            go.notify_one();
        });
        let out = tokio::time::timeout(Duration::from_secs(5), search)
            .await
            .expect("the slow source is let go once the fast one shows");
        let first = &shown[0];
        assert_eq!(first.groups.len(), 1);
        assert_eq!(first.groups[0].sources.len(), 1);
        assert_eq!(first.groups[0].best_source(), alpha());

        let unheld: Vec<Arc<dyn Source>> = vec![Arc::new(fast()), Arc::new(slow())];
        let all = search_all(&unheld, "solo leveling").await;
        let titles = |o: &SearchOutcome| -> Vec<(String, Vec<SourceId>)> {
            (o.groups.iter())
                .map(|g| {
                    let on = g.sources.iter().map(|s| s.manga.source.clone()).collect();
                    (g.title.clone(), on)
                })
                .collect()
        };
        assert_eq!(titles(&out), titles(&all), "the end is search_all's");
        assert_eq!(
            titles(&out),
            [
                ("Solo Leveling".to_string(), vec![beta(), alpha()]),
                ("Other".to_string(), vec![beta()]),
            ]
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
