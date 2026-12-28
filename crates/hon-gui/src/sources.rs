//! The Sources screen: the repos sources come from and the sources they offer, installed,
//! updated and removed here instead of with `hon repo` and `hon source` in a terminal.
//!
//! Fetching a repo or a plugin runs on a blocking thread with its own database connection,
//! since a [`Store`] borrows a [`Db`] that can't cross threads. Removing is quick and runs
//! in place.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, Div, IntoElement, ParentElement, SharedString, Styled, div, px};
use hon_core::db::Db;
use hon_core::model::Kind;
use hon_core::plugins::runtime::display_text;
use hon_core::plugins::settings::{Kind as SettingKind, Setting, SettingValue};
use hon_core::plugins::store::{RepoInfo, SourceRow, Status, Store, UpdateReport};
use hon_core::sources::Source;
use tokio::runtime::Handle;

use crate::task::Task;
use crate::theme::{self, Color, alpha, colors, icon};
use crate::ui::{self, Handler, Look, input::TextInput};
use crate::views::common::{column, fill, row, seg_text, segmented, setting, short, switch};
use crate::{Message, send, send_with};

const REPO_INPUT: &str = "repo-location";
const KEY_INPUT: &str = "repo-key";
const SEARCH_INPUT: &str = "source-search";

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
    /// Shows a source's settings under it, or folds them again.
    Settings(String),
    /// Changes a setting of a source, by their ids; `None` puts back its default.
    Set(String, String, Option<String>),
    /// Puts every setting of a source back to its default.
    Defaults(String),
    Done(Result<Done, String>),
}

