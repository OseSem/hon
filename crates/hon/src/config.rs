use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use hon_core::download::Format;
use serde::Deserialize;

use crate::viewer::opencomic;

/// What Enter on a chapter (and `hon read`) opens it in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reader {
    /// hon's own reader.
    #[default]
    Terminal,
    /// The configured `viewer`, or the OS default app.
    Viewer,
}

#[derive(Clone)]
pub struct Paths {
    pub config_file: PathBuf,
    pub db_file: PathBuf,
    /// The AniList login.
    pub tracking_file: PathBuf,
    /// Installed source plugins and the files of the repos they came from.
    pub plugins_dir: PathBuf,
    pub default_download_dir: PathBuf,
    /// Where each kind of OpenComic install keeps its storage folder.
    pub opencomic_storage: opencomic::Storage,
}

impl Paths {
    pub fn detect() -> anyhow::Result<Paths> {
        Paths::detect_with(std::env::var_os("HON_HOME"))
    }

    /// `detect`, with `hon_home` as the value of `HON_HOME`.
    fn detect_with(hon_home: Option<OsString>) -> anyhow::Result<Paths> {
        // `HON_HOME=` is unset, not the current directory.
        if let Some(root) = hon_home.filter(|h| !h.is_empty()) {
            let paths = Paths::under(Path::new(&root));
            // HON_HOME moves hon's own files; OpenComic's stay where OpenComic keeps them.
            let Some((home, config)) = dirs::home_dir().zip(dirs::config_dir()) else {
                return Ok(paths);
            };
            return Ok(Paths {
                opencomic_storage: opencomic::Storage::new(&home, &config),
                ..paths
            });
        }
        let config = dirs::config_dir().ok_or_else(|| anyhow!("no config directory"))?;
        let data = dirs::data_dir().ok_or_else(|| anyhow!("no data directory"))?;
        let home = dirs::home_dir().ok_or_else(|| anyhow!("no home directory"))?;
        let downloads = dirs::download_dir().unwrap_or_else(|| home.clone());
        Ok(Paths {
            config_file: config.join("hon").join("config.toml"),
            db_file: data.join("hon").join("hon.db"),
            tracking_file: data.join("hon").join("anilist.json"),
            plugins_dir: data.join("hon").join("plugins"),
            default_download_dir: downloads.join("hon"),
            opencomic_storage: opencomic::Storage::new(&home, &config),
        })
    }

