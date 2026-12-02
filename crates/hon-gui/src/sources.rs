//! The Sources screen: the repos sources come from and the sources they offer, installed,
//! updated and removed here instead of with `hon repo` and `hon source` in a terminal.
//!
//! Fetching a repo or a plugin runs on a blocking thread with its own database connection,
//! since a [`Store`] borrows a [`Db`] that can't cross threads. Removing is quick and runs
//! in place.

use std::path::PathBuf;

use hon_core::db::Db;
use hon_core::plugins::runtime::display_text;
use hon_core::plugins::store::{RepoInfo, SourceRow, Status, Store, UpdateReport};
use iced::widget::{Column, Row, button, column, container, row, space, text, text_input};
use iced::{Alignment, Background, Border, Element, Length, Padding, Task, Theme};
use tokio::runtime::Handle;

use crate::theme::{self, colors, icon};

const REPO_INPUT: &str = "repo-location";

/// Which sources the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Installed,
    Updates,
}

/// What's running. One change at a time, so the lists never race each other.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Busy {
    Adding,
    Updating,
    /// Installing or updating this source.
    Source(String),
}

#[derive(Debug, Clone)]
pub enum Msg {
    Location(String),
    Key(String),
    Git(bool),
    Nsfw(bool),
    Filter(Filter),
    Search(String),
    AddRepo,
    /// Asks once more before removing the repo at this location.
    AskRemoveRepo(String),
    RemoveRepo(String),
    CancelRemove,
    /// Installs the source with this id from the repo at this location.
    Install(String, String),
    /// Asks which repo to install this source from, when more than one offers it.
    ChooseRepo(String),
    CancelChoose,
    /// Refreshes the repo this installed source came from and updates it.
    UpdateSource(String),
    UpdateAll,
    Remove(String),
    Done(Result<Done, String>),
}

#[derive(Debug, Clone)]
pub enum Done {
    Added(RepoInfo),
    Installed(String),
    Updated(UpdateReport),
}

enum Op {
    Add {
        location: String,
        git: bool,
        key: Option<String>,
    },
    /// A source's id, and the location of the repo to take it from.
    Install(String, String),
    Update(Option<String>),
}

impl Op {
    async fn run(self, store: &Store<'_>) -> anyhow::Result<Done> {
        Ok(match self {
            Op::Add { location, git, key } => {
                Done::Added(store.add_repo(&location, git, key.as_deref()).await?)
            }
            Op::Install(id, location) => {
                store.install_from(&id, Some(&location)).await?;
                Done::Installed(id)
            }
            Op::Update(id) => Done::Updated(store.update(id.as_deref()).await?),
        })
    }
}

/// A source as the list shows it: the row that speaks for it, and every repo's row for it.
struct Listed<'a> {
    row: &'a SourceRow,
    offers: Vec<&'a SourceRow>,
}

impl Listed<'_> {
    /// More than one repo offers it and none of them is installed, so installing asks which.
    fn asks(&self) -> bool {
        self.offers.len() > 1 && self.row.installed.is_none()
    }
}

pub struct Page {
    db_file: PathBuf,
    plugins_dir: PathBuf,
    repos: Vec<RepoInfo>,
    rows: Vec<SourceRow>,
    location: String,
    key: String,
    git: bool,
    nsfw: bool,
    filter: Filter,
    search: String,
    busy: Option<Busy>,
    confirm: Option<String>,
    /// The source whose repos are listed to pick from.
    choosing: Option<String>,
    /// What the last change did.
    notice: Option<String>,
    error: Option<String>,
}

impl Page {
    pub fn new(db_file: PathBuf, plugins_dir: PathBuf) -> Page {
        Page {
            db_file,
            plugins_dir,
            repos: Vec::new(),
            rows: Vec::new(),
            location: String::new(),
            key: String::new(),
            git: false,
            nsfw: false,
            filter: Filter::All,
            search: String::new(),
            busy: None,
            confirm: None,
            choosing: None,
            notice: None,
            error: None,
        }
    }

    pub fn plugins_dir(&self) -> &std::path::Path {
        &self.plugins_dir
    }