/// What a message changed about the sources loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    Nothing,
    /// Which are installed, or their versions.
    Installed,
    /// A setting of the source with this id.
    Setting(String),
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
    /// The settings of the sources loaded that have any, by source id.
    settings: HashMap<String, Vec<Setting>>,
    /// The source whose settings show.
    open: Option<String>,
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
            settings: HashMap::new(),
            open: None,
            notice: None,
            error: None,
        }
    }

    /// Takes in what `sources` can be set to and are, as they're loaded now.
    pub fn take_settings(&mut self, sources: &[Arc<dyn Source>]) {
        self.settings = sources
            .iter()
            .filter(|s| !s.settings().is_empty())
            .map(|s| (s.id().slug().to_string(), s.settings().to_vec()))
            .collect();
    }

    /// Saves settings of source `id`, for it to be loaded again with.
    fn set(
        &mut self,
        db: &Db,
        rt: &Handle,
        id: String,
        changes: Vec<(String, Option<String>)>,
    ) -> Changed {
        // Loading a plugin, to check the value with, needs the runtime.
        let _inside = rt.enter();
        let store = Store::new(db, &self.plugins_dir);
        let saved = changes.iter().try_for_each(|(setting, value)| {
            store
                .set_setting(&id, setting, value.as_deref())
                .map(|_| ())
        });
        self.error = saved.err().map(|e| display_text(&format!("{e:#}")));
        self.notice = None;
        Changed::Setting(id)
    }

    pub fn plugins_dir(&self) -> &std::path::Path {
        &self.plugins_dir
    }

    /// Whether a repo or source is being fetched.
    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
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

    /// Handles `msg`, and says what needs loading again.
    pub fn update(&mut self, msg: Msg, db: &Db, rt: &Handle) -> (Task<Msg>, Changed) {
        if self.busy.is_some()
            && !matches!(
                msg,
                Msg::Done(_) | Msg::Location(_) | Msg::Key(_) | Msg::Search(_) | Msg::Settings(_)
            )
        {
            return (Task::none(), Changed::Nothing);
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
                    return (crate::task::widget::focus(REPO_INPUT), Changed::Nothing);
                }
                let key = Some(self.key.trim().to_string()).filter(|k| !k.is_empty());
                let op = Op::Add {
                    location,
                    git: self.git,
                    key,
                };
                return (self.start(Busy::Adding, op, rt), Changed::Nothing);
            }
            Msg::AskRemoveRepo(location) => self.confirm = Some(location),
            Msg::CancelRemove => self.confirm = None,
            Msg::RemoveRepo(location) => {
                self.confirm = None;
                let name = self.repo_name(&location);
                let removed = Store::new(db, &self.plugins_dir).remove_repo(&location);
                self.finish(removed.map(|()| format!("Removed {name} and its sources.")));
                self.refresh(db);
                return (Task::none(), Changed::Installed);
            }
            Msg::Install(id, location) => {
                self.choosing = None;
                let op = Op::Install(id.clone(), location);
                return (self.start(Busy::Source(id), op, rt), Changed::Nothing);
            }
            Msg::ChooseRepo(id) => self.choosing = Some(id),
            Msg::CancelChoose => self.choosing = None,
            Msg::UpdateSource(id) => {
                let op = Op::Update(Some(id.clone()));
                return (self.start(Busy::Source(id), op, rt), Changed::Nothing);
            }
            Msg::UpdateAll => {
                return (
                    self.start(Busy::Updating, Op::Update(None), rt),
                    Changed::Nothing,
                );
            }
            Msg::Remove(id) => {
                let name = self.source_name(&id);
                let removed = Store::new(db, &self.plugins_dir).remove(&id);
                self.finish(removed.map(|()| format!("Removed {name}.")));
                self.refresh(db);
                return (Task::none(), Changed::Installed);
            }
            Msg::Settings(id) => {
                self.open = (self.open.as_ref() != Some(&id)).then_some(id);
            }
            Msg::Set(id, setting, value) => {
                return (Task::none(), self.set(db, rt, id, vec![(setting, value)]));
            }
            Msg::Defaults(id) => {
                let settings = self.settings.get(&id).into_iter().flatten();
                let changes = settings.map(|s| (s.def.id.clone(), None)).collect();
                return (Task::none(), self.set(db, rt, id, changes));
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
                let changed = if reload {
                    Changed::Installed
                } else {
                    Changed::Nothing
                };
                return (Task::none(), changed);
            }
        }
        (Task::none(), Changed::Nothing)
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

    pub fn repo_count(&self) -> usize {
        self.repos.len()
    }

    /// The sources screen. Its messages go out as `Message::Sources(msg)`.
    pub fn view(&self) -> AnyElement {
        let updates = self
            .rows
            .iter()
            .filter(|r| r.status == Status::UpdateAvailable)
            .count();
        let check = ui::button(
            "sources-check",
            theme::secondary,
            (self.idle() && !self.repos.is_empty()).then(|| go(Msg::UpdateAll)),
        )
        .px(px(20.))
        .py(px(10.))
        .gap(px(8.))
        .child(ui::icon(icon::REFRESH, 15.))
        .child(ui::text(
            if self.busy == Some(Busy::Updating) {
                "Checking…"
            } else {
                "Check for updates"
            },
            14.,
            theme::BOLD,
        ));
        let header = div()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(24.))
            .child(
                column(6.)
                    .flex_1()
                    .min_w_0()
                    .child(ui::text("Sources", 38., theme::BLACK))
                    .child(
                        ui::text(
                            "Sources come from repos other people maintain. hon ships none: \
                             add a repo, then install the sources you want from it.",
                            14.,
                            theme::BODY,
                        )
                        .text_color(colors().muted),
                    ),
            )
            .child(check);
        column(18.)
            .w_full()
            .max_w(px(920.))
            .child(header)
            .children(self.status())
            .child(self.repos_section())
            .child(self.sources_section(updates))
            .into_any_element()
    }

    /// What the last change did, or why it failed.
    fn status(&self) -> Option<Div> {
        let (glyph, color, message) = match (&self.error, &self.notice) {
            (Some(e), _) => (icon::ALERT, colors().danger, e.as_str()),
            (None, Some(n)) => (icon::CIRCLE_CHECK, colors().accent, n.as_str()),
            (None, None) => return None,
        };
        Some(
            theme::fill(alpha(color, 0.1), 10.)
                .on(row(12.))
                .w_full()
                .px(px(16.))
                .py(px(12.))
                .child(ui::icon(glyph, 16.).text_color(color))
                .child(
                    ui::text(message.to_string(), 13., theme::BODY)
                        .flex_1()
                        .min_w_0(),
                ),
        )
    }

    /// Adding a repo, with what came of it and the repos added: for the welcome.
    pub fn add_form(&self) -> AnyElement {
        column(14.)
            .w_full()
            .child(self.repo_form())
            .children(self.status())
            .child(self.repo_list())
            .into_any_element()
    }

    fn repo_list(&self) -> Div {
        column(2.).w_full().children(
            self.repos
                .iter()
                .enumerate()
                .map(|(i, r)| self.repo_row(i, r)),
        )
    }

    fn repos_section(&self) -> Div {
        let body = column(16.).w_full().child(self.repo_form());
        let body = if self.repos.is_empty() {
            body.child(ui::text("No repos yet.", 13., theme::BODY).text_color(colors().muted))
        } else {
            body.child(self.repo_list())
        };
        section("Repos", body)
    }

    fn repo_form(&self) -> Div {
        let location = ui::text_input(
            REPO_INPUT,
            &self.location,
            "Repo address: an https URL, a folder, or a git URL",
        )
        .on_input(send_with(|s| Message::Sources(Msg::Location(s))))
        .on_submit(go(Msg::AddRepo))
        .look(theme::search)
        .font(theme::BODY, 14.)
        .w_full()
        .h(px(38.))
        .pl(px(41.))
        .pr(px(16.));
        let adding = self.busy == Some(Busy::Adding);
        let add = ui::button(
            "repo-add",
            theme::primary,
            (self.idle() && !self.location.trim().is_empty()).then(|| go(Msg::AddRepo)),
        )
        .px(px(20.))
        .py(px(10.))
        .gap(px(8.))
        .child(ui::icon(icon::PLUS, 15.))
        .child(ui::text(
            if adding { "Adding…" } else { "Add repo" },
            14.,
            theme::BOLD,
        ));
        let key = ui::text_input(
            KEY_INPUT,
            &self.key,
            "Signing key, only for a repo without key.pub",
        )
        .on_input(send_with(|s| Message::Sources(Msg::Key(s))))
        .on_submit(go(Msg::AddRepo))
        .look(theme::search)
        .font(theme::BODY, 13.)
        .w_full()
        .h(px(33.))
        .pl(px(40.))
        .pr(px(16.));
        let fetch = segmented(vec![
            seg_text(
                "repo-download",
                "Download",
                !self.git,
                Message::Sources(Msg::Git(false)),
            ),
            seg_text(
                "repo-git",
                "git clone",
                self.git,
                Message::Sources(Msg::Git(true)),
            ),
        ]);
        column(10.)
            .w_full()
            .child(
                row(10.)
                    .w_full()
                    .child(field(
                        location,
                        if self.git { icon::GIT } else { icon::GLOBE },
                        15.,
                        None,
                    ))
                    .child(add),
            )
            .child(
                row(10.)
                    .w_full()
                    .child(field(key, icon::KEY, 14., None))
                    .child(fetch),
            )
            .child(
                ui::text(
                    "hon pins the repo's signing key when you add it, and only installs files \
                     that key signed. Use git clone for a private repo your git can reach.",
                    12.,
                    theme::BODY,
                )
                .text_color(colors().faint),
            )
    }

    fn repo_row(&self, i: usize, repo: &RepoInfo) -> Div {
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
        let faint = colors().faint;
        let actions = if self.confirm.as_deref() == Some(&repo.location) {
            let warning = match installed {
                0 => "Remove this repo?".to_string(),
                1 => "Remove it and its installed source?".to_string(),
                n => format!("Remove it and its {n} installed sources?"),
            };
            row(8.)
                .flex_none()
                .child(ui::text(warning, 13., theme::BODY).text_color(colors().muted))
                .child(
                    ui::button(
                        ("repo-cancel", i),
                        theme::ghost,
                        Some(go(Msg::CancelRemove)),
                    )
                    .px(px(12.))
                    .py(px(6.))
                    .child(ui::text("Cancel", 13., theme::SEMI)),
                )
                .child(
                    ui::button(
                        ("repo-remove", i),
                        danger,
                        Some(go(Msg::RemoveRepo(repo.location.clone()))),
                    )
                    .px(px(14.))
                    .py(px(6.))
                    .child(ui::text("Remove", 13., theme::BOLD)),
                )
        } else {
            row(14.)
                .flex_none()
                .child(ui::text(count, 12., theme::BODY).text_color(faint))
                .child(trash(
                    ("repo-ask-remove", i),
                    self.idle()
                        .then(|| go(Msg::AskRemoveRepo(repo.location.clone()))),
                ))
        };
        row(14.)
            .w_full()
            .py(px(10.))
            .overflow_hidden()
            .child(tile(glyph, colors().muted))
            .child(
                column(3.)
                    .flex_1()
                    .min_w_0()
                    .child(ui::text(repo.name.clone(), 15., theme::SEMI))
                    .child(
                        ui::text(repo.location.clone(), 12., theme::BODY)
                            .text_color(faint)
                            .whitespace_nowrap()
                            .overflow_hidden(),
                    ),
            )
            .child(actions)
    }

    fn sources_section(&self, updates: usize) -> Div {
        let installed = self.rows.iter().filter(|r| r.installed.is_some()).count();
        let tabs = row(8.)
            .w_full()
            .child(tab("All".to_string(), self.filter, Filter::All))
            .child(tab(
                format!("Installed {installed}"),
                self.filter,
                Filter::Installed,
            ))
            .child(tab(
                format!("Updates {updates}"),
                self.filter,
                Filter::Updates,
            ))
            .child(fill())
            .child(ui::text("NSFW", 12., theme::BODY).text_color(colors().muted))
            .child(segmented(vec![
                seg_text(
                    "nsfw-hide",
                    "Hide",
                    !self.nsfw,
                    Message::Sources(Msg::Nsfw(false)),
                ),
                seg_text(
                    "nsfw-show",
                    "Show",
                    self.nsfw,
                    Message::Sources(Msg::Nsfw(true)),
                ),
            ]));

        let search = ui::text_input(SEARCH_INPUT, &self.search, "Search sources")
            .on_input(send_with(|s| Message::Sources(Msg::Search(s))))
            .look(theme::search)
            .font(theme::BODY, 14.)
            .w_full()
            .h(px(36.))
            .pl(px(41.))
            .pr(px(40.));
        let clear = (!self.search.is_empty()).then(|| go(Msg::Search(String::new())));
        let search = field(search, icon::SEARCH, 15., clear);

        let shown = self.shown();
        let query = self.search.trim();
        let body = if shown.is_empty() {
            let note = match (self.repos.is_empty(), self.filter) {
                (true, _) => "Add a repo above to see the sources it offers.".to_string(),
                _ if !query.is_empty() => format!("No sources match \u{201c}{query}\u{201d}."),
                (false, Filter::All) => "Your repos offer no sources.".to_string(),
                (false, Filter::Installed) => "Nothing installed yet.".to_string(),
                (false, Filter::Updates) => "Everything is up to date.".to_string(),
            };
            ui::text(note, 13., theme::BODY).text_color(colors().muted)
        } else {
            column(2.)
                .w_full()
                .children(shown.iter().map(|l| self.source_row(l)))
        };
        let col = column(14.)
            .w_full()
            .when(!self.rows.is_empty(), |c| c.child(search))
            .child(tabs)
            .child(body);
        section("Sources", col)
    }

    fn source_row(&self, listed: &Listed<'_>) -> Div {
        let r = listed.row;
        let working = self.busy.as_ref() == Some(&Busy::Source(r.id.clone()));
        let version = match (r.installed, r.available) {
            (Some(i), Some(a)) if i != a => format!("v{i} → v{a}"),
            (Some(v), _) | (None, Some(v)) => format!("v{v}"),
            (None, None) => String::new(),
        };
        let idle = self.idle();
        let settings = self
            .settings
            .get(&r.id)
            .filter(|_| r.installed.is_some() && !working);
        let action = |name: &str, label: &'static str, msg: Msg, primary: bool| -> AnyElement {
            let look = if primary {
                theme::primary
            } else {
                theme::secondary
            };
            ui::button(format!("{name}:{}", r.id), look, idle.then(|| go(msg)))
                .px(px(16.))
                .py(px(7.))
                .child(ui::text(label, 13., theme::BOLD))
                .into_any_element()
        };
        let remove = || {
            trash(
                format!("remove:{}", r.id),
                idle.then(|| go(Msg::Remove(r.id.clone()))),
            )
            .into_any_element()
        };
        let note = |s: &'static str| -> AnyElement {
            ui::text(s, 12., theme::BODY)
                .text_color(colors().faint)
                .into_any_element()
        };
        let mut controls: Vec<AnyElement> = if working {
            vec![note(if r.installed.is_some() {
                "Updating…"
            } else {
                "Installing…"
            })]
        } else {
            match r.status {
                Status::Available if listed.asks() => vec![action(
                    "install",
                    "Install",
                    Msg::ChooseRepo(r.id.clone()),
                    true,
                )],
                Status::Available => vec![action(
                    "install",
                    "Install",
                    Msg::Install(r.id.clone(), r.repo_location.clone()),
                    true,
                )],
                Status::UpdateAvailable => vec![
                    action("update", "Update", Msg::UpdateSource(r.id.clone()), true),
                    remove(),
                ],
                Status::Installed => vec![note("Installed"), remove()],
                Status::RemovedFromRepo => vec![note("Gone from its repo"), remove()],
                Status::NeedsNewerHon => vec![note("Needs a newer hon")],
                Status::LanguageNotSupported => vec![note("Language not supported yet")],
            }
        };
        if settings.is_some() {
            let before_remove = controls.len().saturating_sub(1);
            controls.insert(before_remove, self.settings_button(&r.id));
        }
        let (glyph, tint) = match r.status {
            Status::Installed => (icon::PUZZLE, colors().accent),
            Status::UpdateAvailable => (icon::DOWNLOADED, colors().accent),
            Status::RemovedFromRepo => (icon::ALERT, colors().danger),
            _ => (icon::PUZZLE, colors().faint),
        };
        let repo = if listed.asks() {
            format!("In {} repos", listed.offers.len())
        } else {
            r.repo.clone()
        };
        let faint = colors().faint;
        let small = |s: String| ui::text(s, 12., theme::BODY).text_color(faint);
        let facts = row(8.)
            .child(small(repo))
            .child(small("·".into()))
            .child(ui::text(r.lang.to_uppercase(), 11., theme::BOLD).text_color(colors().muted))
            .when(r.kind == Kind::Novel, |f| {
                f.child(small("·".into()))
                    .child(small("Light novels".into()))
            })
            .when(!version.is_empty(), |f| {
                f.child(small("·".into())).child(small(version))
            });
        let line = row(14.)
            .w_full()
            .child(tile(glyph, tint))
            .child(
                column(3.)
                    .flex_1()
                    .min_w_0()
                    .child(ui::text(r.name.clone(), 15., theme::SEMI))
                    .child(facts),
            )
            .child(row(10.).flex_none().children(controls));
        let open = settings.filter(|_| self.open.as_deref() == Some(&r.id));
        column(12.)
            .w_full()
            .py(px(8.))
            .child(line)
            .when(self.choosing.as_deref() == Some(&r.id) && !working, |b| {
                b.child(self.repo_choice(listed))
            })
            .children(open.map(|s| self.settings_rows(&r.id, s)))
    }

    fn settings_button(&self, id: &str) -> AnyElement {
        let open = self.open.as_deref() == Some(id);
        ui::tip(
            ui::button(
                format!("settings:{id}"),
                theme::round_icon(open),
                Some(go(Msg::Settings(id.to_string()))),
            )
            .p(px(8.))
            .child(ui::icon(icon::SLIDERS, 15.)),
            "Settings",
        )
        .into_any_element()
    }

    /// What a source can be set to, each changed as it's picked.
    fn settings_rows(&self, source: &str, settings: &[Setting]) -> Div {
        let mut rows: Vec<AnyElement> = settings
            .iter()
            .map(|s| {
                setting(&s.def.name, s.def.help.clone(), control(source, s)).into_any_element()
            })
            .collect();
        if settings.iter().any(|s| s.value != s.def.default()) {
            let defaults = ui::button(
                format!("defaults:{source}"),
                theme::ghost,
                Some(go(Msg::Defaults(source.to_string()))),
            )
            .px(px(12.))
            .py(px(6.))
            .child(ui::text("Use the defaults", 13., theme::SEMI));
            rows.push(
                row(0.)
                    .py(px(8.))
                    .child(fill())
                    .child(defaults)
                    .into_any_element(),
            );
        }
        let mut col = column(0.).w_full().pl(px(54.)).pb(px(8.));
        for row in rows {
            let line = div().w_full().h(px(1.)).bg(alpha(colors().text, 0.07));
            col = col.child(line).child(row);
        }
        col
    }

    /// The repos offering a source, to install it from one of them.
    fn repo_choice(&self, listed: &Listed<'_>) -> Div {
        let mut options = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.));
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
            options = options.child(
                ui::button(
                    format!("from:{}:{}", offer.id, offer.repo_location),
                    theme::secondary,
                    usable.then(|| go(Msg::Install(offer.id.clone(), offer.repo_location.clone()))),
                )
                .px(px(14.))
                .py(px(7.))
                .child(ui::text(label, 13., theme::SEMI)),
            );
        }
        options = options.child(
            ui::button("choose-cancel", theme::ghost, Some(go(Msg::CancelChoose)))
                .px(px(12.))
                .py(px(7.))
                .child(ui::text("Cancel", 13., theme::SEMI)),
        );
        column(10.)
            .pl(px(54.))
            .child(
                ui::text("Install from which repo?", 13., theme::BODY).text_color(colors().muted),
            )
            .child(options)
    }
}