    pub fn under(root: &Path) -> Paths {
        Paths {
            config_file: root.join("config.toml"),
            db_file: root.join("hon.db"),
            tracking_file: root.join("anilist.json"),
            plugins_dir: root.join("plugins"),
            default_download_dir: root.join("downloads"),
            opencomic_storage: opencomic::Storage {
                flatpak: root.join("opencomic-flatpak"),
                native: root.join("opencomic"),
            },
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub format: Format,
    pub viewer: Option<String>,
    pub reader: Reader,
    pub download_dir: PathBuf,
    /// Folders of comics and manga to read as the Local source, besides the downloads.
    pub library: Vec<PathBuf>,
    /// The storage folder of the OpenComic that `viewer` launches, when `viewer` is OpenComic
    /// and that folder exists. Never another install's folder: it wouldn't see what you read.
    pub opencomic: Option<PathBuf>,
    /// Suggest titles from AniList and MangaDex while typing a search.
    pub suggestions: bool,
    /// How many characters wide the terminal shows a novel's text.
    pub text_width: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfigFile {
    #[serde(default)]
    format: Format,
    pub(crate) viewer: Option<String>,
    #[serde(default)]
    reader: Reader,
    pub(crate) download_dir: Option<String>,
    #[serde(default)]
    pub(crate) library: Vec<String>,
    #[serde(default = "yes")]
    suggestions: bool,
    #[serde(default = "text_width")]
    text_width: u16,
}

fn text_width() -> u16 {
    76
}

fn yes() -> bool {
    true
}

impl Default for ConfigFile {
    fn default() -> ConfigFile {
        toml::from_str("").expect("every key has a default")
    }
}

impl Config {
    pub fn load(paths: &Paths) -> anyhow::Result<Config> {
        let path = &paths.config_file;
        let file: ConfigFile = match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ConfigFile::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let download_dir = match file.download_dir {
            Some(dir) => expand_home(&dir)?,
            None => paths.default_download_dir.clone(),
        };
        let opencomic = file
            .viewer
            .as_deref()
            .filter(|viewer| opencomic::is_opencomic(Some(viewer)))
            .map(|viewer| paths.opencomic_storage.for_viewer(viewer))
            .filter(|dir| dir.is_dir())
            .map(Path::to_path_buf);
        Ok(Config {
            format: file.format,
            opencomic,
            viewer: file.viewer,
            reader: file.reader,
            download_dir,
            library: file
                .library
                .iter()
                .map(|dir| expand_home(dir))
                .collect::<anyhow::Result<_>>()?,
            suggestions: file.suggestions,
            text_width: file.text_width,
        })
    }

    /// The folders the Local source reads: the library folders, then the downloads.
    pub fn local_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.library.clone();
        if !roots.contains(&self.download_dir) {
            roots.push(self.download_dir.clone());
        }
        roots
    }
}

/// One key of `config.toml`, as the settings screen changes it. `None` removes the key, so
/// the default applies again.
#[derive(Clone, Debug, PartialEq)]
pub enum Setting {
    Format(Format),
    Viewer(Option<String>),
    Reader(Reader),
    DownloadDir(Option<String>),
    Library(Vec<String>),
    Suggestions(bool),
}

impl Setting {
    /// Sets or removes the key in `doc`, keeping its comments and the other keys.
    pub(crate) fn put(&self, doc: &mut toml_edit::DocumentMut) {
        match self.value() {
            Some(value) => doc[self.key()] = toml_edit::value(value),
            None => {
                doc.remove(self.key());
            }
        }
    }

    fn key(&self) -> &'static str {
        match self {
            Setting::Format(_) => "format",
            Setting::Viewer(_) => "viewer",
            Setting::Reader(_) => "reader",
            Setting::DownloadDir(_) => "download_dir",
            Setting::Library(_) => "library",
            Setting::Suggestions(_) => "suggestions",
        }
    }

    fn value(&self) -> Option<toml_edit::Value> {
        let text = |s: &str| Some(toml_edit::Value::from(s));
        match self {
            Setting::Format(Format::Pdf) => text("pdf"),
            Setting::Format(Format::Cbz) => text("cbz"),
            Setting::Format(Format::Images) => text("images"),
            // Never offered: it's what novels use whatever this says.
            Setting::Format(Format::Epub) => None,
            Setting::Viewer(viewer) => viewer.as_deref().and_then(text),
            Setting::Reader(Reader::Terminal) => text("terminal"),
            Setting::Reader(Reader::Viewer) => text("viewer"),
            Setting::DownloadDir(dir) => dir.as_deref().and_then(text),
            Setting::Library(dirs) => Some(toml_edit::Value::Array(dirs.iter().collect())),
            Setting::Suggestions(on) => Some((*on).into()),
        }
    }
}

/// Writes `setting` into the config file, keeping its comments and the other keys as they
/// are. Refuses to write a file `Config::load` would reject.
pub fn save(paths: &Paths, setting: &Setting) -> anyhow::Result<()> {
    let path = &paths.config_file;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;
    setting.put(&mut doc);
    let text = doc.to_string();
    toml::from_str::<ConfigFile>(&text)
        .with_context(|| format!("{} would no longer load", path.display()))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let part = path.with_extension("toml.part");
    std::fs::write(&part, text).with_context(|| format!("writing {}", part.display()))?;
    std::fs::rename(&part, path).with_context(|| format!("writing {}", path.display()))
}

/// `path` with the home directory as `~/`, as people write paths in the config file.
pub fn collapse_home(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rest) = path.strip_prefix(&home)
        && !rest.as_os_str().is_empty()
    {
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

pub(crate) fn expand_home(path: &str) -> anyhow::Result<PathBuf> {
    let rest = match path {
        "~" => "",
        _ => match path.strip_prefix("~/") {
            Some(rest) => rest,
            None => return Ok(PathBuf::from(path)),
        },
    };
    let home = dirs::home_dir().ok_or_else(|| anyhow!("no home directory to expand ~"))?;
    Ok(home.join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_config(contents: &str) -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::write(&paths.config_file, contents).unwrap();
        (dir, paths)
    }

    #[test]
    fn empty_hon_home_is_unset_and_bare_tilde_is_home() {
        let empty = Paths::detect_with(Some(OsString::new())).unwrap();
        assert_eq!(empty.db_file, Paths::detect_with(None).unwrap().db_file);
        assert!(empty.db_file.is_absolute());
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_home("~").unwrap(), home);
        assert_eq!(expand_home("~/m").unwrap(), home.join("m"));
        assert_eq!(expand_home("~m").unwrap(), PathBuf::from("~m"));
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let config = Config::load(&paths).unwrap();
        assert_eq!(config.format, Format::Pdf);
        assert_eq!(config.viewer, None);
        assert_eq!(config.reader, Reader::Terminal);
        assert_eq!(config.download_dir, paths.default_download_dir);
        assert!(config.suggestions);
    }

    #[test]
    fn suggestions_can_be_turned_off() {
        let (_dir, paths) = write_config("suggestions = false\n");
        assert!(!Config::load(&paths).unwrap().suggestions);
    }

    #[test]
    fn full_file_parses_and_expands_tilde() {
        let (_dir, paths) = write_config(
            "format = \"cbz\"\nviewer = \"open -a YACReader\"\nreader = \"viewer\"\n\
             download_dir = \"~/manga\"\n",
        );
        let config = Config::load(&paths).unwrap();
        assert_eq!(config.format, Format::Cbz);
        assert_eq!(config.viewer.as_deref(), Some("open -a YACReader"));
        assert_eq!(config.reader, Reader::Viewer);
        assert_eq!(config.download_dir, dirs::home_dir().unwrap().join("manga"));
    }

    #[test]
    fn unknown_key_names_key_and_file() {
        let (_dir, paths) = write_config("colour = \"red\"\n");
        let err = format!("{:#}", Config::load(&paths).err().unwrap());
        assert!(err.contains("colour"), "{err}");
        assert!(
            err.contains(&paths.config_file.display().to_string()),
            "{err}"
        );
    }

    #[test]
    fn reader_terminal_parses_and_unknown_reader_is_error() {
        let (_dir, paths) = write_config("reader = \"terminal\"\n");
        assert_eq!(Config::load(&paths).unwrap().reader, Reader::Terminal);
        let (_dir, paths) = write_config("reader = \"preview\"\n");
        let err = format!("{:#}", Config::load(&paths).err().unwrap());
        assert!(err.contains("preview"), "{err}");
    }

    #[test]
    fn hon_home_still_finds_opencomic_where_opencomic_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::detect_with(Some(dir.path().as_os_str().to_owned())).unwrap();
        assert_eq!(paths.config_file, dir.path().join("config.toml"));
        assert_eq!(paths.plugins_dir, dir.path().join("plugins"));
        let (home, config) = (dirs::home_dir().unwrap(), dirs::config_dir().unwrap());
        assert_eq!(
            paths.opencomic_storage,
            opencomic::Storage::new(&home, &config),
            "HON_HOME moves hon's files, not OpenComic's"
        );
    }

