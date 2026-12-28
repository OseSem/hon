//! `hon repo …` and `hon source …`: the repos sources come from, installed sources, and the
//! plugin author's tools (`test`, `index`). Text from plugins and indexes comes back from
//! hon-core already cleaned for the terminal.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};

use crate::cli::{RepoCommand, SourceCommand, TestCall};
use crate::config::Paths;
use hon_core::db::Db;
use hon_core::model::{ChapterNo, ChapterRef, Cursor, Kind, MangaRef};
use hon_core::plugins::index::{Index, IndexLib, IndexSource, valid_lib_name};
use hon_core::plugins::runtime::{BROWSE_API, LibSource, display_text, sha256_hex};
use hon_core::plugins::source::{LoadOpts, PluginSource};
use hon_core::plugins::store::{SourceRow, Store};
use hon_core::sources::Source;
use hon_core::text::Block;

pub async fn repo(paths: &Paths, command: RepoCommand, out: &mut impl Write) -> anyhow::Result<()> {
    let db = Db::open(&paths.db_file)?;
    let store = store(&db, paths);
    match command {
        RepoCommand::Add { location, git, key } => {
            let info = store.add_repo(&location, git, key.as_deref()).await?;
            writeln!(out, "Added {} ({})", info.name, info.location)?;
            writeln!(out, "Signing key: {}", info.pubkey)?;
        }
        RepoCommand::List => {
            let rows: Vec<_> = store
                .list_repos()?
                .into_iter()
                .map(|r| vec![r.name, r.location])
                .collect();
            if rows.is_empty() {
                writeln!(out, "no source repos added")?;
            }
            write_table(rows, out)?;
        }
        RepoCommand::Remove { repo } => {
            store.remove_repo(&repo)?;
            writeln!(out, "Removed {repo}")?;
        }
    }
    Ok(())
}

pub async fn source(
    paths: &Paths,
    command: SourceCommand,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    match command {
        SourceCommand::List { nsfw } => {
            let db = Db::open(&paths.db_file)?;
            let rows: Vec<_> = store(&db, paths)
                .list_sources(nsfw)?
                .iter()
                .map(source_row)
                .collect();
            if rows.is_empty() {
                writeln!(
                    out,
                    "no sources available; add a repo with `hon repo add <url>`"
                )?;
            }
            write_table(rows, out)
        }
        SourceCommand::Install { id } => {
            let db = Db::open(&paths.db_file)?;
            install(&store(&db, paths), &id, out).await
        }
        SourceCommand::Update { id } => {
            let db = Db::open(&paths.db_file)?;
            update(&store(&db, paths), id.as_deref(), out).await
        }
        SourceCommand::Remove { id } => {
            let db = Db::open(&paths.db_file)?;
            store(&db, paths).remove(&id)?;
            writeln!(out, "Removed {id}")?;
            Ok(())
        }
        SourceCommand::Settings {
            id, setting, value, ..
        } => {
            let db = Db::open(&paths.db_file)?;
            settings(&store(&db, paths), &id, setting, value, out)
        }
        // The plugin author's tools work on files and need no database.
        SourceCommand::Test {
            file,
            lib_dir,
            call,
            from,
            set,
        } => test(&file, lib_dir, &call, from.as_deref(), set, out).await,
        SourceCommand::Index { repo_dir } => index(&repo_dir, out),
    }
}

fn store<'a>(db: &'a Db, paths: &Paths) -> Store<'a> {
    Store::new(db, &paths.plugins_dir)
}

/// Installs `id`, first saying what to do when no added repo offers it.
async fn install(store: &Store<'_>, id: &str, out: &mut impl Write) -> anyhow::Result<()> {
    let offered = store
        .list_sources(true)?
        .iter()
        .any(|r| r.id == id && r.available.is_some());
    if !offered {
        if store.list_repos()?.is_empty() {
            bail!("no source repos added; add one with `hon repo add <url>`");
        }
        bail!("no added repo offers `{id}`; run `hon source update` to refresh the repo lists");
    }
    store.install(id).await?;
    writeln!(out, "Installed {id}")?;
    Ok(())
}

/// Prints what changed and, on stderr, each repo that failed; errors if any failed.
async fn update(store: &Store<'_>, id: Option<&str>, out: &mut impl Write) -> anyhow::Result<()> {
    let report = store.update(id).await?;
    for id in &report.changed {
        writeln!(out, "updated {id}")?;
    }
    for (location, error) in &report.failed {
        eprintln!("warning: {location}: {error}");
    }
    match report.failed.len() {
        0 if report.changed.is_empty() => writeln!(out, "everything is up to date")?,
        0 => {}
        1 => bail!("1 repo couldn't be updated"),
        n => bail!("{n} repos couldn't be updated"),
    }
    Ok(())
}

