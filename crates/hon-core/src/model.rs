use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// A source's stable id (`slug`, stored in the database and taken by `--source`) and its
/// display name. Ids compare by slug only.
#[derive(Clone, Debug)]
pub struct SourceId {
    slug: Arc<str>,
    name: Arc<str>,
}

impl SourceId {
    pub fn new(slug: &str, name: &str) -> SourceId {
        SourceId {
            slug: slug.into(),
            name: name.into(),
        }
    }

    pub fn slug(&self) -> &str {
        &self.slug
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl PartialEq for SourceId {
    fn eq(&self, other: &Self) -> bool {
        self.slug == other.slug
    }
}

impl Eq for SourceId {}

impl PartialOrd for SourceId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SourceId {
    fn cmp(&self, other: &Self) -> Ordering {
        self.slug.cmp(&other.slug)
    }
}

impl Hash for SourceId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.slug.hash(state);
    }
}

/// What a source has and a series is: manga is read as images, a novel as text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    #[default]
    Manga,
    Novel,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Manga => "manga",
            Kind::Novel => "novel",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        [Kind::Manga, Kind::Novel]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

/// A finite, non-negative chapter number; may be fractional (e.g. 10.5). A novel's can have a
/// volume, since novels often start over at chapter 1 in each: `3:7` is volume 3, chapter 7.
#[derive(Clone, Copy, Debug)]
pub struct ChapterNo {
    volume: Option<f64>,
    number: f64,
}

impl ChapterNo {
    /// Digits with an optional fractional part (`12`, `10.5`), ignoring surrounding space.
    /// Never a volume: see [`ChapterNo::parse_key`].
    pub fn parse(s: &str) -> Option<ChapterNo> {
        let s = s.trim();
        let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let valid = match s.split_once('.') {
            Some((whole, fraction)) => digits(whole) && digits(fraction),
            None => digits(s),
        };
        if !valid {
            return None;
        }
        let v: f64 = s.parse().ok()?;
        v.is_finite().then_some(ChapterNo {
            volume: None,
            number: v,
        })
    }

    /// Reads back what `Display` writes, which is what the database keeps: `12` or `3:7`.
    pub fn parse_key(s: &str) -> Option<ChapterNo> {
        let Some((volume, number)) = s.split_once(':') else {
            return ChapterNo::parse(s);
        };
        Some(ChapterNo::parse(number)?.in_volume(ChapterNo::parse(volume)?))
    }

    /// This chapter in the volume with the number `volume`.
    pub fn in_volume(self, volume: ChapterNo) -> ChapterNo {
        ChapterNo {
            volume: Some(volume.number),
            number: self.number,
        }
    }

    /// The number within the volume, if there is one.
    pub fn value(self) -> f64 {
        self.number
    }

    pub fn volume(self) -> Option<f64> {
        self.volume
    }
}

/// `12` or `3:7`; with `{:#}` for people: `Ch 12`, `Vol 3 Ch 7`.
impl fmt::Display for ChapterNo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            if let Some(volume) = self.volume {
                write!(f, "Vol {volume} ")?;
            }
            return write!(f, "Ch {}", self.number);
        }
        if let Some(volume) = self.volume {
            write!(f, "{volume}:")?;
        }
        self.number.fmt(f)
    }
}

impl PartialEq for ChapterNo {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for ChapterNo {}

impl PartialOrd for ChapterNo {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// By volume, then number. Chapters without a volume come last: where a novel has both, they're
/// the newest, not yet collected.
impl Ord for ChapterNo {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.volume, other.volume) {
            (Some(a), Some(b)) => a.total_cmp(&b),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then(self.number.total_cmp(&other.number))
    }
}

impl Hash for ChapterNo {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.volume.map(f64::to_bits).hash(state);
        self.number.to_bits().hash(state);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MangaRef {
    pub source: SourceId,
    pub id: String,
    pub title: String,
    pub alt_titles: Vec<String>,
    pub url: String,
}

/// Something a source names: a list to browse, or an option of a setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub id: String,
    pub name: String,
}

/// Where a list goes on, as the source said it; handed back to it unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cursor {
    Text(String),
    Number(i64),
}