    #[test]
    fn opencomic_storage_found_only_for_opencomic_viewer() {
        let (dir, paths) = write_config("viewer = \"flatpak run app.opencomic.OpenComic\"\n");
        assert_eq!(
            Config::load(&paths).unwrap().opencomic,
            None,
            "no folder yet"
        );
        std::fs::create_dir(dir.path().join("opencomic-flatpak")).unwrap();
        assert_eq!(
            Config::load(&paths).unwrap().opencomic,
            Some(dir.path().join("opencomic-flatpak"))
        );
        std::fs::write(&paths.config_file, "viewer = \"YACReader\"\n").unwrap();
        assert_eq!(Config::load(&paths).unwrap().opencomic, None);
    }

    #[test]
    fn opencomic_storage_is_the_launched_installs_with_both_installed() {
        let (dir, paths) = write_config("viewer = \"flatpak run app.opencomic.OpenComic\"\n");
        let (flatpak, native) = (
            dir.path().join("opencomic-flatpak"),
            dir.path().join("opencomic"),
        );
        std::fs::create_dir(&flatpak).unwrap();
        std::fs::create_dir(&native).unwrap();
        assert_eq!(
            Config::load(&paths).unwrap().opencomic,
            Some(flatpak.clone())
        );

        let nightly = "viewer = \"~/Apps/OpenComic-Nightly-x86_64.AppImage\"\n";
        std::fs::write(&paths.config_file, nightly).unwrap();
        assert_eq!(
            Config::load(&paths).unwrap().opencomic,
            Some(native.clone())
        );

        std::fs::remove_dir(&native).unwrap();
        assert_eq!(
            Config::load(&paths).unwrap().opencomic,
            None,
            "Nightly never falls back to the Flatpak's progress"
        );
    }

    #[test]
    fn library_folders_expand_and_the_downloads_come_last() {
        let (_dir, paths) = write_config("library = [\"~/Comics\", \"/srv/manga\"]\n");
        let config = Config::load(&paths).unwrap();
        let home = dirs::home_dir().unwrap();
        assert_eq!(
            config.local_roots(),
            [
                home.join("Comics"),
                PathBuf::from("/srv/manga"),
                paths.default_download_dir.clone()
            ]
        );
    }

    #[test]
    fn saving_a_setting_keeps_comments_and_other_keys() {
        let (_dir, paths) = write_config("# mine\nviewer = \"open -a YACReader\" # app\n");
        save(&paths, &Setting::Format(Format::Cbz)).unwrap();
        save(&paths, &Setting::Library(vec!["~/Comics".into()])).unwrap();
        save(&paths, &Setting::Suggestions(false)).unwrap();
        let text = std::fs::read_to_string(&paths.config_file).unwrap();
        assert!(
            text.starts_with("# mine\nviewer = \"open -a YACReader\" # app\n"),
            "{text}"
        );
        let config = Config::load(&paths).unwrap();
        assert_eq!(config.format, Format::Cbz);
        assert_eq!(config.library, [dirs::home_dir().unwrap().join("Comics")]);
        assert!(!config.suggestions);

        save(&paths, &Setting::Viewer(None)).unwrap();
        save(&paths, &Setting::Reader(Reader::Viewer)).unwrap();
        let config = Config::load(&paths).unwrap();
        assert_eq!(config.viewer, None);
        assert_eq!(config.reader, Reader::Viewer);
    }

    #[test]
    fn saving_creates_the_file_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("new"));
        save(&paths, &Setting::DownloadDir(Some("~/manga".into()))).unwrap();
        let config = Config::load(&paths).unwrap();
        assert_eq!(config.download_dir, dirs::home_dir().unwrap().join("manga"));
    }

    #[test]
    fn unknown_format_is_error() {
        let (_dir, paths) = write_config("format = \"epub\"\n");
        assert!(Config::load(&paths).is_err());
    }
}
