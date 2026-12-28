//! Settings → Backup: `hon backup` and `hon restore` in the window. Reading and writing a
//! backup runs on a blocking thread; the restore itself runs in [`crate::App`], so nothing
//! can write the old settings back before hon starts over with the restored ones.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, IntoElement, ParentElement, Styled, div, px};
use hon::backup::{self, Backup, Choices, Plan, RepoAsk, Report, Settings};
use hon::config::{Paths, collapse_home};
use hon_core::backup::SavedRepo;
use hon_core::db::{Db, Mode};
use hon_core::plugins::runtime::display_text;
use hon_core::plugins::store::{Installed, Store};
use tokio::runtime::Handle;

use crate::task::Task;
use crate::theme::{self, alpha, colors, icon};
use crate::ui;
use crate::views::common::{column, group, row, seg_text, segmented, setting, switch};
use crate::{App, Message, send, send_with};

#[derive(Debug, Clone)]
pub enum Msg {
    /// Asks where to save a backup.
    Save,
    SaveTo(Option<PathBuf>),
    /// What was saved, as a line to show.
    Saved(Result<String, String>),
    /// Asks which backup to restore.
    Choose,
    Chosen(Option<PathBuf>),
    Opened(PathBuf, Result<Arc<Backup>, String>),
    Replace(bool),
    Settings(bool),
    Viewer(bool),
    Repo(usize, bool),
    Cancel,
    Restore,
    /// What came of installing the repos agreed to.
    Installed(Result<Vec<Installed>, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Saving,
    Reading,
    Installing,
}

/// A backup that was read, and what's picked for restoring it.
pub struct Restoring {
    pub from: PathBuf,
    pub backup: Arc<Backup>,
    pub plan: Plan,
    replace: bool,
    settings: bool,
    viewer: bool,
    /// Whether each of the plan's repos was agreed to.
    repos: Vec<bool>,
}

impl Restoring {
    pub fn choices(&self) -> Choices {
        Choices {
            mode: if self.replace {
                Mode::Replace
            } else {
                Mode::Merge
            },
            settings: if self.settings {
                Settings::Yes
            } else {
                Settings::No
            },
            viewer: self.viewer,
        }
    }