/// The switch or pick list that changes setting `s` of `source`.
fn control(source: &str, s: &Setting) -> AnyElement {
    let id = format!("set:{source}:{}", s.def.id);
    let (source, setting) = (source.to_string(), s.def.id.clone());
    let set = move |value: String| {
        Message::Sources(Msg::Set(source.clone(), setting.clone(), Some(value)))
    };
    match (&s.def.kind, &s.value) {
        (SettingKind::Choice { options, .. }, value) => {
            let ids: Vec<String> = options.iter().map(|o| o.id.clone()).collect();
            let now = value.to_string();
            ui::dropdown(
                SharedString::from(id),
                options.iter().map(|o| short(&o.name, 32)).collect(),
                ids.iter().position(|o| *o == now),
                "",
                send_with(move |i: usize| set(ids[i].clone())),
            )
            .into_any_element()
        }
        (SettingKind::Switch { .. }, value) => switch(
            SharedString::from(id),
            *value == SettingValue::Switch(true),
            send_with(move |on: bool| set(SettingValue::Switch(on).to_string())),
        ),
    }
}

/// A handler that sends `msg` to the sources page.
fn go(msg: Msg) -> Handler {
    send(Message::Sources(msg))
}

/// A text input with `glyph` at its start and, given `clear`, an x at its end that clears it.
fn field(input: TextInput, glyph: char, size: f32, clear: Option<Handler>) -> Div {
    let clear = clear.map(|on| {
        div()
            .absolute()
            .right(px(8.))
            .top_0()
            .h_full()
            .flex()
            .items_center()
            .child(
                ui::button("search-clear", theme::round_icon(false), Some(on))
                    .p(px(6.))
                    .child(ui::icon(icon::CLOSE, 13.)),
            )
    });
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .child(input)
        .child(
            div()
                .absolute()
                .left(px(16.))
                .top_0()
                .h_full()
                .flex()
                .items_center()
                .child(ui::icon(glyph, size).text_color(colors().muted)),
        )
        .children(clear)
}