    /// Reads the repos and sources again, as of their last sync.
    pub fn refresh(&mut self, db: &Db) {
        let store = Store::new(db, &self.plugins_dir);
        let listed = store
            .list_repos()
            .and_then(|repos| Ok((repos, store.list_sources(self.nsfw)?)));
        match listed {
            Ok((repos, rows)) => {
                self.repos = repos;
                self.rows = rows;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Handles `msg`; the `bool` says the installed sources changed and need loading again.
    pub fn update(&mut self, msg: Msg, db: &Db, rt: &Handle) -> (Task<Msg>, bool) {
        if self.busy.is_some()
            && !matches!(
                msg,
                Msg::Done(_) | Msg::Location(_) | Msg::Key(_) | Msg::Search(_)
            )
        {
            return (Task::none(), false);
        }
        match msg {
            Msg::Location(s) => self.location = s,
            Msg::Key(s) => self.key = s,
            Msg::Git(on) => self.git = on,
            Msg::Nsfw(on) => {
                self.nsfw = on;
                self.refresh(db);
            }
            Msg::Filter(f) => self.filter = f,
            Msg::Search(s) => self.search = s,
            Msg::AddRepo => {
                let location = self.location.trim().to_string();
                if location.is_empty() {
                    return (iced::widget::operation::focus(REPO_INPUT), false);
                }
                let key = Some(self.key.trim().to_string()).filter(|k| !k.is_empty());
                let op = Op::Add {
                    location,
                    git: self.git,
                    key,
                };
                return (self.start(Busy::Adding, op, rt), false);
            }
            Msg::AskRemoveRepo(location) => self.confirm = Some(location),
            Msg::CancelRemove => self.confirm = None,
            Msg::RemoveRepo(location) => {
                self.confirm = None;
                let name = self.repo_name(&location);
                let removed = Store::new(db, &self.plugins_dir).remove_repo(&location);
                self.finish(removed.map(|()| format!("Removed {name} and its sources.")));
                self.refresh(db);
                return (Task::none(), true);
            }
            Msg::Install(id, location) => {
                self.choosing = None;
                let op = Op::Install(id.clone(), location);
                return (self.start(Busy::Source(id), op, rt), false);
            }
            Msg::ChooseRepo(id) => self.choosing = Some(id),
            Msg::CancelChoose => self.choosing = None,
            Msg::UpdateSource(id) => {
                let op = Op::Update(Some(id.clone()));
                return (self.start(Busy::Source(id), op, rt), false);
            }
            Msg::UpdateAll => return (self.start(Busy::Updating, Op::Update(None), rt), false),
            Msg::Remove(id) => {
                let name = self.source_name(&id);
                let removed = Store::new(db, &self.plugins_dir).remove(&id);
                self.finish(removed.map(|()| format!("Removed {name}.")));
                self.refresh(db);
                return (Task::none(), true);
            }
            Msg::Done(result) => {
                self.busy = None;
                let reload = match result {
                    Ok(Done::Added(info)) => {
                        self.location.clear();
                        self.key.clear();
                        self.git = false;
                        self.notice =
                            Some(format!("Added {}. Install its sources below.", info.name));
                        self.error = None;
                        false
                    }
                    Ok(Done::Installed(id)) => {
                        self.finish(Ok(format!("Installed {}.", self.source_name(&id))));
                        true
                    }
                    Ok(Done::Updated(report)) => {
                        let reload = !report.changed.is_empty();
                        self.updated(report);
                        reload
                    }
                    Err(e) => {
                        self.notice = None;
                        self.error = Some(e);
                        false
                    }
                };
                self.refresh(db);
                return (Task::none(), reload);
            }
        }
        (Task::none(), false)
    }

    fn start(&mut self, busy: Busy, op: Op, rt: &Handle) -> Task<Msg> {
        self.busy = Some(busy);
        self.notice = None;
        self.error = None;
        Task::perform(self.run(op, rt), Msg::Done)
    }

    /// Runs `op` on a blocking thread with its own connection to the database.
    fn run(&self, op: Op, rt: &Handle) -> impl Future<Output = Result<Done, String>> + use<> {
        let (db_file, dir) = (self.db_file.clone(), self.plugins_dir.clone());
        let handle = rt.clone();
        let job = rt.spawn_blocking(move || {
            let db = Db::open(&db_file)?;
            handle.block_on(async {
                let store = Store::new(&db, &dir);
                op.run(&store).await
            })
        });
        async move {
            match job.await {
                Ok(Ok(done)) => Ok(done),
                Ok(Err(e)) => Err(display_text(&format!("{e:#}"))),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    fn finish(&mut self, result: anyhow::Result<String>) {
        match result {
            Ok(notice) => {
                self.notice = Some(notice);
                self.error = None;
            }
            Err(e) => {
                self.notice = None;
                self.error = Some(format!("{e:#}"));
            }
        }
    }

    fn updated(&mut self, report: UpdateReport) {
        let names: Vec<String> = report
            .changed
            .iter()
            .map(|id| self.source_name(id))
            .collect();
        self.notice = Some(match names.len() {
            0 if report.failed.is_empty() => "Everything is up to date.".to_string(),
            0 => String::new(),
            _ => format!("Updated {}.", names.join(", ")),
        })
        .filter(|n| !n.is_empty());
        self.error = (!report.failed.is_empty()).then(|| {
            report
                .failed
                .iter()
                .map(|(location, e)| format!("{location}: {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        });
    }

    fn source_name(&self, id: &str) -> String {
        self.rows
            .iter()
            .find(|r| r.id == id)
            .map_or_else(|| id.to_string(), |r| r.name.clone())
    }

    fn repo_name(&self, location: &str) -> String {
        self.repos
            .iter()
            .find(|r| r.location == location)
            .map_or_else(|| location.to_string(), |r| r.name.clone())
    }

    /// The sources the tab and the search leave, one each however many repos offer it. The
    /// search matches the name, id, repo or language, ignoring case.
    fn shown(&self) -> Vec<Listed<'_>> {
        let query = self.search.trim().to_lowercase();
        let matches = |r: &SourceRow| {
            query.is_empty()
                || [&r.name, &r.id, &r.repo, &r.lang]
                    .iter()
                    .any(|f| f.to_lowercase().contains(&query))
        };
        // `rows` is sorted by id, so a source's repos sit together.
        let mut out: Vec<Listed<'_>> = Vec::new();
        for r in &self.rows {
            match out.last_mut() {
                Some(last) if last.row.id == r.id => last.offers.push(r),
                _ => out.push(Listed {
                    row: r,
                    offers: vec![r],
                }),
            }
        }
        for listed in &mut out {
            // The one installed speaks for the source; otherwise the first.
            if let Some(installed) = listed.offers.iter().find(|r| r.installed.is_some()) {
                listed.row = installed;
            }
        }
        out.retain(|l| {
            let tab = match self.filter {
                Filter::All => true,
                Filter::Installed => l.row.installed.is_some(),
                Filter::Updates => l.row.status == Status::UpdateAvailable,
            };
            tab && l.offers.iter().any(|r| matches(r))
        });
        out
    }

    fn idle(&self) -> bool {
        self.busy.is_none()
    }

    pub fn view(&self) -> Element<'_, Msg> {
        let updates = self
            .rows
            .iter()
            .filter(|r| r.status == Status::UpdateAvailable)
            .count();
        let check = button(
            row![
                icon(icon::REFRESH, 15.0),
                text(if self.busy == Some(Busy::Updating) {
                    "Checking…"
                } else {
                    "Check for updates"
                })
                .font(theme::BOLD)
                .size(14)
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .on_press_maybe((self.idle() && !self.repos.is_empty()).then_some(Msg::UpdateAll))
        .padding([10, 20])
        .style(theme::secondary);
        let header = row![
            column![
                text("Sources").font(theme::BLACK).size(38),
                text(
                    "Sources come from repos other people maintain. hon ships none: add a \
                     repo, then install the sources you want from it."
                )
                .size(14)
                .color(colors().muted),
            ]
            .spacing(6)
            .width(Length::Fill),
            check,
        ]
        .spacing(24)
        .align_y(Alignment::End);

        let mut page = column![header].spacing(18).max_width(920);
        if let Some(status) = self.status() {
            page = page.push(status);
        }
        page = page.push(self.repos_section());
        page = page.push(self.sources_section(updates));
        page.into()
    }

    fn status(&self) -> Option<Element<'_, Msg>> {
        let (glyph, color, message) = match (&self.error, &self.notice) {
            (Some(e), _) => (icon::ALERT, colors().danger, e.as_str()),
            (None, Some(n)) => (icon::CIRCLE_CHECK, colors().accent, n.as_str()),
            (None, None) => return None,
        };
        Some(
            container(
                row![
                    icon(glyph, 16.0).color(color),
                    text(message).size(13).width(Length::Fill)
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([12, 16])
            .width(Length::Fill)
            .style(theme::fill(theme::alpha(color, 0.1), 10.0))
            .into(),
        )
    }

    pub fn repo_count(&self) -> usize {
        self.repos.len()
    }

    /// Adding a repo, with what came of it and the repos added: for the welcome.
    pub fn add_form(&self) -> Element<'_, Msg> {
        let mut col = column![self.repo_form()].spacing(14);
        if let Some(status) = self.status() {
            col = col.push(status);
        }
        let mut list = Column::new().spacing(2);
        for repo in &self.repos {
            list = list.push(self.repo_row(repo));
        }
        col.push(list).into()
    }

    fn repos_section(&self) -> Element<'_, Msg> {
        let form = self.repo_form();
        let mut list = Column::new().spacing(2);
        for repo in &self.repos {
            list = list.push(self.repo_row(repo));
        }
        let mut body = column![form].spacing(16);
        if self.repos.is_empty() {
            body = body.push(text("No repos yet.").size(13).color(colors().muted));
        } else {
            body = body.push(list);
        }
        section("Repos", body.into())
    }

    fn repo_form(&self) -> Element<'_, Msg> {
        let input = text_input(
            "Repo address: an https URL, a folder, or a git URL",
            &self.location,
        )
        .id(REPO_INPUT)
        .on_input(Msg::Location)
        .on_submit(Msg::AddRepo)
        .icon(text_input::Icon {
            font: theme::ICONS,
            code_point: if self.git { icon::GIT } else { icon::GLOBE },
            size: Some(15.0.into()),
            spacing: 10.0,
            side: text_input::Side::Left,
        })
        .padding([10, 16])
        .size(14)
        .style(theme::search);
        let adding = self.busy == Some(Busy::Adding);
        let add = button(
            row![
                icon(icon::PLUS, 15.0),
                text(if adding { "Adding…" } else { "Add repo" })
                    .font(theme::BOLD)
                    .size(14)
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .on_press_maybe((self.idle() && !self.location.trim().is_empty()).then_some(Msg::AddRepo))
        .padding([10, 20])
        .style(theme::primary);
        let key = text_input("Signing key, only for a repo without key.pub", &self.key)
            .on_input(Msg::Key)
            .on_submit(Msg::AddRepo)
            .icon(text_input::Icon {
                font: theme::ICONS,
                code_point: icon::KEY,
                size: Some(14.0.into()),
                spacing: 10.0,
                side: text_input::Side::Left,
            })
            .padding([8, 16])
            .size(13)
            .style(theme::search);
        let fetch = segmented(vec![
            seg("Download", !self.git, Msg::Git(false)),
            seg("git clone", self.git, Msg::Git(true)),
        ]);
        let form = column![
            row![input, add].spacing(10).align_y(Alignment::Center),
            row![key, fetch,].spacing(10).align_y(Alignment::Center),
            text(
                "hon pins the repo's signing key when you add it, and only installs files \
                 that key signed. Use git clone for a private repo your git can reach."
            )
            .size(12)
            .color(colors().faint),
        ]
        .spacing(10);
        form.into()
    }

    fn repo_row<'a>(&'a self, repo: &'a RepoInfo) -> Element<'a, Msg> {
        let glyph = if repo.location.starts_with("git:") {
            icon::GIT
        } else if repo.location.starts_with("https://") {
            icon::GLOBE
        } else {
            icon::FOLDER
        };
        let offered = self.rows.iter().filter(|r| r.repo == repo.name).count();
        let installed = self
            .rows
            .iter()
            .filter(|r| r.repo == repo.name && r.installed.is_some())
            .count();
        let count = match (offered, installed) {
            (1, 0) => "1 source".to_string(),
            (n, 0) => format!("{n} sources"),
            (n, i) => format!("{i} of {n} installed"),
        };
        let actions: Element<'a, Msg> = if self.confirm.as_deref() == Some(&repo.location) {
            let warning = match installed {
                0 => "Remove this repo?".to_string(),
                1 => "Remove it and its installed source?".to_string(),
                n => format!("Remove it and its {n} installed sources?"),
            };
            row![
                text(warning).size(13).color(colors().muted),
                button(text("Cancel").font(theme::SEMI).size(13))
                    .on_press(Msg::CancelRemove)
                    .padding([6, 12])
                    .style(theme::ghost),
                button(text("Remove").font(theme::BOLD).size(13))
                    .on_press(Msg::RemoveRepo(repo.location.clone()))
                    .padding([6, 14])
                    .style(danger),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        } else {
            row![
                text(count).size(12).color(colors().faint),
                button(icon(icon::TRASH, 15.0))
                    .on_press_maybe(
                        self.idle()
                            .then(|| Msg::AskRemoveRepo(repo.location.clone()))
                    )
                    .padding(8)
                    .style(theme::round_icon(false)),
            ]
            .spacing(14)
            .align_y(Alignment::Center)
            .into()
        };
        container(
            row![
                tile(glyph, colors().muted),
                column![
                    text(&repo.name).font(theme::SEMI).size(15),
                    container(
                        text(&repo.location)
                            .size(12)
                            .color(colors().faint)
                            .wrapping(text::Wrapping::None)
                    )
                    .width(Length::Fill)
                    .clip(true),
                ]
                .spacing(3)
                .width(Length::Fill),
                actions,
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding([10, 0])
        .clip(true)
        .into()
    }

    fn sources_section(&self, updates: usize) -> Element<'_, Msg> {
        let installed = self.rows.iter().filter(|r| r.installed.is_some()).count();
        let tabs = row![
            tab("All".to_string(), self.filter == Filter::All, Filter::All),
            tab(
                format!("Installed {installed}"),
                self.filter == Filter::Installed,
                Filter::Installed
            ),
            tab(
                format!("Updates {updates}"),
                self.filter == Filter::Updates,
                Filter::Updates
            ),
            space().width(Length::Fill),
            text("NSFW").size(12).color(colors().muted),
            segmented(vec![
                seg("Hide", !self.nsfw, Msg::Nsfw(false)),
                seg("Show", self.nsfw, Msg::Nsfw(true)),
            ]),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let search = text_input("Search sources", &self.search)
            .on_input(Msg::Search)
            .icon(text_input::Icon {
                font: theme::ICONS,
                code_point: icon::SEARCH,
                size: Some(15.0.into()),
                spacing: 10.0,
                side: text_input::Side::Left,
            })
            .size(14)
            .style(theme::search);
        let search = theme::clearable(search, !self.search.is_empty(), Msg::Search(String::new()));

        let shown = self.shown();
        let mut list = Column::new().spacing(2);
        for l in &shown {
            list = list.push(self.source_row(l));
        }
        let query = self.search.trim();
        let body: Element<'_, Msg> = if shown.is_empty() {
            let note = match (self.repos.is_empty(), self.filter) {
                (true, _) => "Add a repo above to see the sources it offers.".to_string(),
                _ if !query.is_empty() => format!("No sources match \u{201c}{query}\u{201d}."),
                (false, Filter::All) => "Your repos offer no sources.".to_string(),
                (false, Filter::Installed) => "Nothing installed yet.".to_string(),
                (false, Filter::Updates) => "Everything is up to date.".to_string(),
            };
            text(note).size(13).color(colors().muted).into()
        } else {
            list.into()
        };
        let mut col = Column::new().spacing(14);
        if !self.rows.is_empty() {
            col = col.push(search);
        }
        section("Sources", col.push(tabs).push(body).into())
    }

    fn source_row<'a>(&'a self, listed: &Listed<'a>) -> Element<'a, Msg> {
        let r = listed.row;
        let working = self.busy.as_ref() == Some(&Busy::Source(r.id.clone()));
        let version = match (r.installed, r.available) {
            (Some(i), Some(a)) if i != a => format!("v{i} → v{a}"),
            (Some(v), _) | (None, Some(v)) => format!("v{v}"),
            (None, None) => String::new(),
        };
        let action = |label: &'a str, msg: Msg, primary: bool| -> Element<'a, Msg> {
            button(text(label).font(theme::BOLD).size(13))
                .on_press_maybe(self.idle().then_some(msg))
                .padding([7, 16])
                .style(if primary {
                    theme::primary
                } else {
                    theme::secondary
                })
                .into()
        };
        let remove = || -> Element<'a, Msg> {
            button(icon(icon::TRASH, 15.0))
                .on_press_maybe(self.idle().then(|| Msg::Remove(r.id.clone())))
                .padding(8)
                .style(theme::round_icon(false))
                .into()
        };
        let note =
            |s: &'a str| -> Element<'a, Msg> { text(s).size(12).color(colors().faint).into() };
        let controls: Vec<Element<'a, Msg>> = if working {
            vec![note(if r.installed.is_some() {
                "Updating…"
            } else {
                "Installing…"
            })]
        } else {
            match r.status {
                Status::Available if listed.asks() => {
                    vec![action("Install", Msg::ChooseRepo(r.id.clone()), true)]
                }
                Status::Available => vec![action(
                    "Install",
                    Msg::Install(r.id.clone(), r.repo_location.clone()),
                    true,
                )],
                Status::UpdateAvailable => vec![
                    action("Update", Msg::UpdateSource(r.id.clone()), true),
                    remove(),
                ],
                Status::Installed => vec![note("Installed"), remove()],
                Status::RemovedFromRepo => vec![note("Gone from its repo"), remove()],
                Status::NeedsNewerHon => vec![note("Needs a newer hon")],
                Status::LanguageNotSupported => vec![note("Language not supported yet")],
            }
        };
        let (glyph, tint) = match r.status {
            Status::Installed => (icon::PUZZLE, colors().accent),
            Status::UpdateAvailable => (icon::DOWNLOADED, colors().accent),
            Status::RemovedFromRepo => (icon::ALERT, colors().danger),
            _ => (icon::PUZZLE, colors().faint),
        };
        let mut facts = Row::new().spacing(8).align_y(Alignment::Center);
        let repo = if listed.asks() {
            format!("In {} repos", listed.offers.len())
        } else {
            r.repo.clone()
        };
        facts = facts.push(text(repo).size(12).color(colors().faint));
        facts = facts.push(text("·").size(12).color(colors().faint));
        facts = facts.push(
            text(r.lang.to_uppercase())
                .font(theme::BOLD)
                .size(11)
                .color(colors().muted),
        );
        if !version.is_empty() {
            facts = facts.push(text("·").size(12).color(colors().faint));
            facts = facts.push(text(version).size(12).color(colors().faint));
        }
        let line = row![
            tile(glyph, tint),
            column![text(&r.name).font(theme::SEMI).size(15), facts]
                .spacing(3)
                .width(Length::Fill),
            Row::with_children(controls)
                .spacing(10)
                .align_y(Alignment::Center),
        ]
        .spacing(14)
        .align_y(Alignment::Center);
        let mut body = column![line].spacing(12);
        if self.choosing.as_deref() == Some(&r.id) && !working {
            body = body.push(self.repo_choice(listed));
        }
        container(body).padding([8, 0]).into()
    }

    /// The repos offering a source, to install it from one of them.
    fn repo_choice<'a>(&'a self, listed: &Listed<'a>) -> Element<'a, Msg> {
        let mut options = Row::new().spacing(8).align_y(Alignment::Center);
        for offer in &listed.offers {
            let version = offer
                .available
                .map(|v| format!(" · v{v}"))
                .unwrap_or_default();
            let usable = offer.status == Status::Available;
            let label = if usable {
                format!("{}{version}", offer.repo)
            } else {
                format!("{}{version} · {}", offer.repo, offer.status)
            };
            options = options.push(
                button(text(label).font(theme::SEMI).size(13))
                    .on_press_maybe(
                        usable.then(|| Msg::Install(offer.id.clone(), offer.repo_location.clone())),
                    )
                    .padding([7, 14])
                    .style(theme::secondary),
            );
        }
        options = options.push(
            button(text("Cancel").font(theme::SEMI).size(13))
                .on_press(Msg::CancelChoose)
                .padding([7, 12])
                .style(theme::ghost),
        );
        container(
            column![
                text("Install from which repo?")
                    .size(13)
                    .color(colors().muted),
                options.wrap(),
            ]
            .spacing(10),
        )
        .padding(Padding {
            left: 54.0,
            ..Padding::ZERO
        })
        .into()
    }
}

fn section<'a>(title: &'a str, body: Element<'a, Msg>) -> Element<'a, Msg> {
    container(column![text(title).font(theme::HEAVY).size(20), body].spacing(14))
        .padding([22, 26])
        .width(Length::Fill)
        .style(theme::fill(theme::colors().surface, 14.0))
        .into()
}

/// An icon in a rounded square, the way a row starts.
fn tile<'a>(glyph: char, tint: iced::Color) -> Element<'a, Msg> {
    container(icon(glyph, 18.0).color(tint))
        .center_x(40)
        .center_y(40)
        .style(theme::fill(theme::alpha(colors().text, 0.06), 10.0))
        .into()
}

fn tab<'a>(label: String, on: bool, filter: Filter) -> Element<'a, Msg> {
    button(text(label).font(theme::SEMI).size(13))
        .on_press(Msg::Filter(filter))
        .padding([6, 14])
        .style(theme::tab(on))
        .into()
}

fn segmented<'a>(segments: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
    container(Row::with_children(segments).spacing(2))
        .padding(3)
        .style(theme::segments)
        .into()
}

fn seg<'a>(label: &'a str, on: bool, msg: Msg) -> Element<'a, Msg> {
    button(text(label).font(theme::SEMI).size(12))
        .on_press(msg)
        .padding([6, 12])
        .style(theme::segment(on))
        .into()
}

/// A destructive confirmation: a red pill.
fn danger(_: &Theme, status: button::Status) -> button::Style {
    let a = match status {
        button::Status::Hovered => 0.9,
        button::Status::Pressed => 0.75,
        _ => 1.0,
    };
    button::Style {
        background: Some(Background::Color(theme::alpha(colors().danger, a))),
        text_color: theme::colors().bg,
        border: Border::default().rounded(100.0),
        ..button::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Page {
        Page::new(PathBuf::new(), PathBuf::new())
    }

    #[test]
    fn an_update_says_what_changed_and_what_failed() {
        let mut p = page();
        p.updated(UpdateReport::default());
        assert_eq!(p.notice.as_deref(), Some("Everything is up to date."));
        assert_eq!(p.error, None);

        p.updated(UpdateReport {
            changed: vec!["alpha".into()],
            failed: vec![("https://r".into(), "timed out".into())],
        });
        assert_eq!(p.notice.as_deref(), Some("Updated alpha."));
        assert_eq!(p.error.as_deref(), Some("https://r: timed out"));

        p.updated(UpdateReport {
            changed: Vec::new(),
            failed: vec![("https://r".into(), "timed out".into())],
        });
        assert_eq!(p.notice, None, "no 'up to date' when a repo failed");
    }

    /// A folder repo offering `alpha` (English) and `gamma` (French), signed with a new key.
    fn signed_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut sources = Vec::new();
        std::fs::create_dir(dir.path().join("sources")).unwrap();
        for (id, lang) in [("alpha", "en"), ("gamma", "fr")] {
            let code = format!(
                r#"return {{ id = "{id}", name = "{id}", lang = "{lang}", api = 1, version = 1,
                    search = function(q) return {{}} end,
                    chapters = function(m) return {{}} end,
                    pages = function(c) return {{}} end }}"#
            );
            let file = format!("sources/{id}.lua");
            std::fs::write(dir.path().join(&file), &code).unwrap();
            sources.push(serde_json::json!({
                "id": id, "name": id, "version": 1, "lang": lang, "nsfw": false, "api": 1,
                "file": file, "sha256": hon_core::plugins::runtime::sha256_hex(code.as_bytes()),
                "libs": [],
            }));
        }
        let index =
            serde_json::json!({ "name": "Test repo", "api": 1, "sources": sources, "libs": [] });
        let bytes = serde_json::to_vec(&index).unwrap();
        let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let sig = minisign::sign(
            Some(&kp.pk),
            &kp.sk,
            std::io::Cursor::new(&bytes),
            None,
            None,
        )
        .unwrap()
        .to_string();
        std::fs::write(dir.path().join("index.json"), &bytes).unwrap();
        std::fs::write(dir.path().join("index.json.minisig"), sig).unwrap();
        std::fs::write(
            dir.path().join("key.pub"),
            kp.pk.to_box().unwrap().to_string(),
        )
        .unwrap();
        dir
    }

    #[test]
    fn a_repo_is_added_and_its_sources_installed_and_removed() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let home = tempfile::tempdir().unwrap();
        let repo = signed_repo();
        let db_file = home.path().join("hon.db");
        let db = Db::open(&db_file).unwrap();
        let mut p = Page::new(db_file, home.path().join("plugins"));
        // Each background change, run to its end and handed back as `update` would get it.
        let step = |p: &mut Page, msg: Msg| -> bool {
            let busy = match &msg {
                Msg::AddRepo => Busy::Adding,
                Msg::Install(id, _) | Msg::UpdateSource(id) => Busy::Source(id.clone()),
                _ => Busy::Updating,
            };
            let op = match msg {
                Msg::AddRepo => Op::Add {
                    location: p.location.clone(),
                    git: false,
                    key: None,
                },
                Msg::Install(id, location) => Op::Install(id, location),
                _ => Op::Update(None),
            };
            p.busy = Some(busy);
            let done = rt.block_on(p.run(op, rt.handle()));
            p.update(Msg::Done(done), &db, rt.handle()).1
        };
        let send = |p: &mut Page, msg: Msg| p.update(msg, &db, rt.handle()).1;

        send(&mut p, Msg::Location(repo.path().display().to_string()));
        assert!(!step(&mut p, Msg::AddRepo));
        assert_eq!(p.error, None);
        assert_eq!(
            p.notice.as_deref(),
            Some("Added Test repo. Install its sources below.")
        );
        assert_eq!(p.location, "", "the form clears");
        assert_eq!(p.repos.len(), 1);
        let status = |p: &Page, id: &str| p.rows.iter().find(|r| r.id == id).unwrap().status;
        assert_eq!(status(&p, "alpha"), Status::Available);
        assert_eq!(status(&p, "gamma"), Status::LanguageNotSupported);

        let location = p.repos[0].location.clone();
        assert!(
            step(&mut p, Msg::Install("alpha".into(), location)),
            "sources load again"
        );
        assert_eq!(p.error, None);
        assert_eq!(status(&p, "alpha"), Status::Installed);
        let installed = {
            let _inside = rt.enter();
            Store::new(&db, p.plugins_dir()).load_installed().unwrap()
        };
        assert_eq!(installed.len(), 1);

        assert!(!step(&mut p, Msg::UpdateAll));
        assert_eq!(p.notice.as_deref(), Some("Everything is up to date."));

        let reload = send(&mut p, Msg::Remove("alpha".into()));
        assert!(reload);
        assert_eq!(status(&p, "alpha"), Status::Available);

        let location = p.repos[0].location.clone();
        send(&mut p, Msg::AskRemoveRepo(location.clone()));
        assert_eq!(p.confirm.as_ref(), Some(&location));
        send(&mut p, Msg::RemoveRepo(location));
        assert!(p.repos.is_empty() && p.rows.is_empty());
        assert_eq!(
            p.notice.as_deref(),
            Some("Removed Test repo and its sources.")
        );

        send(&mut p, Msg::Location("/no/such/repo".into()));
        step(&mut p, Msg::AddRepo);
        assert!(p.error.is_some(), "a bad address says why");
        assert_eq!(p.location, "/no/such/repo", "and keeps what was typed");
    }

    #[test]
    fn the_search_narrows_the_list_by_name_id_repo_or_language() {
        let row = |id: &str, name: &str, lang: &str, repo: &str, installed| SourceRow {
            id: id.into(),
            name: name.into(),
            lang: lang.into(),
            repo: repo.into(),
            repo_location: format!("/repos/{repo}"),
            installed,
            available: Some(1),
            status: if installed.is_some() {
                Status::Installed
            } else {
                Status::Available
            },
        };
        let mut p = page();
        p.rows = vec![
            row("mangadex", "MangaDex", "en", "rustyoushi", Some(1)),
            row("weebcentral", "WeebCentral", "en", "rustyoushi", None),
            row("lelscan", "Lel Scan", "fr", "other", None),
        ];
        let ids = |p: &Page| {
            p.shown()
                .iter()
                .map(|l| l.row.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&p).len(), 3, "an empty search shows everything");

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let db = Db::open_in_memory().unwrap();
        let search = |p: &mut Page, q: &str| {
            let _ = p.update(Msg::Search(q.into()), &db, rt.handle());
        };
        search(&mut p, "  DEX ");
        assert_eq!(ids(&p), ["mangadex"], "name, any case, trimmed");
        search(&mut p, "weebc");
        assert_eq!(ids(&p), ["weebcentral"]);
        search(&mut p, "fr");
        assert_eq!(ids(&p), ["lelscan"], "language");
        search(&mut p, "other");
        assert_eq!(ids(&p), ["lelscan"], "repo");
        search(&mut p, "lel scan");
        assert_eq!(ids(&p), ["lelscan"]);

        search(&mut p, "rusty");
        p.filter = Filter::Installed;
        assert_eq!(ids(&p), ["mangadex"], "with the tab, not instead of it");

        p.busy = Some(Busy::Adding);
        search(&mut p, "zzz");
        assert_eq!(p.search, "zzz", "typing works during a change");
        assert!(p.shown().is_empty());
    }

    #[test]
    fn a_source_in_two_repos_is_listed_once_and_asks_which() {
        let row = |repo: &str, installed: Option<u32>| SourceRow {
            id: "mangadex".into(),
            name: "MangaDex".into(),
            lang: "en".into(),
            repo: repo.into(),
            repo_location: format!("/repos/{repo}"),
            installed,
            available: Some(2),
            status: if installed.is_some() {
                Status::Installed
            } else {
                Status::Available
            },
        };
        let mut p = page();
        p.rows = vec![row("first", None), row("second", None)];
        let shown = p.shown();
        assert_eq!(shown.len(), 1, "one row for the source");
        assert_eq!(shown[0].offers.len(), 2);
        assert!(shown[0].asks(), "installing asks which repo");

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let db = Db::open_in_memory().unwrap();
        let _ = p.update(Msg::ChooseRepo("mangadex".into()), &db, rt.handle());
        assert_eq!(p.choosing.as_deref(), Some("mangadex"));
        let _ = p.update(Msg::CancelChoose, &db, rt.handle());
        assert_eq!(p.choosing, None);

        // Installed from the second: that row speaks for it, and nothing asks.
        p.rows = vec![row("first", None), row("second", Some(2))];
        let shown = p.shown();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].row.repo, "second");
        assert!(!shown[0].asks());
    }

    #[test]
    fn nothing_starts_while_a_change_runs() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let db = Db::open_in_memory().unwrap();
        let mut p = page();
        p.busy = Some(Busy::Adding);
        let (_, reload) = p.update(Msg::Remove("alpha".into()), &db, rt.handle());
        assert!(!reload);
        assert_eq!(p.error, None, "the remove didn't run");
        let _ = p.update(Msg::Location("https://x".into()), &db, rt.handle());
        assert_eq!(p.location, "https://x", "typing still works");
    }
}

