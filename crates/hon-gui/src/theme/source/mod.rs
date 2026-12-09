//! Where a palette comes from: hon's own, or a theme the desktop already has. Each reader
//! turns its format into a [`Base`]; [`derive`] does the rest the same way for all of them.

mod base16;
mod file;
mod kde;
mod omarchy;
mod pywal;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use super::watch::Desktop;
use super::{Base, Palette, derive};

/// The look chosen in the settings. Saved in `gui.json` as `"theme": "omarchy"`, or
/// `"theme": { "base16": "/path/scheme.yaml" }`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// hon's near-black.
    Dark,
    /// Finder's graphite.
    Graphite,
    Light,
    /// The first of Omarchy, KDE or the desktop's light/dark and accent that's there.
    System,
    Omarchy,
    Pywal,
    Base16(PathBuf),
    Kde,
    /// The desktop's light or dark mode and accent color, on any system.
    Desktop,
    /// `theme.toml` beside `config.toml`, which matugen, wallust, tinty or Stylix can write.
    File,
}

impl Default for Source {
    fn default() -> Source {
        if cfg!(target_os = "macos") {
            Source::Graphite
        } else {
            Source::Dark
        }
    }
}

/// A palette, and what it came from, for the settings to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub palette: Palette,
    /// "Omarchy · Tokyo Night", "pywal", "Gruvbox dark, hard".
    pub label: String,
}

/// A look to offer, with how it reads now: its palette for the swatches, or why it can't be
/// read.
#[derive(Debug, Clone)]
#[allow(dead_code, reason = "phase B draws the screens that use these")]
pub struct Choice {
    pub source: Source,
    pub read: Result<Loaded, String>,
}

impl Choice {
    /// Every look offered here, each read once. The desktop's comes from `desktop`.
    pub fn all(places: &Places, current: &Source, desktop: &Desktop) -> Vec<Choice> {
        Source::offered(places, current)
            .into_iter()
            .map(|source| Choice {
                read: source.read(places, desktop),
                source,
            })
            .collect()
    }
}

/// hon's palette for the desktop's light or dark mode, with its accent.
pub fn desktop_palette(desktop: &Desktop) -> Palette {
    let own = match desktop.light {
        Some(true) => Palette::LIGHT,
        _ if cfg!(target_os = "macos") => Palette::GRAPHITE,
        _ => Palette::DARK,
    };
    let Some(accent) = desktop.accent else {
        return own;
    };
    derive(&Base {
        deep: Some(own.deep),
        surface: Some(own.surface),
        raised: Some(own.raised),
        line: Some(own.line),
        muted: Some(own.muted),
        faint: Some(own.faint),
        danger: Some(own.danger),
        success: Some(own.success),
        light: Some(own.light),
        ..Base::new(own.bg, own.text, accent)
    })
}

/// The folders themes are looked for in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Places {
    /// Where `config.toml` is, for `theme.toml`.
    pub hon_config: PathBuf,
    /// `$XDG_CONFIG_HOME`, for `kdeglobals`.
    pub config: PathBuf,
    /// `$XDG_CACHE_HOME`, for pywal.
    pub cache: PathBuf,
    /// `$XDG_STATE_HOME`, for Omarchy's current theme.
    pub state: PathBuf,
}

impl Places {
    pub fn detect(hon_config: PathBuf) -> Places {
        let home = dirs::home_dir().unwrap_or_default();
        let xdg = |var: &str, fallback: &str| {
            std::env::var_os(var)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(fallback))
        };
        Places {
            hon_config,
            config: xdg("XDG_CONFIG_HOME", ".config"),
            cache: xdg("XDG_CACHE_HOME", ".cache"),
            state: xdg("XDG_STATE_HOME", ".local/state"),
        }
    }
}

/// A folder whose changes mean the theme may have changed, and the names in it that count.
/// Folders, not files: themes are replaced by renames, which a watch on the file would miss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub dir: PathBuf,
    pub names: Vec<OsString>,
}

impl Watch {
    fn new(dir: PathBuf, names: &[&str]) -> Watch {
        Watch {
            dir,
            names: names.iter().map(OsString::from).collect(),
        }
    }
}

impl Source {
    /// The choices to offer: hon's own, then the themes found on this machine. A base16
    /// scheme is offered once one's been picked.
    pub fn offered(places: &Places, current: &Source) -> Vec<Source> {
        let mut out = vec![
            Source::Dark,
            Source::Graphite,
            Source::Light,
            Source::System,
        ];
        out.extend(
            [Source::Omarchy, Source::Kde, Source::Pywal, Source::File]
                .into_iter()
                .filter(|s| s.found(places)),
        );
        // Where the system is the desktop's accent already, it'd be the same card twice.
        if Source::System.resolve(places) != Source::Desktop {
            out.push(Source::Desktop);
        }
        if let Source::Base16(_) = current {
            out.push(current.clone());
        }
        out
    }

    /// Whether this theme is there to read.
    pub fn found(&self, places: &Places) -> bool {
        match self {
            Source::Dark | Source::Graphite | Source::Light | Source::System => true,
            Source::Omarchy => omarchy::colors_file(places).is_file(),
            Source::Pywal => pywal::colors_file(places).is_file(),
            Source::Base16(path) => path.is_file(),
            Source::Kde => kde::globals_file(places).is_file(),
            Source::File => file::path(places).is_file(),
            Source::Desktop => cfg!(any(target_os = "macos", target_os = "linux", windows)),
        }
    }

    /// What `System` stands for here. pywal is never picked by itself: a cache left from
    /// an old wallpaper would restyle hon unasked.
    pub fn resolve(&self, places: &Places) -> Source {
        if *self != Source::System {
            return self.clone();
        }
        if Source::Omarchy.found(places) {
            return Source::Omarchy;
        }
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE"));
        if kde && Source::Kde.found(places) {
            return Source::Kde;
        }
        Source::Desktop
    }

