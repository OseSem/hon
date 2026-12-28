use std::path::PathBuf;

use clap::{Args, CommandFactory, Parser, Subcommand};
use clap_mangen::Man;

use hon_core::download::Format;
use hon_core::model::ChapterNo;

#[derive(Parser)]
#[command(
    name = "hon",
    version,
    about = "Read manga and light novels in your terminal"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Search every source and print grouped results
    Search {
        /// Title or part of one
        query: String,
    },
    /// Download chapters, e.g. `hon download "solo leveling" 1-10`
    Download {
        /// Title; must match one series exactly, or be the only search result
        title: String,
        /// Chapters: `112`, `1-10`, `1-10,15,20.5` or `45-` (to the latest); in a novel with
        /// volumes also `3:7`, `v3` or `v1-4`
        #[arg(value_parser = parse_range)]
        chapters: ChapterRange,
        /// Source to download from (default: the one with the newest chapter)
        #[arg(long)]
        source: Option<String>,
        /// Only look for novels, for one with the same title as a manga
        #[arg(long)]
        novel: bool,
        /// File format (default: `format` from the config file, else pdf)
        #[arg(long)]
        format: Option<Format>,
    },
    /// Join a novel's chapters into one EPUB, e.g. `hon export "overlord" v3`
    Export {
        /// Title; must match one series exactly, or be the only search result
        title: String,
        /// Chapters: `1-50`, `v3`, `v1-4` or `3:1-3:7` (default: all of them)
        #[arg(value_parser = parse_range)]
        chapters: Option<ChapterRange>,
        /// Source for chapters that aren't on disk (default: the one with the newest chapter)
        #[arg(long)]
        source: Option<String>,
        /// The file to write (default: named after the book, in the current folder)
        #[arg(long, short, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Open the reader at a chapter (default: where you left off)
    Read {
        /// Title; must match one series exactly, or be the only search result
        title: String,
        /// Chapter number, e.g. `112` or `10.5`, or `3:7` for volume 3, chapter 7
        chapter: Option<String>,
        /// Source to read from (default: the one with the newest chapter)
        #[arg(long)]
        source: Option<String>,
        /// Only look for novels, for one with the same title as a manga
        #[arg(long)]
        novel: bool,
    },
    /// Log in to AniList, so reading progress stays in step with it (and Mihon)
    Login {
        #[arg(value_enum)]
        tracker: TrackerName,
    },
    /// Log out of AniList
    Logout {
        #[arg(value_enum)]
        tracker: TrackerName,
    },
    /// Pick which AniList entry a series is, change it, or stop tracking the series
    Track {
        /// Title; must match one series exactly, or be the only search result
        title: String,
        /// Source to search on (default: all of them)
        #[arg(long)]
        source: Option<String>,
        /// Only look for novels, for one with the same title as a manga
        #[arg(long)]
        novel: bool,
    },
    /// Add, list or remove the repos sources are installed from
    Repo {
        #[command(subcommand)]
        command: RepoCommand,
    },
    /// List, install, update or remove sources; test and index plugin files
    Source {
        #[command(subcommand)]
        command: SourceCommand,
    },
    /// Save the library, reading progress, settings and list of sources to a file
    ///
    /// The AniList login and downloaded chapters aren't in it. Unzip it to read what is.
    Backup {
        /// The file to write, or a folder to put it in (default:
        /// hon-backup-<date>.zip here)
        file: Option<PathBuf>,
    },
    /// Restore a backup made with `hon backup` or in hon-gui
    ///
    /// What's in the backup is added to what's here, and nothing is removed: a chapter read
    /// on either side is read. hon first backs up what's here, and says where. Other hons
    /// have to be closed.
    Restore {
        /// The backup
        file: PathBuf,
        /// Make the library, categories, progress, bookmarks, AniList links and settings what
        /// the backup has, instead of adding to them
        #[arg(long)]
        replace: bool,
        /// Take the backup's settings even when this hon has its own
        #[arg(long)]
        settings: bool,
        /// Don't ask before replacing. New repos and a `viewer` command are still asked
        /// about, and left out when there's no terminal to ask on
        #[arg(long)]
        yes: bool,
    },
    #[command(hide = true)]
    Man,
}