/// `hon source settings`: the settings of `id`, or with `setting`, a change to one of them;
/// without a `value` that puts it back to its default.
fn settings(
    store: &Store<'_>,
    id: &str,
    setting: Option<String>,
    value: Option<String>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    if let Some(setting) = setting {
        let new = store.set_setting(id, &setting, value.as_deref())?;
        writeln!(out, "{setting} is now {new}")?;
        return Ok(());
    }
    let settings = store.settings(id)?;
    if settings.is_empty() {
        writeln!(out, "{id} has no settings")?;
    }
    let rows = settings
        .iter()
        .map(|s| {
            let about = format!("{} ({})", s.def.name, s.def.values().join(", "));
            vec![s.def.id.clone(), s.value.to_string(), about]
        })
        .collect();
    write_table(rows, out)
}

fn source_row(row: &SourceRow) -> Vec<String> {
    let version = match (row.installed, row.available) {
        (Some(installed), Some(available)) if installed != available => {
            format!("v{installed} → v{available}")
        }
        (Some(v), _) | (None, Some(v)) => format!("v{v}"),
        (None, None) => String::new(),
    };
    let name = match row.kind {
        Kind::Manga => row.name.clone(),
        Kind::Novel => format!("{} (novels)", row.name),
    };
    vec![
        row.id.clone(),
        name,
        row.lang.clone(),
        version,
        row.repo.clone(),
        row.status.to_string(),
    ]
}

/// Rows in columns two spaces apart, the last one unpadded.
fn write_table(rows: Vec<Vec<String>>, out: &mut impl Write) -> anyhow::Result<()> {
    let columns = rows.first().map_or(0, Vec::len);
    let widths: Vec<usize> = (0..columns)
        .map(|i| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0))
        .collect();
    for row in &rows {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i + 1 == row.len() {
                line += cell;
            } else {
                line += &format!("{cell:<width$}  ", width = widths[i]);
            }
        }
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// `hon source test`: loads `file` as a plugin and prints what one function returns.
async fn test(
    file: &Path,
    lib_dir: Option<PathBuf>,
    call: &TestCall,
    from: Option<&str>,
    set: Vec<(String, String)>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let code =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let chunk = chunk_name(file);
    let lib_dir = lib_dir.unwrap_or_else(|| {
        file.parent()
            .unwrap_or(Path::new(""))
            .join("..")
            .join("lib")
    });
    let opts = LoadOpts {
        log: Arc::new(|id: &str, msg: &str| {
            eprintln!("{}: {}", display_text(id), display_text(msg));
        }),
        saved: set.iter().cloned().collect(),
        ..LoadOpts::default()
    };
    let source = PluginSource::load(&code, &chunk, LibSource::Dir(lib_dir), opts)?;
    let m = source.manifest();
    if m.api < BROWSE_API && (call.browse.is_some() || !set.is_empty()) {
        bail!("{chunk}: `browse` and `settings` need `api = {BROWSE_API}`");
    }
    // An installed plugin reads an unusable saved value as the default; here it's a typo.
    for (setting, value) in &set {
        let Some(def) = m.settings.iter().find(|d| d.id == *setting) else {
            bail!("{chunk}: the plugin declares no setting `{setting}`");
        };
        if def.parse(value).is_none() {
            let values = def.values().join(", ");
            bail!("{chunk}: `{setting}` can be {values}, not `{value}`");
        }
    }
    if let Some(query) = &call.search {
        for m in source.search(query).await? {
            writeln!(out, "{}  {}  {}", m.id, m.title, m.url)?;
        }
    } else if let Some(id) = &call.chapters {
        let manga = MangaRef {
            source: source.id(),
            id: id.clone(),
            title: String::new(),
            alt_titles: Vec::new(),
            url: String::new(),
        };
        for c in source.chapters(&manga).await? {
            match &c.title {
                Some(title) => writeln!(out, "{}  {}  {title}", c.number, c.id)?,
                None => writeln!(out, "{}  {}", c.number, c.id)?,
            }
        }
    } else if let Some(id) = &call.pages {
        for page in source.pages(&chapter(&source, id)).await? {
            writeln!(out, "{}", page.url)?;
        }
    } else if let Some(id) = &call.text {
        for block in source.text(&chapter(&source, id)).await?.blocks {
            match &block {
                Block::Heading { level, .. } => {
                    writeln!(out, "{} {}\n", "#".repeat((*level).into()), block.text())?;
                }
                Block::Paragraph { .. } => writeln!(out, "{}\n", block.text())?,
                Block::Image { page, alt } => writeln!(out, "![{alt}]({})\n", page.url)?,
                Block::Rule => writeln!(out, "---\n")?,
            }
        }
    } else if let Some(list) = &call.browse {
        let from = from.map(|s| match s.parse() {
            Ok(n) => Cursor::Number(n),
            Err(_) => Cursor::Text(s.to_string()),
        });
        let page = source.browse(list, from.as_ref()).await?;
        for e in page.entries {
            write!(out, "{}  {}  {}", e.manga.id, e.manga.title, e.manga.url)?;
            match e.cover {
                Some(cover) => writeln!(out, "  {cover}")?,
                None => writeln!(out)?,
            }
        }
        match page.next {
            Some(Cursor::Number(n)) => writeln!(out, "next: {n}")?,
            Some(Cursor::Text(s)) => writeln!(out, "next: {s}")?,
            None => writeln!(out, "end of the list")?,
        }
    }
    Ok(())
}