    /// A line about hon's own looks, which have no file to name.
    pub fn blurb(&self) -> Option<&'static str> {
        match self {
            Source::Dark => Some("Near-black, one yellow"),
            Source::Graphite => Some("Finder's grey"),
            Source::Light => Some("Warm white"),
            _ => None,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Source::Dark => "hon".into(),
            Source::Graphite => "Graphite".into(),
            Source::Light => "Light".into(),
            Source::System => "Match the system".into(),
            Source::Omarchy => "Omarchy".into(),
            Source::Pywal => "pywal".into(),
            Source::Base16(path) => path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "base16".into()),
            Source::Kde => "KDE Plasma".into(),
            Source::Desktop => "Desktop accent".into(),
            Source::File => "theme.toml".into(),
        }
    }

    /// The palette, read now. `Desktop` comes from the desktop's settings instead (see
    /// [`Source::read`]), so here it reads as hon's own.
    pub fn load(&self, places: &Places) -> anyhow::Result<Loaded> {
        let own = |palette, label: &str| {
            Ok(Loaded {
                palette,
                label: label.into(),
            })
        };
        let read = |base: anyhow::Result<(Base, String)>| {
            base.map(|(base, label)| Loaded {
                palette: derive(&base),
                label,
            })
        };
        match self.resolve(places) {
            Source::Dark => own(Palette::DARK, "hon"),
            Source::Graphite => own(Palette::GRAPHITE, "Graphite"),
            Source::Light => own(Palette::LIGHT, "Light"),
            Source::Desktop | Source::System => own(Palette::DARK, "Desktop accent"),
            Source::Omarchy => read(omarchy::load(places)),
            Source::Pywal => read(pywal::load(places)),
            Source::Base16(path) => read(base16::load(&path)),
            Source::Kde => read(kde::load(places)),
            Source::File => read(file::load(places)),
        }
    }

    /// The palette, with the desktop's settings for `Desktop`.
    pub fn read(&self, places: &Places, desktop: &Desktop) -> Result<Loaded, String> {
        if self.resolve(places) == Source::Desktop {
            let mode = match desktop.light {
                Some(true) => "light",
                Some(false) => "dark",
                None => "no preference",
            };
            return Ok(Loaded {
                palette: desktop_palette(desktop),
                label: format!("Desktop · {mode}"),
            });
        }
        self.load(places).map_err(|e| format!("{e:#}"))
    }

    /// What to watch so a change to the theme shows at once.
    pub fn watches(&self, places: &Places) -> Vec<Watch> {
        match self.resolve(places) {
            Source::Omarchy => omarchy::watches(places),
            Source::Pywal => vec![Watch::new(places.cache.join("wal"), &["colors.json"])],
            Source::Base16(path) => match (path.parent(), path.file_name()) {
                (Some(dir), Some(name)) => vec![Watch {
                    dir: dir.to_path_buf(),
                    names: vec![name.to_os_string()],
                }],
                _ => Vec::new(),
            },
            Source::Kde => vec![Watch::new(places.config.clone(), &["kdeglobals"])],
            Source::File => vec![Watch::new(places.hon_config.clone(), &[file::NAME])],
            _ => Vec::new(),
        }
    }
}

/// `path`'s text, saying which file couldn't be read.
fn read(path: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("can't read {}", path.display()))
}

#[cfg(test)]
pub(crate) fn omarchy_sample() -> &'static str {
    omarchy::tests::TOKYO_NIGHT
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn places(root: &Path) -> Places {
        Places {
            hon_config: root.join("hon"),
            config: root.join("config"),
            cache: root.join("cache"),
            state: root.join("state"),
        }
    }

    pub fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn only_themes_that_are_there_are_offered() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let offered = Source::offered(&places, &Source::Dark);
        assert!(!offered.contains(&Source::Omarchy));
        assert!(!offered.contains(&Source::Pywal));
        put(
            &places.state.join("omarchy/current/theme/colors.toml"),
            omarchy::tests::TOKYO_NIGHT,
        );
        put(&places.cache.join("wal/colors.json"), pywal::tests::WAL);
        let offered = Source::offered(&places, &Source::Dark);
        assert!(offered.contains(&Source::Omarchy));
        assert!(offered.contains(&Source::Pywal));
    }

    #[test]
    fn system_follows_omarchy_when_its_there_and_never_pywal() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        put(&places.cache.join("wal/colors.json"), pywal::tests::WAL);
        assert_ne!(Source::System.resolve(&places), Source::Pywal);
        put(
            &places.state.join("omarchy/current/theme/colors.toml"),
            omarchy::tests::TOKYO_NIGHT,
        );
        assert_eq!(Source::System.resolve(&places), Source::Omarchy);
        let loaded = Source::System.load(&places).unwrap();
        assert_eq!(loaded.palette.bg, super::super::hex("#1a1b26").unwrap());
    }

    #[test]
    fn a_missing_theme_is_an_error_naming_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let e = Source::Omarchy.load(&places(dir.path())).unwrap_err();
        assert!(format!("{e:#}").contains("colors.toml"), "{e:#}");
    }

    #[test]
    fn the_choice_saves_as_a_word_or_a_path() {
        assert_eq!(
            serde_json::to_string(&Source::Omarchy).unwrap(),
            "\"omarchy\""
        );
        let base16 = Source::Base16("/s/gruvbox.yaml".into());
        let json = serde_json::to_string(&base16).unwrap();
        assert_eq!(json, r#"{"base16":"/s/gruvbox.yaml"}"#);
        assert_eq!(serde_json::from_str::<Source>(&json).unwrap(), base16);
    }
}
