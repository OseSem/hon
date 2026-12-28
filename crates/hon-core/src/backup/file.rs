//! The backup file: a zip, read and written whole in memory. Nothing in it is ever unpacked
//! to disk by its own name.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use serde::Deserialize;
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{FORMAT, Library, Manifest};

const MANIFEST: &str = "manifest.json";
const LIBRARY: &str = "library.json";
/// The settings both apps share, as `config.toml` has them.
pub const CONFIG: &str = "config.toml";
/// The desktop app's settings and bookmarks.
pub const GUI: &str = "gui.json";

const MIB: u64 = 1024 * 1024;
/// The largest file read as a backup. A library of 110 series takes half a MiB.
const FILE_LIMIT: u64 = 64 * MIB;
/// The most read from each file in it once unpacked, so a small zip can't fill the memory.
const LIBRARY_LIMIT: u64 = 256 * MIB;
const OTHER_LIMIT: u64 = 16 * MIB;

const NOT_A_BACKUP: &str = "this isn't a hon backup, or it's damaged";

/// A backup, taken apart.
#[derive(Debug, Clone, PartialEq)]
pub struct Contents {
    pub manifest: Manifest,
    pub library: Library,
    /// The apps' own files in it, [`CONFIG`] and [`GUI`], by name. Whoever wants one checks
    /// it.
    pub files: BTreeMap<String, String>,
}

/// The bytes of a backup holding `contents`.
pub fn encode(contents: &Contents) -> anyhow::Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file(MANIFEST, options)?;
    serde_json::to_writer_pretty(&mut zip, &contents.manifest)?;
    zip.start_file(LIBRARY, options)?;
    serde_json::to_writer_pretty(&mut zip, &contents.library)?;
    for (name, text) in &contents.files {
        zip.start_file(name.as_str(), options)?;
        zip.write_all(text.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

/// Writes `bytes` to `path`, readable only by the user. It's written beside and renamed over,
/// so a failure leaves no half-written backup. An existing file is refused unless `overwrite`.
pub fn write(path: &Path, bytes: &[u8], overwrite: bool) -> anyhow::Result<()> {
    let failed = || format!("writing {}", path.display());
    if !overwrite {
        // Taking the name first means no other file can land under it meanwhile.
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| match e.kind() {
                ErrorKind::AlreadyExists => anyhow!("{} already exists", path.display()),
                _ => anyhow!(e).context(failed()),
            })?;
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let written = write_private(&part, bytes).and_then(|()| fs::rename(&part, path));
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        if !overwrite {
            let _ = fs::remove_file(path);
        }
        return Err(e).with_context(failed);
    }
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Reads the backup at `path` and checks its library. Its other files are read whole, which
/// checks them for damage, but what they say is up to the caller.
pub fn read(path: &Path) -> anyhow::Result<Contents> {
    let file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() as u64 > FILE_LIMIT {
        bail!("{} is too large to be a hon backup", path.display());
    }
    decode(&bytes).with_context(|| format!("can't restore {}", path.display()))
}

fn decode(bytes: &[u8]) -> anyhow::Result<Contents> {
    let mut zip =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| anyhow!("{NOT_A_BACKUP}: {e}"))?;
    let manifest = entry(&mut zip, MANIFEST, OTHER_LIMIT)?.context(NOT_A_BACKUP)?;
    let manifest = check_format(&manifest)?;
    let library = entry(&mut zip, LIBRARY, LIBRARY_LIMIT)?
        .with_context(|| format!("it's damaged: it has no {LIBRARY}"))?;
    let mut library: Library = serde_json::from_str(&library)
        .with_context(|| format!("it's damaged: {LIBRARY} can't be read"))?;
    library
        .check()
        .with_context(|| format!("it's damaged: {LIBRARY}"))?;
    let mut files = BTreeMap::new();
    for name in [CONFIG, GUI] {
        if let Some(text) = entry(&mut zip, name, OTHER_LIMIT)? {
            files.insert(name.to_string(), text);
        }
    }
    Ok(Contents {
        manifest,
        library,
        files,
    })
}

/// The manifest, when this hon reads its format. The format is looked at on its own first: a
/// newer one may have changed everything else.
fn check_format(manifest: &str) -> anyhow::Result<Manifest> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
        #[serde(default)]
        hon: String,
    }
    let format: Format = serde_json::from_str(manifest).context(NOT_A_BACKUP)?;
    if format.format > FORMAT {
        let by = crate::plugins::runtime::display_text(&format.hon);
        bail!(
            "it was made by a newer hon ({by}) and this is hon {}; update hon and try again",
            env!("CARGO_PKG_VERSION")
        );
    }
    if format.format == 0 {
        bail!(NOT_A_BACKUP);
    }
    serde_json::from_str(manifest).context(NOT_A_BACKUP)
}

/// The text of the file called `name`, at most `limit` bytes; `None` when there's none.
/// Reading to its end checks it against the zip's checksum.
fn entry(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> anyhow::Result<Option<String>> {
    let file = match zip.by_name(name) {
        Ok(file) => file,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(anyhow!("it's damaged: {name}: {e}")),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| anyhow!("it's damaged: {name}: {e}"))?;
    if bytes.len() as u64 > limit {
        bail!("{name} in it is too large");
    }
    let text = String::from_utf8(bytes).map_err(|_| anyhow!("it's damaged: {name} isn't text"))?;
    Ok(Some(text))
}