fn section(title: &'static str, body: Div) -> Div {
    theme::fill(colors().surface, 14.)
        .on(column(14.))
        .w_full()
        .px(px(26.))
        .py(px(22.))
        .child(ui::text(title, 20., theme::HEAVY))
        .child(body)
}

/// An icon in a rounded square, the way a row starts.
fn tile(glyph: char, tint: Color) -> Div {
    theme::fill(alpha(colors().text, 0.06), 10.)
        .on(div())
        .size(px(40.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(ui::icon(glyph, 18.).text_color(tint))
}

fn trash(id: impl Into<gpui::ElementId>, on: Option<Handler>) -> gpui::Stateful<Div> {
    ui::button(id, theme::round_icon(false), on)
        .p(px(8.))
        .child(ui::icon(icon::TRASH, 15.))
}

fn tab(label: String, filter: Filter, this: Filter) -> gpui::Stateful<Div> {
    let id = match this {
        Filter::All => "tab-all",
        Filter::Installed => "tab-installed",
        Filter::Updates => "tab-updates",
    };
    ui::button(id, theme::tab(filter == this), Some(go(Msg::Filter(this))))
        .px(px(14.))
        .py(px(6.))
        .child(ui::text(label, 13., theme::SEMI))
}

/// A destructive confirmation: a red pill.
fn danger(status: ui::Status) -> Look {
    let a = match status {
        ui::Status::Hovered => 0.9,
        ui::Status::Pressed => 0.75,
        _ => 1.0,
    };
    Look::fill(alpha(colors().danger, a), 100.).text(colors().bg)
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
        let kp = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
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
            p.update(Msg::Done(done), &db, rt.handle()).1 == Changed::Installed
        };
        let send = |p: &mut Page, msg: Msg| p.update(msg, &db, rt.handle()).1 == Changed::Installed;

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
            kind: Kind::Manga,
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
            kind: Kind::Manga,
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

    /// Keys typed into the page's inputs come out as the page's messages, the whole text
    /// each time: typing, Backspace, a selection deleted, a paste, and Enter to add the repo.
    /// The app's root can't start in a test thread (its theme watcher wants the main
    /// thread), so the inputs here hand their messages to a log the way `send_with` hands
    /// them to `update`, and draw what was sent, as the page does.
    #[test]
    fn typing_into_the_inputs_sends_their_text() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;

        use gpui::{
            AppContext, ClipboardItem, Context, HeadlessAppContext, Keystroke, Render, Window,
        };

        #[derive(Default)]
        struct Form {
            search: String,
            location: String,
            sent: Vec<Msg>,
        }
        struct View(Rc<RefCell<Form>>);
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let form = self.0.borrow();
                let send = |f: fn(String) -> Msg| -> ui::ValueHandler<String> {
                    let form = self.0.clone();
                    Rc::new(move |s, window, _| {
                        let msg = f(s);
                        let mut form = form.borrow_mut();
                        match &msg {
                            Msg::Search(s) => form.search = s.clone(),
                            Msg::Location(s) => form.location = s.clone(),
                            _ => {}
                        }
                        form.sent.push(msg);
                        window.refresh();
                    })
                };
                let submit: Handler = {
                    let form = self.0.clone();
                    Rc::new(move |_, _| form.borrow_mut().sent.push(Msg::AddRepo))
                };
                column(10.)
                    .w(px(600.))
                    .child(
                        ui::text_input(SEARCH_INPUT, &form.search, "Search sources")
                            .on_input(send(Msg::Search))
                            .h(px(36.)),
                    )
                    .child(
                        ui::text_input(REPO_INPUT, &form.location, "Repo address")
                            .on_input(send(Msg::Location))
                            .on_submit(submit)
                            .h(px(36.)),
                    )
            }
        }

        let form = Rc::new(RefCell::new(Form::default()));
        let text = Arc::new(gpui::NoopTextSystem::new());
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
        let view = View(form.clone());
        let window = cx
            .open_window(gpui::size(px(800.), px(200.)), |_, cx| cx.new(|_| view))
            .unwrap();
        cx.run_until_parked();
        let focus = |cx: &mut HeadlessAppContext, id: &'static str| {
            cx.update_window(window.into(), |_, window, cx| {
                ui::input::focus(id, window, cx)
            })
            .unwrap();
            cx.run_until_parked();
        };
        let keys = |cx: &mut HeadlessAppContext, keys: &'static str| {
            for key in keys.split(' ') {
                let key = Keystroke::parse(key).unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_keystroke(key, cx);
                })
                .unwrap();
                cx.run_until_parked();
            }
        };
        let last = |form: &Rc<RefCell<Form>>| format!("{:?}", form.borrow().sent.last());

        focus(&mut cx, SEARCH_INPUT);
        keys(&mut cx, "m a n g x");
        assert_eq!(last(&form), r#"Some(Search("mangx"))"#);
        assert_eq!(form.borrow().sent.len(), 5, "one message a key");
        keys(&mut cx, "backspace");
        assert_eq!(last(&form), r#"Some(Search("mang"))"#);
        keys(&mut cx, "left left shift-left delete");
        assert_eq!(last(&form), r#"Some(Search("mng"))"#, "the selected a went");

        focus(&mut cx, REPO_INPUT);
        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("/no/such".into())));
        keys(
            &mut cx,
            if cfg!(target_os = "macos") {
                "cmd-v"
            } else {
                "ctrl-v"
            },
        );
        keys(&mut cx, "2");
        assert_eq!(last(&form), r#"Some(Location("/no/such2"))"#);
        assert_eq!(form.borrow().search, "mng", "the search kept its text");
        keys(&mut cx, "enter");
        assert_eq!(last(&form), "Some(AddRepo)");

        // What the page makes of them.
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let db = Db::open_in_memory().unwrap();
        let mut p = page();
        for msg in std::mem::take(&mut form.borrow_mut().sent) {
            if !matches!(msg, Msg::AddRepo) {
                let _ = p.update(msg, &db, rt.handle());
            }
        }
        assert_eq!(
            (p.search.as_str(), p.location.as_str()),
            ("mng", "/no/such2")
        );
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
        assert_eq!(reload, Changed::Nothing);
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
        kind: Kind::Manga,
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
    let shot = crate::snapshots::render(960.0, 1000.0, move || {
        use gpui::{ParentElement, Styled};
        // The page's colors, as the app's root gives them.
        gpui::div()
            .p(gpui::px(24.))
            .size_full()
            .bg(colors().bg)
            .text_color(colors().text)
            .child(p.view())
            .into_any_element()
    });
    shot.save(out.join("sources-picker.png")).unwrap();
}
