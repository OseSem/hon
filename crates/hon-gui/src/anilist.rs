//! Settings → Tracking, for AniList: logging in and out, and which AniList entry each library series is,
//! instead of `hon login`, `hon logout` and `hon track` in a terminal.

use std::collections::HashMap;
use std::path::Path;

use hon::commands::Ctx;
use hon::commands::track::{Choice, check_token, note, record, with_timeout};
use hon_core::db::Link;
use hon_core::track::anilist::{AUTHORIZE_URL, ENDPOINT};
use hon_core::track::login::{self, Login};
use hon_core::track::{ANILIST, Match};
use iced::Task;
use tokio::runtime::Handle;

pub const TOKEN_INPUT: &str = "anilist-token";

#[derive(Debug, Clone)]
pub enum Msg {
    /// Opens AniList's approval page and shows where to paste the token.
    LogIn,
    /// Opens the approval page again.
    OpenPage,
    Token(String),
    CancelLogIn,
    /// Asks AniList whose the pasted token is, and saves it when it's accepted.
    Check,
    Checked(Result<Login, String>),
    LogOut,
    /// Searches AniList for this series' title, to pick its entry.
    Pick(i64, String),
    Matches(i64, Result<Vec<Match>, String>),
    Choose(Choice),
    CancelPick,
    /// Takes the AniList list into the library, and puts the library on the list.
    Sync,
}

/// What the app does after an update.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Nothing,
    /// Logged in or out: tracking starts again.
    Account,
    /// The series was linked to an entry.
    Linked(i64),
    Sync,
}

/// A series whose entry is being picked.
pub struct Picking {
    pub series: i64,
    pub title: String,
    /// `None` while AniList is searched.
    pub matches: Option<Result<Vec<Match>, String>>,
}

#[derive(Default)]
pub struct Page {
    pub token: String,
    /// The approval page was opened, and the token field shows.
    pub pasting: bool,
    pub checking: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub picking: Option<Picking>,
    /// Each library series' link, as of the last [`Page::refresh`].
    pub links: HashMap<i64, Link>,
    /// Taking in the AniList list, or putting the library on it.
    pub syncing: bool,
    /// Series the last sync put in the library.
    pub joined: usize,
}

impl Page {
    /// Reads the links of `series` again, for the account logged in.
    pub fn refresh(&mut self, ctx: &Ctx, series: impl IntoIterator<Item = i64>) {
        self.links.clear();
        let Some(t) = &ctx.tracking else {
            return;
        };
        let account = t.account();
        for id in series {
            if let Ok(Some(link)) = ctx.db.link(id, ANILIST, &account) {
                self.links.insert(id, link);
            }
        }
    }