/// A service that keeps reading progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum TrackerName {
    Anilist,
}

#[derive(Subcommand)]
pub enum RepoCommand {
    /// Add a repo and pin its signing key
    Add {
        /// An https:// URL of a repo's index.json or its folder, a local folder, or with
        /// `--git` anything `git clone` accepts
        #[arg(value_name = "URL-OR-FOLDER")]
        location: String,
        /// Fetch the repo with the machine's git (for private repos)
        #[arg(long)]
        git: bool,
        /// The repo's minisign public key, for a repo without key.pub or to check its key.pub
        #[arg(long, value_name = "BASE64")]
        key: Option<String>,
    },
    /// List the added repos
    List,
    /// Remove a repo and every source installed from it
    Remove {
        /// The repo's location as `hon repo list` shows it, or its name
        #[arg(value_name = "URL-OR-NAME")]
        repo: String,
    },
}

#[derive(Subcommand)]
pub enum SourceCommand {
    /// List the sources the added repos offer and the installed ones
    List {
        /// Also list sources marked NSFW
        #[arg(long)]
        nsfw: bool,
    },
    /// Install a source from the repo that offers it
    Install {
        /// The source's id, as `hon source list` shows it
        id: String,
    },
    /// Refresh the repos and install newer versions of installed sources
    Update {
        /// Only refresh the repo this installed source came from
        id: Option<String>,
    },
    /// Remove an installed source
    Remove {
        /// The installed source's id
        id: String,
    },
    /// Show an installed source's settings, or change one
    Settings {
        /// The installed source's id
        id: String,
        /// The setting to change
        #[arg(requires = "change")]
        setting: Option<String>,
        /// Its new value
        #[arg(group = "change")]
        value: Option<String>,
        /// Put the setting back to the source's default
        #[arg(long, group = "change", requires = "setting")]
        reset: bool,
    },
    /// Run one function of a plugin file without installing it
    Test {
        /// The plugin file
        #[arg(value_name = "FILE.LUA")]
        file: PathBuf,
        /// Where `require` finds modules (default: ../lib next to the file)
        #[arg(long, value_name = "DIR")]
        lib_dir: Option<PathBuf>,
        #[command(flatten)]
        call: TestCall,
        /// With `--browse`, the page to read: the `next` an earlier page printed
        #[arg(long, value_name = "NEXT", conflicts_with_all = ["search", "chapters", "pages"])]
        from: Option<String>,
        /// Run with this setting instead of its default; can be repeated
        #[arg(long, value_name = "SETTING=VALUE", value_parser = parse_set)]
        set: Vec<(String, String)>,
    },
    /// Write a repo folder's index.json from its sources/*.lua and lib/*.lua
    Index {
        /// The repo folder, holding sources/ and lib/
        #[arg(value_name = "REPO-DIR")]
        repo_dir: PathBuf,
    },
}

/// Which plugin function `hon source test` runs: exactly one of the four.
#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct TestCall {
    /// Run `search` with this query
    #[arg(long, value_name = "QUERY")]
    pub search: Option<String>,
    /// Run `chapters` for this manga id
    #[arg(long, value_name = "MANGA-ID")]
    pub chapters: Option<String>,
    /// Run `pages` for this chapter id
    #[arg(long, value_name = "CHAPTER-ID")]
    pub pages: Option<String>,
    /// Run `text` for this chapter id and print the text as hon reads it
    #[arg(long, value_name = "CHAPTER-ID")]
    pub text: Option<String>,
    /// Run `browse` for this list id and print its first page
    #[arg(long, value_name = "LIST-ID")]
    pub browse: Option<String>,
}

fn parse_set(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(setting, value)| (setting.to_string(), value.to_string()))
        .ok_or_else(|| format!("{s:?} isn't SETTING=VALUE"))
}

