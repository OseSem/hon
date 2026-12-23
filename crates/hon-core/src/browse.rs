//! Going through a source's lists (popular, latest) a page at a time.

use std::collections::HashSet;

use crate::model::{BrowseEntry, BrowsePage, Cursor};
use crate::search::{describe, timed};
use crate::sources::Source;

/// A list ends here, however much more its source offers.
pub const MAX_LISTED: usize = 10_000;

/// What has been read of one list.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub entries: Vec<BrowseEntry>,
    /// The ids in `entries`: a series that moved down a list while it was read comes again on
    /// the next page.
    seen: HashSet<String>,
    next: Option<Cursor>,
    started: bool,
}

impl Listing {
    /// Adds the page read from [`Listing::next`]. Entries listed before are left out.
    /// Returns how many were new.
    pub fn add(&mut self, page: BrowsePage) -> usize {
        self.started = true;
        self.next = page.next;
        let before = self.entries.len();
        for entry in page.entries {
            if self.entries.len() == MAX_LISTED {
                self.next = None;
                break;
            }
            if self.seen.insert(entry.manga.id.clone()) {
                self.entries.push(entry);
            }
        }
        self.entries.len() - before
    }

    /// Where the next page starts; `None` for the first.
    pub fn next(&self) -> Option<&Cursor> {
        self.next.as_ref()
    }

    /// Whether every page has been read.
    pub fn done(&self) -> bool {
        self.started && self.next.is_none()
    }
}

/// A page of `source`'s list, given up on after the 20 s a search gets. The error is a line
/// to show.
pub async fn page(
    source: &dyn Source,
    list: &str,
    from: Option<&Cursor>,
) -> Result<BrowsePage, String> {
    timed(source.browse(list, from))
        .await
        .map_err(|e| describe(&e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MangaRef, test_ids};

    fn page(ids: impl IntoIterator<Item = usize>, next: Option<i64>) -> BrowsePage {
        BrowsePage {
            entries: ids
                .into_iter()
                .map(|i| BrowseEntry {
                    manga: MangaRef {
                        source: test_ids::alpha(),
                        id: i.to_string(),
                        title: format!("M{i}"),
                        alt_titles: Vec::new(),
                        url: String::new(),
                    },
                    cover: None,
                })
                .collect(),
            next: next.map(Cursor::Number),
        }
    }

    #[test]
    fn entries_seen_before_are_left_out() {
        let mut listing = Listing::default();
        assert!(!listing.done(), "nothing read yet");
        assert_eq!(listing.next(), None);
        assert_eq!(listing.add(page([1, 2, 2], Some(2))), 2);
        assert_eq!(listing.next(), Some(&Cursor::Number(2)));
        assert_eq!(listing.add(page([2, 3], None)), 1);
        assert!(listing.done());
        assert_eq!(listing.entries.len(), 3);
    }

    #[test]
    fn a_list_that_never_ends_is_cut() {
        let mut listing = Listing::default();
        listing.add(page(0..MAX_LISTED - 1, Some(2)));
        assert!(!listing.done());
        assert_eq!(listing.add(page(MAX_LISTED..MAX_LISTED + 5, Some(3))), 1);
        assert_eq!(listing.entries.len(), MAX_LISTED);
        assert!(listing.done());
    }
}