    fn agreed(&self) -> impl Iterator<Item = (&RepoAsk, bool)> {
        self.plan.repos.iter().zip(self.repos.iter().copied())
    }
}

#[derive(Default)]
pub struct Page {
    busy: Option<Busy>,
    restoring: Option<Restoring>,
    notice: Option<String>,
    /// What the last restore left out, and where to find what was here before.
    details: Vec<String>,
    error: Option<String>,
}

impl Page {
    /// Handles all but `Restore`, which is the app's.
    pub fn update(&mut self, msg: Msg, paths: &Paths, db: &Db, rt: &Handle) -> Task<Msg> {
        let answer = matches!(msg, Msg::Saved(_) | Msg::Opened(..) | Msg::Installed(_));
        if self.busy.is_some() && !answer {
            return Task::none();
        }
        match msg {
            Msg::Save => {
                let pick = rfd::AsyncFileDialog::new()
                    .set_title("Save a backup")
                    .set_file_name(backup::default_name())
                    .add_filter("hon backup", &["zip"])
                    .save_file();
                return Task::perform(pick, |f| Msg::SaveTo(f.map(|f| f.path().to_path_buf())));
            }
            Msg::SaveTo(Some(path)) => {
                self.start(Busy::Saving);
                let paths = paths.clone();
                let job = rt.spawn_blocking(move || {
                    let db = Db::open(&paths.db_file)?;
                    // The dialog asked before picking a file that's there.
                    let made = backup::save(&paths, &db, &path, true)?;
                    anyhow::Ok(format!(
                        "Saved {} to {}.",
                        made.summary(),
                        collapse_home(&path)
                    ))
                });
                return Task::perform(job, |r| Msg::Saved(flat(r)));
            }
            Msg::Saved(saved) => {
                self.busy = None;
                match saved {
                    Ok(notice) => self.notice = Some(notice),
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::Choose => {
                let pick = rfd::AsyncFileDialog::new()
                    .set_title("Restore a hon backup")
                    .add_filter("hon backup", &["zip"])
                    .pick_file();
                return Task::perform(pick, |f| Msg::Chosen(f.map(|f| f.path().to_path_buf())));
            }
            Msg::Chosen(Some(path)) => {
                self.start(Busy::Reading);
                self.restoring = None;
                let from = path.clone();
                let job = rt.spawn_blocking(move || Backup::open(&path).map(Arc::new));
                return Task::perform(job, |r| Msg::Opened(from, flat(r)));
            }
            Msg::Opened(from, opened) => {
                self.busy = None;
                match opened {
                    Ok(backup) => self.opened(from, backup, paths, db),
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::Replace(on) => self.change(paths, db, |r| r.replace = on),
            Msg::Settings(on) => self.change(paths, db, |r| r.settings = on),
            Msg::Viewer(on) => self.change(paths, db, |r| r.viewer = on),
            Msg::Repo(i, on) => {
                if let Some(agreed) = self.restoring.as_mut().and_then(|r| r.repos.get_mut(i)) {
                    *agreed = on;
                }
            }
            Msg::Cancel => {
                self.restoring = None;
                self.error = None;
            }
            Msg::Installed(done) => {
                self.busy = None;
                match done {
                    Ok(done) => self.installed(&done),
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::SaveTo(None) | Msg::Chosen(None) | Msg::Restore => {}
        }
        Task::none()
    }

    fn start(&mut self, busy: Busy) {
        self.busy = Some(busy);
        self.notice = None;
        self.details.clear();
        self.error = None;
    }

    fn opened(&mut self, from: PathBuf, backup: Arc<Backup>, paths: &Paths, db: &Db) {
        let mut restoring = Restoring {
            from,
            backup,
            plan: Plan::default(),
            replace: false,
            settings: false,
            viewer: false,
            repos: Vec::new(),
        };
        let choices = restoring.choices();
        match restoring.backup.plan(paths, db, &choices) {
            Ok(plan) => {
                restoring.settings = plan.settings_unset;
                restoring.repos = vec![false; plan.repos.len()];
                restoring.plan = plan;
                self.restoring = Some(restoring);
                self.change(paths, db, |_| {});
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Changes what's picked; whether there's a viewer to ask about depends on it.
    fn change(&mut self, paths: &Paths, db: &Db, change: impl FnOnce(&mut Restoring)) {
        let Some(r) = &mut self.restoring else {
            return;
        };
        change(r);
        match r.backup.plan(paths, db, &r.choices()) {
            Ok(plan) => {
                r.viewer &= plan.viewer.is_some();
                r.plan.viewer = plan.viewer;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// The restore to run, when nothing else is going on.
    pub fn ready(&self) -> Option<&Restoring> {
        self.restoring.as_ref().filter(|_| self.busy.is_none())
    }

    /// What's under way, to follow "hon is still".
    pub fn busy_with(&self) -> Option<&'static str> {
        self.busy.map(|busy| match busy {
            Busy::Saving => "saving a backup",
            Busy::Reading => "reading a backup",
            Busy::Installing => "installing the backup's sources",
        })
    }

    #[cfg(test)]
    pub fn details(&self) -> &[String] {
        &self.details
    }

    pub fn failed(&mut self, e: String) {
        self.error = Some(e);
    }

    /// Shows what a restore did, and installs from the repos that were agreed to.
    pub fn restored(&mut self, report: &Report, paths: &Paths, rt: &Handle) -> Task<Msg> {
        let Some(r) = self.restoring.take() else {
            return Task::none();
        };
        self.error = None;
        let how = if r.replace { "in place of" } else { "into" };
        self.notice = Some(format!(
            "Restored {} {how} what was here.",
            r.backup.series_count()
        ));
        let mut details = Vec::new();
        if r.backup.has_settings() && !report.settings {
            details.push("Your settings stayed as they were.".to_string());
        }
        details.extend(report.skipped.iter().map(|s| format!("Left out: {s}.")));
        for (location, why) in &r.plan.unavailable {
            details.push(format!("Left out: the source repo {location}: {why}."));
        }
        for (wanted, _) in r.agreed().filter(|(_, yes)| !yes) {
            details.push(format!("Left out: {}.", left_out(wanted)));
        }
        if r.backup.has_links() {
            details.push(
                "AniList hears about a restored series once you read a chapter of it.".into(),
            );
        }
        details.push(format!(
            "What was here before is in {}.",
            collapse_home(&report.before)
        ));
        self.details = details;

        let agreed = r.agreed().filter(|(_, yes)| *yes);
        let repos: Vec<SavedRepo> = agreed.map(|(w, _)| w.repo.clone()).collect();
        if repos.is_empty() {
            return Task::none();
        }
        self.busy = Some(Busy::Installing);
        let (paths, handle) = (paths.clone(), rt.clone());
        let job = rt.spawn_blocking(move || {
            let db = Db::open(&paths.db_file)?;
            handle.block_on(async {
                let store = Store::new(&db, &paths.plugins_dir);
                let mut done = Vec::new();
                for repo in &repos {
                    done.push(store.install_saved(repo).await);
                }
                anyhow::Ok(done)
            })
        });
        Task::perform(job, |r| Msg::Installed(flat(r)))
    }

    fn installed(&mut self, done: &[Installed]) {
        let sources: Vec<&str> = done
            .iter()
            .flat_map(|d| &d.sources)
            .map(String::as_str)
            .collect();
        if !sources.is_empty() {
            let line = format!("Installed {}.", sources.join(", "));
            self.details.insert(0, line);
        }
        let failed: Vec<String> = done
            .iter()
            .flat_map(|d| &d.failed)
            .map(|(what, why)| format!("Couldn't install {}: {why}", display_text(what)))
            .collect();
        self.error = (!failed.is_empty()).then(|| failed.join("\n"));
    }
}

fn flat<T>(r: Result<anyhow::Result<T>, tokio::task::JoinError>) -> Result<T, String> {
    match r {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) => Err(display_text(&format!("{e:#}"))),
        Err(e) => Err(e.to_string()),
    }
}

fn left_out(wanted: &RepoAsk) -> String {
    let repo = &wanted.repo;
    if wanted.new {
        return format!("the source repo {}", display_text(&repo.location));
    }
    format!("{} from {}", repo.sources.join(", "), repo.name)
}

/// The Backup pane.
pub fn pane(app: &App) -> Vec<AnyElement> {
    let page = app.backup();
    let idle = page.busy.is_none();
    let button = |id: &'static str, label: &'static str, msg: Msg| {
        pill(id, theme::secondary, label, idle.then_some(msg))
    };
    let mut out = vec![
        group(
            None,
            vec![
                setting(
                    "Back up",
                    "Your library, categories, progress, bookmarks, settings, sources and \
                     AniList links, in one file. Downloads and your AniList login stay out.",
                    button(
                        "backup-save",
                        if page.busy == Some(Busy::Saving) {
                            "Saving…"
                        } else {
                            "Save…"
                        },
                        Msg::Save,
                    ),
                )
                .into_any_element(),
                setting(
                    "Restore",
                    "From a backup made here, in hon in the terminal, or on another computer.",
                    button(
                        "backup-choose",
                        if page.busy == Some(Busy::Reading) {
                            "Reading…"
                        } else {
                            "Choose…"
                        },
                        Msg::Choose,
                    ),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
    ];
    if let Some(e) = &page.error {
        out.push(banner(icon::ALERT, colors().danger, e, &[]));
    }
    if let Some(n) = &page.notice {
        out.push(banner(
            icon::CIRCLE_CHECK,
            colors().accent,
            n,
            &page.details,
        ));
    }
    if page.busy == Some(Busy::Installing) {
        let line = "Installing the sources…";
        out.push(banner(icon::PUZZLE, colors().muted, line, &[]));
    }
    if let Some(r) = &page.restoring {
        out.push(restoring(r, app.restore_waits_for()));
    }
    out
}

fn restoring(r: &Restoring, waits_for: Option<&'static str>) -> AnyElement {
    let choice = |id: &'static str, label: &'static str, on: bool, replace: bool| {
        seg_text(id, label, on, Message::Backup(Msg::Replace(replace)))
    };
    let mut rows = vec![
        setting(
            "What's here now",
            if r.replace {
                "Your library, categories, progress, bookmarks, AniList links and settings \
                 become the backup's. Progress still waiting to go to AniList is dropped. Installed \
                 sources stay."
            } else {
                "Stays, with the backup's added to it. Chapters read in either are read."
            },
            segmented(vec![
                choice("restore-merge", "Merge", !r.replace, false),
                choice("restore-replace", "Replace", r.replace, true),
            ]),
        )
        .into_any_element(),
    ];
    if r.backup.has_settings() && !r.replace {
        rows.push(
            setting(
                "Restore settings too",
                "In place of the ones here, those of your sources included.",
                switch(
                    "restore-settings",
                    r.settings,
                    send_with(|on| Message::Backup(Msg::Settings(on))),
                ),
            )
            .into_any_element(),
        );
    }
    if let Some(viewer) = &r.plan.viewer {
        rows.push(
            setting(
                "Use its viewer command",
                format!(
                    "hon in the terminal would run \"{}\" to open chapters.",
                    display_text(viewer)
                ),
                switch(
                    "restore-viewer",
                    r.viewer,
                    send_with(|on| Message::Backup(Msg::Viewer(on))),
                ),
            )
            .into_any_element(),
        );
    }
    for (i, (wanted, yes)) in r.agreed().enumerate() {
        let (name, help) = repo_lines(wanted);
        rows.push(
            setting(
                &name,
                help,
                switch(
                    ("restore-repo", i),
                    yes,
                    send_with(move |on| Message::Backup(Msg::Repo(i, on))),
                ),
            )
            .into_any_element(),
        );
    }
    for (location, why) in &r.plan.unavailable {
        let name = format!("Can't add {location}");
        rows.push(setting(&name, why.clone(), div()).into_any_element());
    }
    let title = format!("Backup from {}, {}", r.backup.made(), r.backup.summary());
    let go = if r.replace { "Replace" } else { "Restore" };
    let restore = waits_for.is_none().then_some(Msg::Restore);
    let buttons = row(10.)
        .w_full()
        .child(
            ui::text(waits_for.unwrap_or_default(), 13., theme::BODY)
                .text_color(colors().muted)
                .flex_1()
                .min_w_0(),
        )
        .child(pill(
            "restore-cancel",
            theme::secondary,
            "Cancel",
            Some(Msg::Cancel),
        ))
        .child(pill("restore-go", theme::primary, go, restore));
    column(16.)
        .child(group(Some(&title), rows))
        .child(buttons)
        .into_any_element()
}

fn repo_lines(wanted: &RepoAsk) -> (String, String) {
    let repo = &wanted.repo;
    let sources = repo.sources.join(", ");
    if !wanted.new {
        let help = format!("From {}, a repo you have.", repo.name);
        return (format!("Install {sources}"), help);
    }
    let installs = match repo.sources.len() {
        0 => String::new(),
        _ => format!(" Installs {sources}."),
    };
    (
        format!("Add the source repo {}", display_text(&repo.location)),
        format!(
            "Signed with {}.{installs} Only turn this on for a repo you know.",
            repo.pubkey
        ),
    )
}

fn pill(
    id: &'static str,
    style: impl Fn(ui::Status) -> ui::Look,
    label: &'static str,
    msg: Option<Msg>,
) -> impl IntoElement {
    ui::button(id, style, msg.map(|m| send(Message::Backup(m))))
        .flex_none()
        .px(px(16.))
        .py(px(7.))
        .child(ui::text(label, 13., theme::SEMI))
}

/// What came of the last thing done, with more about it under it.
fn banner(glyph: char, color: theme::Color, line: &str, details: &[String]) -> AnyElement {
    let text = |line: &str| ui::text(line.to_string(), 13., theme::BODY);
    theme::fill(alpha(color, 0.1), 10.)
        .on(row(12.))
        .items_start()
        .w_full()
        .px(px(16.))
        .py(px(12.))
        .child(ui::icon(glyph, 16.).text_color(color))
        .child(
            column(6.)
                .flex_1()
                .min_w_0()
                .child(text(line))
                .when(!details.is_empty(), |c| {
                    c.children(details.iter().map(|d| text(d).text_color(colors().muted)))
                }),
        )
        .into_any_element()
}