    /// The task to run, and what the app does next.
    pub fn update(
        &mut self,
        msg: Msg,
        ctx: &Ctx,
        tracking_file: &Path,
        rt: &Handle,
    ) -> (Task<Msg>, Outcome) {
        match msg {
            Msg::LogIn => {
                self.pasting = true;
                self.error = None;
                self.notice = None;
                let _ = open::that_detached(AUTHORIZE_URL);
                return (
                    iced::widget::operation::focus(TOKEN_INPUT),
                    Outcome::Nothing,
                );
            }
            Msg::OpenPage => {
                let _ = open::that_detached(AUTHORIZE_URL);
            }
            Msg::Token(token) => self.token = token,
            Msg::CancelLogIn => {
                self.pasting = false;
                self.token.clear();
                self.error = None;
            }
            Msg::Check => {
                if self.checking {
                    return (Task::none(), Outcome::Nothing);
                }
                self.checking = true;
                self.error = None;
                let token = self.token.clone();
                let job = rt.spawn(async move {
                    check_token(ENDPOINT, &token)
                        .await
                        .map_err(|e| format!("{e:#}"))
                });
                return (
                    Task::perform(job, |r| {
                        Msg::Checked(r.unwrap_or_else(|e| Err(e.to_string())))
                    }),
                    Outcome::Nothing,
                );
            }
            Msg::Checked(result) => {
                self.checking = false;
                let saved = result.and_then(|login| {
                    login::save(tracking_file, &login)
                        .map(|()| login.name)
                        .map_err(|e| format!("{e:#}"))
                });
                match saved {
                    Ok(name) => {
                        self.error = None;
                        self.pasting = false;
                        self.token.clear();
                        self.notice = Some(format!("Logged in to AniList as {name}."));
                        return (Task::none(), Outcome::Account);
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::LogOut => {
                self.picking = None;
                match login::remove(tracking_file) {
                    Ok(_) => {
                        self.notice = Some("Logged out of AniList.".into());
                        self.error = None;
                        return (Task::none(), Outcome::Account);
                    }
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            Msg::Pick(series, title) => {
                let Some(t) = &ctx.tracking else {
                    return (Task::none(), Outcome::Nothing);
                };
                self.picking = Some(Picking {
                    series,
                    title: title.clone(),
                    matches: None,
                });
                let tracker = t.tracker.clone();
                let job = rt.spawn(async move {
                    with_timeout(tracker.search(&title))
                        .await
                        .map_err(|e| note(&e))
                });
                return (
                    Task::perform(job, move |r| {
                        Msg::Matches(series, r.unwrap_or_else(|e| Err(e.to_string())))
                    }),
                    Outcome::Nothing,
                );
            }
            Msg::Matches(series, matches) => {
                if let Some(p) = self.picking.as_mut().filter(|p| p.series == series) {
                    p.matches = Some(matches);
                }
            }
            Msg::Choose(choice) => {
                let (Some(t), Some(p)) = (&ctx.tracking, self.picking.take()) else {
                    return (Task::none(), Outcome::Nothing);
                };
                // A new link sends hon's progress when it's ahead; AniList's comes in when
                // the series is opened.
                let saved = record(&ctx.db, t, p.series, &p.title, &choice)
                    .and_then(|said| t.read(&ctx.db, p.series).map(|()| said));
                match saved {
                    Ok(said) => {
                        self.error = None;
                        self.notice = (!said.is_empty()).then(|| format!("{}: {said}.", p.title));
                    }
                    Err(e) => self.error = Some(format!("couldn't save the link: {e:#}")),
                }
                if let Ok(Some(link)) = ctx.db.link(p.series, ANILIST, &t.account()) {
                    self.links.insert(p.series, link);
                }
                if matches!(choice, Choice::Link(_)) {
                    return (Task::none(), Outcome::Linked(p.series));
                }
            }
            Msg::CancelPick => self.picking = None,
            Msg::Sync => {
                self.error = None;
                self.notice = None;
                return (Task::none(), Outcome::Sync);
            }
        }
        (Task::none(), Outcome::Nothing)
    }
}

/// What a series' link says, for its row.
pub fn status(link: Option<&Link>) -> String {
    match link {
        None => "Not picked yet. Reading it sends nothing.".into(),
        Some(Link {
            remote_id: None, ..
        }) => "Not tracked.".into(),
        Some(Link {
            title: Some(title), ..
        }) => format!("Tracked as {title}."),
        Some(_) => "Tracked.".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hon::commands::track::Tracking;
    use hon_core::db::Db;
    use hon_core::model::ChapterNo;
    use hon_core::track::fake::Fake;

    use super::*;

    fn login() -> Login {
        Login {
            token: "tok".into(),
            user_id: 8,
            name: "sem".into(),
        }
    }

    fn ctx(dir: &Path, tracked: bool) -> Ctx {
        let db_file = dir.join("hon.db");
        // Before the syncer opens it on its own thread, so they don't both create it.
        let db = Db::open(&db_file).unwrap();
        let tracking = tracked.then(|| {
            let fake = Fake {
                matches: vec![Match {
                    id: 30013,
                    title: "One Piece".into(),
                    format: Some("MANGA".into()),
                    year: Some(1997),
                    chapters: None,
                }],
                ..Fake::default()
            };
            Tracking::with(login(), Arc::new(fake), &db_file)
        });
        Ctx {
            sources: Vec::new(),
            db,
            config: hon::config::Config::load(&hon::config::Paths::under(dir)).unwrap(),
            tracking,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_checked_token_is_saved_and_logging_out_forgets_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("anilist.json");
        let ctx = ctx(dir.path(), false);
        let rt = Handle::current();
        let mut page = Page::default();
        let _ = page.update(Msg::LogIn, &ctx, &file, &rt);
        assert!(page.pasting);
        let _ = page.update(Msg::Token("tok".into()), &ctx, &file, &rt);

        let (_, outcome) = page.update(Msg::Checked(Err("nope".into())), &ctx, &file, &rt);
        assert_eq!(outcome, Outcome::Nothing);
        assert_eq!(page.error.as_deref(), Some("nope"));
        assert!(page.pasting, "a refused token can be pasted again");

        let (_, outcome) = page.update(Msg::Checked(Ok(login())), &ctx, &file, &rt);
        assert_eq!(outcome, Outcome::Account);
        assert_eq!(page.error, None, "the refusal before is gone");
        assert!(!page.pasting && page.token.is_empty());
        assert_eq!(login::load(&file).unwrap(), Some(login()));

        let (_, outcome) = page.update(Msg::LogOut, &ctx, &file, &rt);
        assert_eq!(outcome, Outcome::Account);
        assert_eq!(login::load(&file).unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn picking_an_entry_links_the_series_and_queues_its_progress() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("anilist.json");
        let ctx = ctx(dir.path(), true);
        let series = ctx.db.series(&["one piece".into()], "One Piece").unwrap();
        ctx.db
            .set_read(series.id, ChapterNo::parse("3").unwrap(), true)
            .unwrap();
        let rt = Handle::current();
        let mut page = Page::default();
        page.refresh(&ctx, [series.id]);
        assert_eq!(
            status(page.links.get(&series.id)),
            "Not picked yet. Reading it sends nothing."
        );

        let _ = page.update(Msg::Pick(series.id, series.title.clone()), &ctx, &file, &rt);
        assert!(page.picking.as_ref().is_some_and(|p| p.matches.is_none()));
        let found = ctx
            .tracking
            .as_ref()
            .unwrap()
            .tracker
            .search("One Piece")
            .await
            .unwrap();
        let _ = page.update(Msg::Matches(series.id, Ok(found.clone())), &ctx, &file, &rt);
        let (_, outcome) = page.update(
            Msg::Choose(Choice::Link(found[0].clone())),
            &ctx,
            &file,
            &rt,
        );
        assert_eq!(outcome, Outcome::Linked(series.id));

        assert!(page.picking.is_none());
        assert_eq!(page.error, None);
        assert_eq!(
            page.notice.as_deref(),
            Some("One Piece: linked to AniList.")
        );
        assert_eq!(status(page.links.get(&series.id)), "Tracked as One Piece.");
        let link = ctx.db.link(series.id, ANILIST, "8").unwrap().unwrap();
        assert_eq!(link.remote_id, Some(30013));

        let _ = page.update(Msg::Pick(series.id, series.title.clone()), &ctx, &file, &rt);
        let _ = page.update(Msg::Choose(Choice::DontTrack), &ctx, &file, &rt);
        assert_eq!(status(page.links.get(&series.id)), "Not tracked.");
    }

    #[test]
    fn matches_for_another_series_are_dropped() {
        let mut picking = Page {
            picking: Some(Picking {
                series: 1,
                title: "A".into(),
                matches: None,
            }),
            ..Page::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = {
            let _inside = rt.enter();
            ctx(dir.path(), false)
        };
        let _ = picking.update(
            Msg::Matches(2, Ok(Vec::new())),
            &ctx,
            dir.path(),
            rt.handle(),
        );
        assert!(picking.picking.unwrap().matches.is_none());
    }
}