/// The list with a source two repos offer, its repos asked for:
/// `HON_SNAPSHOTS=<dir> cargo test -p hon-gui sources::picker_snapshot -- --ignored`
#[cfg(test)]
#[test]
#[ignore = "needs HON_SNAPSHOTS"]
fn picker_snapshot() {
    let Some(out) = std::env::var_os("HON_SNAPSHOTS").map(PathBuf::from) else {
        panic!("set HON_SNAPSHOTS");
    };
    let row = |id: &str, name: &str, repo: &str, installed: Option<u32>| SourceRow {
        id: id.into(),
        name: name.into(),
        lang: "en".into(),
        repo: repo.into(),
        repo_location: format!("/repos/{repo}"),
        installed,
        available: Some(3),
        status: if installed.is_some() {
            Status::Installed
        } else {
            Status::Available
        },
    };
    let mut p = Page::new(PathBuf::new(), PathBuf::new());
    p.repos = vec![
        RepoInfo {
            name: "hon-sources".into(),
            location: "/repos/hon-sources".into(),
            pubkey: String::new(),
        },
        RepoInfo {
            name: "RustYoushi".into(),
            location: "/repos/RustYoushi".into(),
            pubkey: String::new(),
        },
    ];
    p.rows = vec![
        row("mangadex", "MangaDex", "hon-sources", None),
        row("mangadex", "MangaDex", "RustYoushi", None),
        row("weebcentral", "WeebCentral", "RustYoushi", Some(3)),
        row("weebcentral", "WeebCentral", "hon-sources", None),
    ];
    p.choosing = Some("mangadex".into());
    let settings = iced::Settings {
        fonts: crate::theme::FONTS.iter().map(|f| (*f).into()).collect(),
        default_font: crate::theme::BODY,
        ..iced::Settings::default()
    };
    let view = container(p.view()).padding(24);
    let mut ui = iced_test::Simulator::with_size(settings, iced::Size::new(960.0, 1000.0), view);
    let snapshot = ui.snapshot(&crate::theme::theme()).unwrap();
    snapshot
        .matches_image(out.join("sources-picker.png"))
        .unwrap();
}
