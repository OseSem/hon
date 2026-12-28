//! The user's categories in the app: which there are, which series are in them, and the two
//! popups that change them. One asks which categories a series goes in, the other makes,
//! renames, moves and deletes them. The rules are `hon_core::db`'s.

use std::collections::{HashMap, HashSet};

use hon::commands::Ctx;
use hon_core::db::{Category, NewSeries, Series};

use crate::task::{Task, widget};
use crate::ui::keyboard::{Key, Named};
use crate::{App, Message, Screen, Shelf};

/// The field a new category is named in, in both popups.
pub const NEW_INPUT: &str = "category-new";
pub const RENAME_INPUT: &str = "category-rename";
/// Both popups' list of categories.
pub const LIST: &str = "category-list";

#[derive(Debug, Clone)]
pub enum Msg {
    /// Asks which categories a library series is in.
    File(i64),
    /// Shows every category, to change them.
    Edit,
    /// Closes the popup, leaving what wasn't saved.
    Close,
    /// Saves what the popup has open, then closes it.
    Save,
    /// Puts the series asked about in a category, or takes it out.
    Tick(i64),
    /// A new category's name, as it's typed.
    Draft(String),
    Create,
    /// Starts renaming a category, or asking whether to delete it.
    Rename(i64),
    Delete(i64),
    /// The name being typed for the category being renamed.
    NewName(String),
    /// Goes ahead with the rename or the delete.
    Confirm,
    /// Leaves the category being renamed or deleted as it is.
    Keep,
    /// Moves a category to this place in the order.
    Move(i64, usize),
    NewSeries(NewSeries),
}

#[derive(Default)]
pub struct State {
    /// Every category, in order.
    pub all: Vec<Category>,
    /// The categories of each library series in any, by series id.
    pub of: HashMap<i64, Vec<i64>>,
    pub new_series: NewSeries,
    pub popup: Option<Popup>,
}

pub struct Popup {
    pub kind: Kind,
    pub draft: String,
    /// Why the last name was refused.
    pub error: Option<String>,
}

pub enum Kind {
    /// Which categories a series goes in; `adding` when it joins the library with them.
    File {
        series: Series,
        adding: bool,
        ticked: HashSet<i64>,
    },
    Edit(Option<Change>),
}

/// What's about to happen to a category in the list.
pub enum Change {
    Rename(i64, String),
    Delete(i64),
}

impl State {
    pub fn has(&self, id: i64) -> bool {
        self.all.iter().any(|c| c.id == id)
    }

    /// How many library series are in a category.
    pub fn count(&self, id: i64) -> usize {
        self.of.values().filter(|of| of.contains(&id)).count()
    }

    /// The names of the categories a series is in, in order.
    pub fn names_of(&self, series: i64) -> Vec<&str> {
        let of = self.of.get(&series).map(Vec::as_slice).unwrap_or(&[]);
        self.all
            .iter()
            .filter(|c| of.contains(&c.id))
            .map(|c| c.name.as_str())
            .collect()
    }

    /// Opens a popup with its list at the top, ready to type when there's nothing to pick.
    fn open(&mut self, kind: Kind) -> Task<Message> {
        self.popup = Some(Popup {
            kind,
            draft: String::new(),
            error: None,
        });
        let top = widget::scroll_to(LIST, widget::AbsoluteOffset::default());
        if self.all.is_empty() {
            return Task::batch([top, widget::focus(NEW_INPUT)]);
        }
        top
    }
}