/// One page of a source's list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrowsePage {
    pub entries: Vec<BrowseEntry>,
    /// `None` at the list's end.
    pub next: Option<Cursor>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BrowseEntry {
    pub manga: MangaRef,
    /// An http or https URL, for [`Source::fetch_cover`](crate::sources::Source::fetch_cover).
    pub cover: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChapterRef {
    pub source: SourceId,
    pub id: String,
    pub number: ChapterNo,
    pub title: Option<String>,
    pub published: Option<jiff::Timestamp>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageRef {
    pub url: String,
}

/// Lowercase, replace every non-alphanumeric char with a space, collapse whitespace.
pub fn normalize_title(s: &str) -> String {
    let normalized: String = s.nfc().collect();
    let spaced: String = normalized
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(any(test, feature = "test-util"))]
pub mod test_ids {
    use super::SourceId;

    pub fn alpha() -> SourceId {
        SourceId::new("alpha", "Alpha")
    }

    pub fn beta() -> SourceId {
        SourceId::new("beta", "Beta")
    }

    pub fn gamma() -> SourceId {
        SourceId::new("gamma", "Gamma")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_ids_compare_by_slug_only() {
        assert_eq!(SourceId::new("a", "A"), SourceId::new("a", "Other"));
        assert_ne!(SourceId::new("a", "A"), SourceId::new("b", "A"));
    }

    #[test]
    fn chapter_no_parses_and_displays() {
        assert_eq!(ChapterNo::parse("112").unwrap().to_string(), "112");
        assert_eq!(ChapterNo::parse("112.0").unwrap().to_string(), "112");
        assert_eq!(ChapterNo::parse("10.5").unwrap().to_string(), "10.5");
        assert_eq!(ChapterNo::parse(" 7 ").unwrap().to_string(), "7");
        let too_big = "9".repeat(400);
        for bad in [
            "", "abc", "-1", "NaN", "inf", "1e3", "+5", ".5", "5.", "1.2.3", "1 2", "١", &too_big,
        ] {
            assert!(ChapterNo::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn chapter_no_orders_fractions() {
        let mut v: Vec<_> = ["2", "10.5", "10", "1"]
            .iter()
            .map(|s| ChapterNo::parse(s).unwrap())
            .collect();
        v.sort();
        assert_eq!(
            v.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
            ["1", "2", "10", "10.5"]
        );
    }

    #[test]
    fn chapter_no_keeps_its_volume() {
        for key in ["3:7", "3:7.5", "4.5:0", "12"] {
            assert_eq!(ChapterNo::parse_key(key).unwrap().to_string(), key);
        }
        for bad in ["", ":", "3:", ":7", "3:7:1", "a:1", "3:-1"] {
            assert!(ChapterNo::parse_key(bad).is_none(), "{bad}");
        }
        assert!(ChapterNo::parse("3:7").is_none(), "manga never has one");
        let ch = ChapterNo::parse_key("3:7").unwrap();
        assert_eq!((ch.volume(), ch.value()), (Some(3.0), 7.0));
        assert_ne!(ch, ChapterNo::parse("7").unwrap());
    }

    #[test]
    fn chapter_no_orders_by_volume_first() {
        let mut v: Vec<_> = ["8", "2:1", "1:12", "10:1", "1:3", "2:0", "1"]
            .iter()
            .map(|s| ChapterNo::parse_key(s).unwrap())
            .collect();
        v.sort();
        assert_eq!(
            v.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
            ["1:3", "1:12", "2:0", "2:1", "10:1", "1", "8"]
        );
    }

    #[test]
    fn normalize_title_strips_punctuation() {
        assert_eq!(
            normalize_title("Solo Leveling: Ragnarok"),
            "solo leveling ragnarok"
        );
        assert_eq!(
            normalize_title("  Re:Zero  -Starting Life- "),
            "re zero starting life"
        );
        assert_eq!(normalize_title("Ōkami"), "ōkami");
        assert_eq!(normalize_title("O\u{0304}kami"), "ōkami", "decomposed");
    }
}