/// Inclusive chapter ranges; `None` as the end means open-ended.
#[derive(Clone, Debug)]
pub struct ChapterRange(Vec<(ChapterNo, Option<ChapterNo>)>);

impl ChapterRange {
    pub fn contains(&self, n: ChapterNo) -> bool {
        self.0
            .iter()
            .any(|&(from, to)| from <= n && to.is_none_or(|to| n <= to))
    }
}

/// `v3`, `v1-4` and `v5-`: whole volumes.
fn parse_volumes(part: &str) -> Option<(ChapterNo, Option<ChapterNo>)> {
    let volumes = part.trim().strip_prefix(['v', 'V'])?;
    let (from, to) = match volumes.split_once('-') {
        Some((from, "")) => (from, None),
        Some((from, to)) => (from, Some(to.trim_start_matches(['v', 'V']))),
        None => (volumes, Some(volumes)),
    };
    let first = ChapterNo::parse("0")?.in_volume(ChapterNo::parse(from)?);
    let Some(to) = to else {
        return Some((first, None));
    };
    let last = ChapterNo::parse("999999999")?.in_volume(ChapterNo::parse(to)?);
    (first <= last).then_some((first, Some(last)))
}

pub fn parse_range(s: &str) -> Result<ChapterRange, String> {
    let chapter = |part: &str| {
        ChapterNo::parse_key(part).ok_or_else(|| format!("{part:?} isn't a chapter number"))
    };
    let mut ranges = Vec::new();
    for part in s.split(',') {
        if let Some(volumes) = parse_volumes(part) {
            ranges.push(volumes);
            continue;
        }
        let range = match part.split_once('-') {
            None => {
                let n = chapter(part)?;
                (n, Some(n))
            }
            Some((from, to)) if to.trim().is_empty() => (chapter(from)?, None),
            Some((from, to)) => {
                let (from, to) = (chapter(from)?, chapter(to)?);
                if from > to {
                    return Err(format!("{part:?} runs backwards"));
                }
                (from, Some(to))
            }
        };
        ranges.push(range);
    }
    Ok(ChapterRange(ranges))
}

/// One page for the whole CLI: the top-level command, then a COMMANDS section with each
/// subcommand's synopsis, description and options.
pub fn man_page() -> Vec<u8> {
    let mut cmd = for_man(Cli::command());
    cmd.build();
    let top = Man::new(cmd.clone());
    let mut page = String::from(APOSTROPHE_PREAMBLE);
    page += &render(
        &top,
        &[
            Man::render_title,
            Man::render_name_section,
            Man::render_synopsis_section,
            Man::render_description_section,
            Man::render_options_section,
        ],
    );
    page += ".SH COMMANDS\n";
    write_commands(&cmd, &mut page);
    page += &render(&top, &[Man::render_version_section]);
    page.into_bytes()
}

/// The command as the man page shows it: no help subcommands, and no help flag on any
/// subcommand.
fn for_man(cmd: clap::Command) -> clap::Command {
    cmd.disable_help_subcommand(true)
        .subcommand_value_name("command")
        .mut_subcommands(|sub| for_man(sub.disable_help_flag(true)))
}

/// A subsection per visible subcommand of `cmd`, each followed by its own subcommands.
fn write_commands(cmd: &clap::Command, page: &mut String) {
    for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
        *page += &format!(".SS \"{}\"\n", sub.get_bin_name().expect("built"));
        let man = Man::new(sub.clone());
        let body = render(
            &man,
            &[
                Man::render_synopsis_section,
                Man::render_description_section,
                Man::render_options_section,
            ],
        );
        // Each command is a subsection: drop its section headings, keeping the description
        // a paragraph of its own.
        for line in body.lines() {
            match line {
                ".SH DESCRIPTION" => *page += ".PP",
                _ if line.starts_with(".SH ") => continue,
                _ => *page += line,
            }
            *page += "\n";
        }
        write_commands(sub, page);
    }
}