/// The chapter with the id `id`, for a call that has nothing else to go by.
fn chapter(source: &PluginSource, id: &str) -> ChapterRef {
    ChapterRef {
        source: source.id(),
        id: id.to_string(),
        number: ChapterNo::parse("0").expect("0 is a chapter number"),
        title: None,
        published: None,
    }
}

/// The file's name, for error messages and the log.
fn chunk_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    display_text(&name.to_string_lossy())
}

/// `hon source index`: writes `<repo_dir>/index.json` for every `sources/*.lua` and
/// `lib/*.lua`. A source's `libs` are the modules its file requires while it loads.
fn index(repo_dir: &Path, out: &mut impl Write) -> anyhow::Result<()> {
    let lib_dir = repo_dir.join("lib");
    let mut sources: Vec<IndexSource> = Vec::new();
    for path in lua_files(&repo_dir.join("sources"))? {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("{} is not a UTF-8 file name", path.display()))?;
        let code = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let plugin = PluginSource::load(
            &code,
            &chunk_name(&path),
            LibSource::Dir(lib_dir.clone()),
            LoadOpts::default(),
        )?;
        let m = plugin.manifest();
        if let Some(other) = sources.iter().find(|s| s.id == m.id) {
            bail!("{file_name} and {} both have the id `{}`", other.file, m.id);
        }
        sources.push(IndexSource {
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version,
            lang: m.lang.clone(),
            nsfw: m.nsfw,
            api: m.api,
            file: format!("sources/{file_name}"),
            sha256: sha256_hex(code.as_bytes()),
            libs: plugin
                .required_modules()
                .iter()
                .map(|name| format!("lib/{name}.lua"))
                .collect(),
            kind: m.kind,
        });
    }
    if sources.is_empty() {
        bail!("{} has no .lua files", repo_dir.join("sources").display());
    }

    let mut libs = Vec::new();
    if lib_dir.is_dir() {
        for path in lua_files(&lib_dir)? {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            // `require` can't name any other file.
            if !valid_lib_name(name) {
                continue;
            }
            let bytes =
                std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            libs.push(IndexLib {
                file: format!("lib/{name}.lua"),
                sha256: sha256_hex(&bytes),
            });
        }
    }

    let path = repo_dir.join("index.json");
    let index = Index {
        name: index_name(repo_dir, &path)?,
        // The highest its sources need, so a repo nothing changed in keeps its index.
        api: sources.iter().map(|s| s.api).max().unwrap_or(1),
        sources,
        libs,
    };
    let mut json = serde_json::to_vec_pretty(&index)?;
    json.push(b'\n');
    std::fs::write(&path, json).with_context(|| format!("writing {}", path.display()))?;
    let shown = path.display();
    writeln!(out, "{shown}")?;
    writeln!(out, "sign it: minisign -Sm {shown}")?;
    writeln!(
        out,
        "note: a source's libs are the modules its file requires at the top level; \
         require libs at the top of the file, not inside functions"
    )?;
    Ok(())
}

/// The `name` the index at `path` has, else the repo folder's name.
fn index_name(repo_dir: &Path, path: &Path) -> anyhow::Result<String> {
    let existing = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|index| index.get("name")?.as_str().map(str::to_string))
        .filter(|name| !name.trim().is_empty());
    if let Some(name) = existing {
        return Ok(name);
    }
    let dir = repo_dir
        .canonicalize()
        .with_context(|| format!("resolving {}", repo_dir.display()))?;
    Ok(dir
        .file_name()
        .map_or("sources".into(), |n| n.to_string_lossy().into_owned()))
}

/// The `.lua` files in `dir`, sorted.
fn lua_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry
            .with_context(|| format!("reading {}", dir.display()))?
            .path();
        if path.extension().is_some_and(|e| e == "lua") && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}
