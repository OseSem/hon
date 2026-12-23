//! `hon backup` and `hon restore`.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use hon_core::db::{Db, Mode};
use hon_core::plugins::runtime::display_text;
use hon_core::plugins::store::Store;

use crate::backup::{self, Backup, Choices, InUse, RepoAsk, Settings};
use crate::config::Paths;

pub struct Options {
    pub replace: bool,
    pub settings: bool,
    pub yes: bool,
}

/// Asks a yes-or-no question; `None` when there's nobody to ask.
pub type Ask<'a> = &'a mut dyn FnMut(&str) -> anyhow::Result<Option<bool>>;

/// Asks on the terminal. Anything but yes is no.
pub fn ask_on_terminal(question: &str) -> anyhow::Result<Option<bool>> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(None);
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    let answer = answer.trim().to_lowercase();
    Ok(Some(matches!(answer.as_str(), "y" | "yes")))
}

pub fn backup(paths: &Paths, file: Option<&Path>, out: &mut impl Write) -> anyhow::Result<()> {
    let db = Db::open(&paths.db_file)?;
    let path = match file {
        Some(file) if !file.is_dir() => file.to_path_buf(),
        folder => free_name(folder.unwrap_or(Path::new(""))),
    };
    let made = backup::save(paths, &db, &path, false)?;
    let path = std::path::absolute(&path).unwrap_or(path);
    writeln!(out, "Saved {} to {}", made.summary(), path.display())?;
    Ok(())
}

/// The name a backup made now gets in `folder`, numbered when there's one from today.
fn free_name(folder: &Path) -> PathBuf {
    let name = backup::default_name();
    let first = folder.join(&name);
    if !first.exists() {
        return first;
    }
    let stem = name.trim_end_matches(".zip");
    (2..)
        .map(|n| folder.join(format!("{stem}-{n}.zip")))
        .find(|p| !p.exists())
        .expect("some number is free")
}

pub async fn restore(
    paths: &Paths,
    file: &Path,
    options: Options,
    ask: Ask<'_>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let backup = Backup::open(file)?;
    writeln!(out, "Backup from {}: {}", backup.made(), backup.summary())?;
    let db = Db::open(&paths.db_file)?;
    let mut in_use = InUse::unmarked(paths)?;
    // Before any question; the lock isn't held while they're answered.
    drop(in_use.alone()?);

    if options.replace && !options.yes {
        let question = "Replace this hon's library, categories, progress, bookmarks, AniList \
             links and settings with the backup's? Progress still waiting to go to AniList is dropped.";
        match ask(question)? {
            Some(true) => {}
            Some(false) => {
                writeln!(out, "Nothing changed")?;
                return Ok(());
            }
            None => bail!("--replace asks first; add --yes to replace without a terminal"),
        }
    }
    let mut choices = Choices {
        mode: if options.replace {
            Mode::Replace
        } else {
            Mode::Merge
        },
        settings: if options.settings {
            Settings::Yes
        } else {
            Settings::IfUnset
        },
        viewer: false,
    };
    let plan = backup.plan(paths, &db, &choices)?;
    if let Some(viewer) = &plan.viewer {
        let question = format!(
            "The backup opens chapters with the command `{}`. Use it here?",
            display_text(viewer)
        );
        choices.viewer = ask(&question)? == Some(true);
    }
    let mut repos = Vec::new();
    let mut declined = Vec::new();
    for wanted in &plan.repos {
        match ask(&repo_question(wanted))? {
            Some(true) => repos.push(&wanted.repo),
            _ => declined.push(wanted),
        }
    }

    let alone = in_use.alone()?;
    let report = backup.restore(paths, &db, &choices, file, &alone)?;
    drop(alone);
    writeln!(out, "Restored {}", restored(&backup, options.replace))?;
    if backup.has_settings() && !report.settings {
        writeln!(
            out,
            "Settings you changed here stay; --settings takes the backup's"
        )?;
    }
    for line in &report.skipped {
        writeln!(out, "Left out: {line}")?;
    }
    for (location, why) in &plan.unavailable {
        writeln!(out, "Left out: the source repo {location}: {why}")?;
    }
    for wanted in declined {
        writeln!(out, "Left out: {}", left_out(wanted))?;
    }
    if backup.has_links() {
        writeln!(
            out,
            "AniList hears about a restored series once you read a chapter of it"
        )?;
    }
    writeln!(
        out,
        "What was here before is in {}",
        report.before.display()
    )?;

    let store = Store::new(&db, &paths.plugins_dir);
    let mut failed = 0;
    for repo in repos {
        let done = store.install_saved(repo).await;
        for id in &done.sources {
            writeln!(out, "Installed {id}")?;
        }
        for (what, why) in &done.failed {
            eprintln!("warning: {}: {why}", display_text(what));
        }
        failed += done.failed.len();
    }
    if failed > 0 {
        bail!(
            "the library is restored, but not every source could be installed; restore again to retry"
        );
    }
    out.flush().context("writing the summary")
}

fn restored(backup: &Backup, replaced: bool) -> String {
    let how = if replaced { "in place of" } else { "into" };
    format!("{} {how} what was here", backup.series_count())
}

fn repo_question(wanted: &RepoAsk) -> String {
    let repo = &wanted.repo;
    let sources = match repo.sources.len() {
        0 => String::new(),
        _ => format!(" and install {}", repo.sources.join(", ")),
    };
    if !wanted.new {
        return format!("Install {} from {}?", repo.sources.join(", "), repo.name);
    }
    format!(
        "Add the source repo {} ({}), signed with {}{sources}? Only say yes to one you know.",
        repo.name,
        display_text(&repo.location),
        repo.pubkey,
    )
}

fn left_out(wanted: &RepoAsk) -> String {
    let repo = &wanted.repo;
    if !wanted.new {
        return format!("{} from {}", repo.sources.join(", "), repo.name);
    }
    format!(
        "the source repo {} ({})",
        repo.name,
        display_text(&repo.location)
    )
}