impl App {
    /// Reads the categories again. A shelf whose category is gone becomes All.
    pub(crate) fn refresh_categories(&mut self, ctx: &Ctx) {
        let read = || {
            anyhow::Ok((
                ctx.db.categories()?,
                ctx.db.library_categories()?,
                ctx.db.new_series()?,
            ))
        };
        match read() {
            Ok((all, of, new_series)) => {
                self.categories.all = all;
                self.categories.of = of;
                self.categories.new_series = new_series;
            }
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        if let Screen::Library(Shelf::Category(id)) = self.screen
            && !self.categories.has(id)
        {
            self.screen = Screen::Library(Shelf::All);
        }
    }

    /// Asks which categories `series` goes in: to add it with them, or to change them.
    pub(crate) fn ask_categories(&mut self, ctx: &Ctx, series: i64) -> Task<Message> {
        let asked = ctx
            .db
            .series_by_id(series)
            .and_then(|s| Ok((s, ctx.db.series_categories(series)?)));
        match asked {
            Ok((Some(series), of)) => {
                let adding = !self.in_library(series.id);
                return self.categories.open(Kind::File {
                    series,
                    adding,
                    ticked: of.into_iter().collect(),
                });
            }
            Ok((None, _)) => {}
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        Task::none()
    }

    pub(crate) fn change_categories(&mut self, ctx: &Ctx, msg: Msg) -> Task<Message> {
        match msg {
            Msg::File(series) => return self.ask_categories(ctx, series),
            Msg::Edit => return self.categories.open(Kind::Edit(None)),
            Msg::Close => {
                self.categories.popup = None;
                return Task::none();
            }
            Msg::NewSeries(to) => {
                if let Err(e) = ctx.db.set_new_series(to) {
                    self.notes.push(format!("{e:#}"));
                }
                self.refresh_categories(ctx);
                return Task::none();
            }
            Msg::Move(id, to) => {
                if let Err(e) = ctx.db.move_category(id, to) {
                    self.notes.push(format!("{e:#}"));
                }
                self.refresh_categories(ctx);
                return Task::none();
            }
            Msg::Save => return self.save_categories(ctx),
            Msg::Create => {
                if !self.create_category(ctx) {
                    return Task::none();
                }
                // The new one is last: show it.
                let end = widget::AbsoluteOffset { x: 0., y: 1e6 };
                return Task::batch([widget::scroll_to(LIST, end), widget::focus(NEW_INPUT)]);
            }
            Msg::Confirm => {
                self.confirm_change(ctx);
                return Task::none();
            }
            Msg::Tick(_)
            | Msg::Draft(_)
            | Msg::Rename(_)
            | Msg::Delete(_)
            | Msg::NewName(_)
            | Msg::Keep => {}
        }
        let name = |id| {
            let found = self.categories.all.iter().find(|c| c.id == id);
            found.map(|c| c.name.clone()).unwrap_or_default()
        };
        let renaming = match msg {
            Msg::Rename(id) => Some(Change::Rename(id, name(id))),
            _ => None,
        };
        let Some(popup) = &mut self.categories.popup else {
            return Task::none();
        };
        popup.error = None;
        match (msg, &mut popup.kind) {
            (Msg::Draft(name), _) => popup.draft = name,
            (Msg::Tick(id), Kind::File { ticked, .. }) => {
                if !ticked.remove(&id) {
                    ticked.insert(id);
                }
            }
            (Msg::Rename(_), Kind::Edit(change)) => {
                *change = renaming;
                return widget::focus(RENAME_INPUT);
            }
            (Msg::Delete(id), Kind::Edit(change)) => *change = Some(Change::Delete(id)),
            (Msg::NewName(name), Kind::Edit(Some(Change::Rename(_, to)))) => *to = name,
            (Msg::Keep, Kind::Edit(change)) => *change = None,
            _ => {}
        }
        Task::none()
    }

    /// Makes the category typed, ticked when a series is asked about. False when it was
    /// refused, with why in the popup. Nothing typed is nothing to make.
    fn create_category(&mut self, ctx: &Ctx) -> bool {
        let Some(popup) = &mut self.categories.popup else {
            return false;
        };
        if popup.draft.trim().is_empty() {
            return true;
        }
        let made = match ctx.db.create_category(&popup.draft) {
            Ok(made) => made,
            Err(e) => {
                popup.error = Some(format!("{e:#}"));
                return false;
            }
        };
        popup.draft.clear();
        popup.error = None;
        match &mut popup.kind {
            Kind::File { ticked, .. } => {
                ticked.insert(made.id);
            }
            Kind::Edit(change) => *change = None,
        }
        self.refresh_categories(ctx);
        true
    }

    /// Renames or deletes the category the list asks about. False when the name was refused.
    fn confirm_change(&mut self, ctx: &Ctx) -> bool {
        let Some(popup) = &mut self.categories.popup else {
            return false;
        };
        let Kind::Edit(change) = &mut popup.kind else {
            return true;
        };
        let done = match change {
            Some(Change::Rename(id, name)) => ctx.db.rename_category(*id, name),
            Some(Change::Delete(id)) => ctx.db.delete_category(*id),
            None => return true,
        };
        if let Err(e) = done {
            popup.error = Some(format!("{e:#}"));
            return false;
        }
        *change = None;
        popup.error = None;
        self.refresh_categories(ctx);
        true
    }

    /// Takes in a name still being typed, saves the series' categories when one is asked
    /// about, and closes the popup. A name that's refused keeps it open.
    fn save_categories(&mut self, ctx: &Ctx) -> Task<Message> {
        // A delete needs its own yes: Done isn't it.
        let deleting = matches!(
            self.categories.popup.as_ref().map(|p| &p.kind),
            Some(Kind::Edit(Some(Change::Delete(_))))
        );
        if (!deleting && !self.confirm_change(ctx)) || !self.create_category(ctx) {
            return Task::none();
        }
        let Some(Popup {
            kind:
                Kind::File {
                    series,
                    adding,
                    ticked,
                },
            ..
        }) = self.categories.popup.take()
        else {
            return Task::none();
        };
        let ticked: Vec<i64> = ticked.into_iter().collect();
        let saved = if adding {
            ctx.db.add_to_library_in(series.id, &ticked)
        } else {
            ctx.db.set_series_categories(series.id, &ticked)
        };
        if let Err(e) = saved {
            self.notes.push(format!("{e:#}"));
        }
        if !adding {
            self.refresh_categories(ctx);
            return Task::none();
        }
        let library = self.refresh_library();
        Task::batch([library, self.send_to_list(ctx, series.id)])
    }

    /// Keys while a popup is open are the popup's: Esc closes it, or leaves the category
    /// being changed first, and Enter saves.
    pub(crate) fn category_key(&mut self, key: &Key) -> Option<Task<Message>> {
        let popup = self.categories.popup.as_ref()?;
        let changing = matches!(popup.kind, Kind::Edit(Some(_)));
        let msg = match key.as_ref() {
            Key::Named(Named::Escape) if changing => Msg::Keep,
            Key::Named(Named::Escape) => Msg::Close,
            Key::Named(Named::Enter) => Msg::Save,
            _ => return Some(Task::none()),
        };
        Some(self.update(Message::Categories(msg)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshots::Harness;

    fn say(h: &mut Harness, msg: Msg) {
        h.send(Message::Categories(msg));
    }

    fn make(h: &mut Harness, name: &str) -> i64 {
        say(h, Msg::Draft(name.into()));
        say(h, Msg::Create);
        h.app.categories.all.last().unwrap().id
    }

    fn names(h: &Harness) -> Vec<&str> {
        let all = h.app.categories.all.iter();
        all.map(|c| c.name.as_str()).collect()
    }

    fn error(h: &Harness) -> Option<&str> {
        h.app.categories.popup.as_ref()?.error.as_deref()
    }

    #[test]
    fn adding_asks_once_there_are_categories() {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, ids) = Harness::with_series(dir.path(), &["One", "Two", "Three"]);
        h.send(Message::ToggleLibrary(ids[0]));
        assert!(h.app.in_library(ids[0]), "with no categories it just adds");
        assert!(h.app.categories.popup.is_none());

        say(&mut h, Msg::Edit);
        let weekly = make(&mut h, "Weekly");
        say(&mut h, Msg::Save);
        assert!(h.app.categories.popup.is_none());

        h.send(Message::ToggleLibrary(ids[1]));
        assert!(h.app.categories.popup.is_some(), "now it asks");
        assert!(!h.app.in_library(ids[1]), "and adds nothing yet");
        h.send(Message::MouseBack);
        assert!(h.app.categories.popup.is_none());
        assert!(!h.app.in_library(ids[1]), "backing out adds nothing");

        // A name typed and never added with its button still counts when saving.
        h.send(Message::ToggleLibrary(ids[1]));
        say(&mut h, Msg::Tick(weekly));
        say(&mut h, Msg::Draft("Finished".into()));
        say(&mut h, Msg::Save);
        assert!(h.app.in_library(ids[1]));
        assert_eq!(h.app.categories.names_of(ids[1]), ["Weekly", "Finished"]);

        // Out and in again: the popup has its old categories ticked.
        h.send(Message::ToggleLibrary(ids[1]));
        assert!(h.app.categories.names_of(ids[1]).is_empty());
        h.send(Message::ToggleLibrary(ids[1]));
        say(&mut h, Msg::Save);
        assert_eq!(h.app.categories.names_of(ids[1]), ["Weekly", "Finished"]);

        say(&mut h, Msg::NewSeries(NewSeries::Category(weekly)));
        h.send(Message::ToggleLibrary(ids[2]));
        assert!(h.app.categories.popup.is_none(), "the setting answers");
        assert_eq!(h.app.categories.names_of(ids[2]), ["Weekly"]);
    }

    #[test]
    fn names_are_checked_and_deleting_wants_a_yes() {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, ids) = Harness::with_series(dir.path(), &["One"]);
        h.send(Message::ToggleLibrary(ids[0]));
        say(&mut h, Msg::Edit);
        let a = make(&mut h, "A");
        let b = make(&mut h, "B");
        say(&mut h, Msg::Draft(" a ".into()));
        say(&mut h, Msg::Save);
        assert_eq!(
            error(&h),
            Some("You already have a category called A."),
            "a refused name keeps the popup open"
        );
        say(&mut h, Msg::Draft(String::new()));
        assert_eq!(error(&h), None);

        say(&mut h, Msg::Rename(b));
        say(&mut h, Msg::NewName("A".into()));
        say(&mut h, Msg::Confirm);
        assert!(error(&h).is_some());
        say(&mut h, Msg::NewName("Bee".into()));
        say(&mut h, Msg::Save);
        assert!(h.app.categories.popup.is_none(), "Done saves the new name");
        assert_eq!(names(&h), ["A", "Bee"]);

        say(&mut h, Msg::File(ids[0]));
        say(&mut h, Msg::Tick(a));
        say(&mut h, Msg::Save);
        h.send(Message::Nav(Screen::Library(Shelf::Category(a))));
        assert_eq!(h.app.shelf(Shelf::Category(a)).len(), 1);
        say(&mut h, Msg::Edit);
        say(&mut h, Msg::Delete(a));
        say(&mut h, Msg::Save);
        assert_eq!(names(&h), ["A", "Bee"], "Done isn't a yes to deleting");
        say(&mut h, Msg::Edit);
        say(&mut h, Msg::Delete(a));
        say(&mut h, Msg::Confirm);
        assert_eq!(names(&h), ["Bee"]);
        assert_eq!(
            h.app.screen,
            Screen::Library(Shelf::All),
            "its shelf is gone"
        );
        assert_eq!(h.app.shelf(Shelf::All).len(), 1, "its series isn't");
    }
}
