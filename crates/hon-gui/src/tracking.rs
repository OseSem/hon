//! Settings → Tracking: logging in to AniList and out, instead of `hon login` and
//! `hon logout` in a terminal, and keeping the library and the AniList list in step. Which
//! entry a series is gets picked on its page.

use std::collections::HashMap;
use std::path::Path;

use hon::commands::track::check_token;
use hon_core::track::Match;
use hon_core::track::anilist::{AUTHORIZE_URL, ENDPOINT};
use hon_core::track::login::{self, Login};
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
    /// Takes the AniList list into the library, and puts the library on the list.
    Sync,
}

/// What the app does after an update.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Nothing,
    /// Logged in or out: tracking starts again.
    Account,
    Sync,
}

/// A series whose AniList entry is being picked, in a popup over the reader or its page.
pub struct Picking {
    pub series: i64,
    pub title: String,
    /// `None` while AniList is searched.
    pub matches: Option<Result<Vec<Match>, String>>,
    /// The matches' posters by entry id, as they come in.
    pub posters: HashMap<i64, iced::widget::image::Handle>,
    /// The match ← and → move to, and Enter picks.
    pub selected: usize,
}

impl Picking {
    pub fn new(series: i64, title: String) -> Picking {
        Picking {
            series,
            title,
            matches: None,
            posters: HashMap::new(),
            selected: 0,
        }
    }

    /// The matches found; none while searching or when the search failed.
    pub fn found(&self) -> &[Match] {
        match &self.matches {
            Some(Ok(matches)) => matches,
            _ => &[],
        }
    }
}

#[derive(Default)]
pub struct Page {
    pub token: String,
    /// The approval page was opened, and the token field shows.
    pub pasting: bool,
    pub checking: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// Taking in the AniList list, or putting the library on it.
    pub syncing: bool,
    /// Series the last sync put in the library.
    pub joined: usize,
}

impl Page {
    /// The task to run, and what the app does next.
    pub fn update(&mut self, msg: Msg, tracking_file: &Path, rt: &Handle) -> (Task<Msg>, Outcome) {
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
            Msg::LogOut => match login::remove(tracking_file) {
                Ok(_) => {
                    self.notice = Some("Logged out of AniList.".into());
                    self.error = None;
                    return (Task::none(), Outcome::Account);
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            },
            Msg::Sync => {
                self.error = None;
                self.notice = None;
                return (Task::none(), Outcome::Sync);
            }
        }
        (Task::none(), Outcome::Nothing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login() -> Login {
        Login {
            token: "tok".into(),
            user_id: 8,
            name: "sem".into(),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_checked_token_is_saved_and_logging_out_forgets_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("anilist.json");
        let rt = Handle::current();
        // As LogIn leaves it, without opening a browser.
        let mut page = Page {
            pasting: true,
            ..Page::default()
        };
        let _ = page.update(Msg::Token("tok".into()), &file, &rt);

        let (_, outcome) = page.update(Msg::Checked(Err("nope".into())), &file, &rt);
        assert_eq!(outcome, Outcome::Nothing);
        assert_eq!(page.error.as_deref(), Some("nope"));
        assert!(page.pasting, "a refused token can be pasted again");

        let (_, outcome) = page.update(Msg::Checked(Ok(login())), &file, &rt);
        assert_eq!(outcome, Outcome::Account);
        assert_eq!(page.error, None, "the refusal before is gone");
        assert!(!page.pasting && page.token.is_empty());
        assert_eq!(login::load(&file).unwrap(), Some(login()));

        let (_, outcome) = page.update(Msg::LogOut, &file, &rt);
        assert_eq!(outcome, Outcome::Account);
        assert_eq!(login::load(&file).unwrap(), None);
    }
}