/// clap_mangen starts every render with this; the page needs it once.
const APOSTROPHE_PREAMBLE: &str = ".ie \\n(.g .ds Aq \\(aq\n.el .ds Aq '\n";

type Section = fn(&Man, &mut dyn std::io::Write) -> std::io::Result<()>;

fn render(man: &Man, sections: &[Section]) -> String {
    let mut out = String::new();
    for section in sections {
        let mut buf = Vec::new();
        section(man, &mut buf).expect("writing to a Vec can't fail");
        let text = String::from_utf8(buf).expect("roff output is UTF-8");
        out += text
            .strip_prefix(APOSTROPHE_PREAMBLE)
            .expect("clap_mangen output starts with the Aq preamble");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> ChapterNo {
        ChapterNo::parse(s).unwrap()
    }

    #[test]
    fn ranges() {
        let r = parse_range("1-10,15,20.5").unwrap();
        assert!(r.contains(n("10")) && r.contains(n("15")) && r.contains(n("20.5")));
        assert!(!r.contains(n("10.5")) && !r.contains(n("16")));
        assert!(parse_range("45-").unwrap().contains(n("9999")));
        assert!(!parse_range("45-").unwrap().contains(n("44.5")));
        assert!(parse_range(" 112 ").unwrap().contains(n("112")));
        for bad in ["", "a-b", "10-1", "1--2", "1,,2", "-5", "v", "v4-1", "vx"] {
            assert!(parse_range(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ranges_of_volumes() {
        let key = |s: &str| ChapterNo::parse_key(s).unwrap();
        let has = |range: &str, chapter: &str| parse_range(range).unwrap().contains(key(chapter));
        assert!(has("3:2-3:9", "3:7") && !has("3:2-3:9", "4:3"));
        assert!(has("v3", "3:0") && has("v3", "3:120") && !has("v3", "4:1") && !has("v3", "3"));
        assert!(has("v1-3", "2:5") && has("v1-v3", "3:5") && !has("v1-3", "4:1"));
        assert!(has("v5-", "9:1") && !has("v5-", "4:9"));
        assert!(
            has("3:1-", "120"),
            "chapters not in a volume yet come after them all"
        );
    }

    #[test]
    fn man_page_documents_commands_inline() {
        let page = String::from_utf8(man_page()).unwrap();
        for heading in [
            ".SH COMMANDS",
            ".SS \"hon search\"",
            ".SS \"hon download\"",
            ".SS \"hon read\"",
            ".SS \"hon export\"",
            ".SS \"hon repo\"",
            ".SS \"hon source\"",
            ".SS \"hon repo add\"",
            ".SS \"hon source settings\"",
            ".SS \"hon source test\"",
            ".SS \"hon source index\"",
            ".SS \"hon login\"",
            ".SS \"hon track\"",
            ".SS \"hon backup\"",
            ".SS \"hon restore\"",
        ] {
            assert!(page.contains(heading), "{heading} missing:\n{page}");
        }
        for option in [
            "\\fB\\-\\-source\\fR",
            "\\fB\\-\\-format\\fR",
            "\\fICHAPTERS\\fR",
            "\\fB\\-\\-git\\fR",
            "\\fB\\-\\-lib\\-dir\\fR",
            "\\fB\\-\\-nsfw\\fR",
        ] {
            assert!(page.contains(option), "{option} missing:\n{page}");
        }
        assert!(page.contains("Possible values:"), "{page}");
        assert!(!page.contains("hon\\-search(1)"), "{page}");
        assert!(!page.contains("hon\\-help(1)"), "{page}");
        assert!(!page.contains("hon\\-man"), "{page}");
        assert!(!page.contains("hon repo help"), "{page}");
        assert!(!page.contains("hon\\-repo\\-add(1)"), "{page}");
        assert_eq!(page.matches(".TH ").count(), 1, "{page}");
        assert_eq!(page.matches(".ds Aq").count(), 2, "{page}");
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
