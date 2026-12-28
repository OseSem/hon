use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;

use minisign::KeyPair;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::backup::Library;
use crate::db::{Mode, Settings};
use crate::plugins::repo::canonical_dir;
use crate::plugins::runtime::sha256_hex;

/// A local-folder repo, signed with its own key on every `publish`.
struct Repo {
    dir: TempDir,
    kp: KeyPair,
    name: String,
    sources: Vec<Value>,
    libs: Vec<Value>,
}

impl Repo {
    fn new(name: &str) -> Repo {
        Repo {
            dir: tempfile::tempdir().unwrap(),
            kp: KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap(),
            name: name.to_string(),
            sources: Vec::new(),
            libs: Vec::new(),
        }
    }

    fn path(&self) -> &str {
        self.dir.path().to_str().unwrap()
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Writes `sources/<id>.lua` and lists it (replacing an earlier entry for `id`).
    fn source(&mut self, id: &str, version: u32, code: &str, extra: Value) -> &mut Repo {
        let file = format!("sources/{id}.lua");
        self.write(&file, code.as_bytes());
        let mut entry = json!({
            "id": id, "name": id.to_uppercase(), "version": version, "lang": "en",
            "nsfw": false, "api": 1, "file": file, "sha256": sha256_hex(code.as_bytes()),
            "libs": [],
        });
        for (k, v) in extra.as_object().unwrap() {
            entry[k] = v.clone();
        }
        self.sources.retain(|s| s["id"] != id);
        self.sources.push(entry);
        self
    }

    fn lib(&mut self, name: &str, code: &str) -> &mut Repo {
        let file = format!("lib/{name}.lua");
        self.write(&file, code.as_bytes());
        self.libs.retain(|l| l["file"] != file);
        self.libs
            .push(json!({ "file": file, "sha256": sha256_hex(code.as_bytes()) }));
        self
    }

    fn drop_source(&mut self, id: &str) -> &mut Repo {
        self.sources.retain(|s| s["id"] != id);
        self
    }

    /// Unlists lib `name` and deletes its file.
    fn drop_lib(&mut self, name: &str) -> &mut Repo {
        let file = format!("lib/{name}.lua");
        self.libs.retain(|l| l["file"] != file);
        for s in &mut self.sources {
            s["libs"] = json!([]);
        }
        std::fs::remove_file(self.dir.path().join(file)).unwrap();
        self
    }

    /// Writes `index.json` signed with the repo's key, and `key.pub`.
    fn publish(&self) {
        let index = json!({
            "name": self.name, "api": 1, "sources": self.sources, "libs": self.libs,
        });
        let bytes = serde_json::to_vec_pretty(&index).unwrap();
        let sig = minisign::sign(
            Some(&self.kp.pk),
            &self.kp.sk,
            Cursor::new(&bytes),
            None,
            None,
        )
        .unwrap()
        .to_string();
        self.write("index.json", &bytes);
        self.write("index.json.minisig", sig.as_bytes());
        self.write(
            "key.pub",
            self.kp.pk.to_box().unwrap().to_string().as_bytes(),
        );
    }

    fn pubkey(&self) -> String {
        self.kp.pk.to_base64()
    }
}

/// Plugin `id` whose search returns one result titled by lib `util`'s `tag()`, with the
/// site's `/search` body as its id.
fn plugin(id: &str, base: &str) -> String {
    format!(
        r#"local util = require("util")
        return {{
            id = "{id}", name = "{upper}", lang = "en", api = 1, requests_per_second = 50,
            search = function(query)
                local body = http.get("{base}/search").body
                return {{ {{ id = body, title = util.tag(), url = "{base}/m" }} }}
            end,
            chapters = function(manga) return {{}} end,
            pages = function(chapter) return {{}} end,
        }}"#,
        upper = id.to_uppercase(),
    )
}

fn util(tag: &str) -> String {
    format!(r#"return {{ tag = function() return "{tag}" end }}"#)
}

async fn site() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_string("m1"))
        .mount(&server)
        .await;
    server
}

/// A repo offering plugin `t` (which needs lib `util`, tag "v1"), published.
fn repo_with_t(base: &str) -> Repo {
    let mut repo = Repo::new("Test repo");
    repo.lib("util", &util("v1")).source(
        "t",
        1,
        &plugin("t", base),
        json!({ "libs": ["lib/util.lua"] }),
    );
    repo.publish();
    repo
}

struct Env {
    db: Db,
    plugins: TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            db: Db::open_in_memory().unwrap(),
            plugins: tempfile::tempdir().unwrap(),
        }
    }

    fn store(&self) -> Store<'_> {
        Store::new(&self.db, self.plugins.path())
    }

    fn installed_file(&self, id: &str) -> PathBuf {
        let row = self.row(id);
        self.plugins
            .path()
            .join(row.repo_id.to_string())
            .join("sources")
            .join(format!("{id}.lua"))
    }

    fn row(&self, id: &str) -> crate::db::PluginRow {
        self.db
            .plugin_sources()
            .unwrap()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap()
    }
}

/// `update(id)`'s changed ids, after checking no repo failed.
async fn updated(store: &Store<'_>, id: Option<&str>) -> Vec<String> {
    let report = store.update(id).await.unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    report.changed
}

async fn first_title(sources: &[Arc<dyn Source>]) -> anyhow::Result<String> {
    let found = sources[0].search("x").await?;
    Ok(found[0].title.clone())
}

fn status_of(store: &Store, id: &str) -> String {
    let rows = store.list_sources(true).unwrap();
    let row = rows.iter().find(|r| r.id == id).unwrap();
    row.status.to_string()
}

#[tokio::test]
async fn add_repo_pins_key_and_lists() {
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t("http://unused");
    let info = store.add_repo(repo.path(), false, None).await.unwrap();
    let location = canonical_dir(repo.dir.path())
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let want = RepoInfo {
        name: "Test repo".into(),
        location,
        pubkey: repo.pubkey(),
    };
    assert_eq!(info, want);
    assert_eq!(store.list_repos().unwrap(), std::slice::from_ref(&want));

    let err = store.add_repo(repo.path(), false, None).await.unwrap_err();
    assert!(err.to_string().contains("already added"), "{err}");

    let rows = store.list_sources(false).unwrap();
    assert_eq!(
        rows,
        [SourceRow {
            id: "t".into(),
            name: "T".into(),
            kind: Kind::Manga,
            lang: "en".into(),
            repo: "Test repo".into(),
            repo_location: want.location.clone(),
            installed: None,
            available: Some(1),
            status: Status::Available,
        }]
    );

    store.remove_repo("Test repo").unwrap();
    assert!(store.list_repos().unwrap().is_empty());
    assert!(store.list_sources(true).unwrap().is_empty());
}

#[tokio::test]
async fn add_repo_with_wrong_key_flag_refused() {
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t("http://unused");
    let other = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let err = store
        .add_repo(repo.path(), false, Some(&other.pk.to_base64()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("--key"), "{err}");
    assert!(store.list_repos().unwrap().is_empty());

    // The matching key is accepted.
    let info = store
        .add_repo(repo.path(), false, Some(&repo.pubkey()))
        .await
        .unwrap();
    assert_eq!(info.pubkey, repo.pubkey());
}

#[tokio::test]
async fn add_repo_without_key_pub_needs_key_flag() {
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t("http://unused");
    std::fs::remove_file(repo.dir.path().join("key.pub")).unwrap();
    let err = store.add_repo(repo.path(), false, None).await.unwrap_err();
    let location = canonical_dir(repo.dir.path()).unwrap();
    assert_eq!(
        err.to_string(),
        format!(
            "{} has no key.pub; add it with --key <base64>",
            location.display()
        )
    );
    let info = store
        .add_repo(repo.path(), false, Some(&repo.pubkey()))
        .await
        .unwrap();
    assert_eq!(info.pubkey, repo.pubkey());
    store.install("t").await.unwrap();
}

#[tokio::test]
async fn install_loads_as_source() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t(&server.uri());
    store.add_repo(repo.path(), false, None).await.unwrap();
    assert!(store.load_installed().unwrap().is_empty());

    store.install("t").await.unwrap();
    assert_eq!(status_of(&store, "t"), "installed");
    let sources = store.load_installed().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].id().slug(), "t");
    let found = sources[0].search("x").await.unwrap();
    assert_eq!(found[0].id, "m1");
    assert_eq!(found[0].title, "v1");

    store.remove("t").unwrap();
    assert!(store.load_installed().unwrap().is_empty());
    assert!(!env.plugins.path().join("1/sources/t.lua").exists());
    assert_eq!(status_of(&store, "t"), "available");
    assert!(store.remove("t").is_err());
}

#[tokio::test]
async fn install_refuses_non_en_and_newer_api() {
    let env = Env::new();
    let store = env.store();
    let mut repo = Repo::new("R");
    repo.source(
        "fr",
        1,
        &plugin("fr", "http://unused"),
        json!({ "lang": "fr" }),
    )
    .source(
        "new",
        1,
        &plugin("new", "http://unused"),
        json!({ "api": API_VERSION + 1 }),
    );
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();

    assert_eq!(status_of(&store, "fr"), "language not supported yet");
    assert_eq!(status_of(&store, "new"), "needs a newer hon");
    let err = store.install("fr").await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "can't install fr: language not supported yet"
    );
    let err = store.install("new").await.unwrap_err();
    assert_eq!(err.to_string(), "can't install new: needs a newer hon");
    assert!(env.db.plugin_sources().unwrap().is_empty());
}

#[tokio::test]
async fn nsfw_hidden_unless_flag() {
    let env = Env::new();
    let store = env.store();
    let mut repo = Repo::new("R");
    repo.source("safe", 1, &plugin("safe", "http://unused"), json!({}))
        .source(
            "lewd",
            1,
            &plugin("lewd", "http://unused"),
            json!({ "nsfw": true }),
        );
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();

    let ids = |nsfw| -> Vec<String> {
        store
            .list_sources(nsfw)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    };
    assert_eq!(ids(false), ["safe"]);
    assert_eq!(ids(true), ["lewd", "safe"]);
}

#[tokio::test]
async fn update_moves_sources_and_libs_together() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let mut repo = repo_with_t(&server.uri());
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    assert!(updated(&store, None).await.is_empty());

    let bumped = format!("-- v2\n{}", plugin("t", &server.uri()));
    repo.lib("util", &util("v2"))
        .source("t", 2, &bumped, json!({ "libs": ["lib/util.lua"] }));
    repo.publish();
    // The stored index is refreshed only by a sync.
    assert_eq!(status_of(&store, "t"), "installed");

    assert_eq!(updated(&store, None).await, ["t"]);
    let row = env.row("t");
    assert_eq!(row.version, 2);
    assert_eq!(row.sha256, sha256_hex(bumped.as_bytes()));
    assert_eq!(status_of(&store, "t"), "installed");
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v2"
    );
    assert_eq!(updated(&store, Some("t")).await, Vec::<String>::new());
}

#[tokio::test]
async fn update_refuses_an_older_index() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let mut repo = repo_with_t(&server.uri());
    let bumped = format!("-- v2\n{}", plugin("t", &server.uri()));
    repo.source("t", 2, &bumped, json!({}));
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();

    repo.source("t", 1, &plugin("t", &server.uri()), json!({}));
    repo.publish();
    let report = store.update(None).await.unwrap();
    assert!(report.changed.is_empty());
    assert!(
        report.failed[0].1.contains("refusing to downgrade"),
        "{report:?}"
    );
    assert_eq!(env.row("t").version, 2);
    assert_eq!(env.row("t").sha256, sha256_hex(bumped.as_bytes()));
}

#[tokio::test]
async fn update_available_shows_after_refresh() {
    let env = Env::new();
    let store = env.store();
    let mut repo = Repo::new("R");
    let code = plugin("t", "http://unused");
    repo.lib("util", &util("v1"))
        .source("t", 1, &code, json!({}));
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();

    // An update that needs a newer hon keeps the installed version.
    repo.source(
        "t",
        2,
        &format!("--\n{code}"),
        json!({ "api": API_VERSION + 1 }),
    );
    repo.publish();
    assert!(updated(&store, None).await.is_empty());
    let rows = store.list_sources(false).unwrap();
    assert_eq!((rows[0].installed, rows[0].available), (Some(1), Some(2)));
    assert_eq!(rows[0].status, Status::NeedsNewerHon);
    assert_eq!(store.load_installed().unwrap().len(), 1);
    assert_eq!(env.row("t").version, 1);
}

#[tokio::test]
async fn removed_from_repo_keeps_working() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let mut repo = repo_with_t(&server.uri());
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();

    repo.drop_source("t").publish();
    assert!(updated(&store, None).await.is_empty());
    assert_eq!(status_of(&store, "t"), "removed from repo");
    assert!(env.row("t").removed_from_repo);
    let rows = store.list_sources(false).unwrap();
    assert_eq!((rows[0].installed, rows[0].available), (Some(1), None));
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v1"
    );

    // The repo drops the lib too: the kept source keeps its copy.
    repo.drop_lib("util").publish();
    assert!(updated(&store, None).await.is_empty());
    let repo_id = env.row("t").repo_id;
    assert!(env.db.plugin_libs(repo_id).unwrap().contains_key("util"));
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v1"
    );

    // Once nothing is kept, the dropped lib goes.
    store.remove("t").unwrap();
    assert!(updated(&store, None).await.is_empty());
    assert!(env.db.plugin_libs(repo_id).unwrap().is_empty());
    assert!(
        !env.plugins
            .path()
            .join(format!("{repo_id}/lib/util.lua"))
            .exists()
    );
}

#[tokio::test]
async fn update_reports_each_repo() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let mut a = repo_with_t(&server.uri());
    let mut b = Repo::new("B");
    b.lib("util", &util("b1"))
        .source("u", 1, &plugin("u", &server.uri()), json!({}));
    b.publish();
    let a_info = store.add_repo(a.path(), false, None).await.unwrap();
    store.add_repo(b.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    store.install("u").await.unwrap();

    a.kp = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    a.source(
        "t",
        2,
        &format!("--\n{}", plugin("t", &server.uri())),
        json!({}),
    );
    a.publish();
    b.lib("util", &util("b2")).source(
        "u",
        2,
        &format!("--\n{}", plugin("u", &server.uri())),
        json!({}),
    );
    b.publish();

    let report = store.update(None).await.unwrap();
    let at = &a_info.location;
    assert_eq!(
        report,
        UpdateReport {
            changed: vec!["u".into()],
            failed: vec![(
                at.clone(),
                format!(
                    "{at}'s signing key changed; if you trust the new key, run \
                     `hon repo remove {at}` and add it again"
                )
            )],
        }
    );
    assert_eq!(env.row("t").version, 1);
    assert_eq!(env.row("u").version, 2);
    assert_eq!(store.list_repos().unwrap()[0].pubkey, a_info.pubkey);

    // One id: only its repo syncs, and its failure is reported the same way.
    let report = store.update(Some("t")).await.unwrap();
    assert_eq!(report.changed, Vec::<String>::new());
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, *at);
    let err = store.update(Some("nope")).await.unwrap_err();
    assert_eq!(err.to_string(), "nope is not installed");
}

#[tokio::test]
async fn load_installed_errs_when_tables_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("hon.db");
    let db = Db::open(&db_path).unwrap();
    let store = Store::new(&db, tmp.path().join("plugins"));
    let repo = repo_with_t("http://unused");
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    assert_eq!(store.load_installed().unwrap().len(), 1);
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE plugin_source;")
        .unwrap();
    let err = store.load_installed().err().unwrap();
    assert!(
        format!("{err:#}").contains("reading the installed plugins"),
        "{err:#}"
    );
}

/// The database refusing a sync after the new folder is in place puts the old one back.
#[tokio::test]
async fn failed_commit_after_swap_restores_folder() {
    let env = Env::new();
    let store = env.store();
    let a = repo_with_t("http://unused");
    let mut b = Repo::new("B");
    b.lib("util", &util("b"));
    b.publish();
    store.add_repo(a.path(), false, None).await.unwrap();
    store.add_repo(b.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    assert!(updated(&store, None).await.is_empty());
    let a_row = env.row("t");
    let a_file = env.installed_file("t");
    let a_bytes = std::fs::read(&a_file).unwrap();

    let b_row = env.db.plugin_repos().unwrap()[1].clone();
    let b_dir = env.plugins.path().join(b_row.id.to_string());
    let b_before = folder_files(&b_dir);
    assert_eq!(b_before, ["lib/util.lua"]);

    b.source("t", 1, &plugin("t", "http://unused"), json!({}));
    b.publish();
    let err = store.sync_repo(&b_row, Some("t")).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("t is installed from another repo"),
        "{err:#}"
    );
    assert_eq!(folder_files(&b_dir), b_before);
    for leftover in [".old", ".tmp"] {
        let path = env.plugins.path().join(format!("{}{leftover}", b_row.id));
        assert!(!path.exists(), "{}", path.display());
    }
    assert_eq!(env.row("t"), a_row);
    assert_eq!(std::fs::read(&a_file).unwrap(), a_bytes);
    assert_eq!(
        env.db.plugin_repos().unwrap()[1].index_json,
        b_row.index_json
    );
}

/// A sync that died with the live folder moved aside is picked up by the next one.
#[tokio::test]
async fn sync_recovers_folder_left_aside() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t(&server.uri());
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    let repo_id = env.row("t").repo_id;
    let live = env.plugins.path().join(repo_id.to_string());
    let old = env.plugins.path().join(format!("{repo_id}.old"));
    // Syncs that fail at each stage still bring the folder back from `.old`: the repo is
    // offline (no index), its key changed, or a file is missing.
    let hide = |name: &str| {
        let from = repo.dir.path().join(name);
        std::fs::rename(&from, repo.dir.path().join(format!("{name}.x"))).unwrap();
    };
    let unhide = |name: &str| {
        let to = repo.dir.path().join(name);
        std::fs::rename(repo.dir.path().join(format!("{name}.x")), to).unwrap();
    };
    let real_key = std::fs::read(repo.dir.path().join("key.pub")).unwrap();
    let other_key = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    type Step<'a> = &'a dyn Fn();
    let failures: [(&str, Step, Step); 3] = [
        ("index.json", &|| hide("index.json"), &|| {
            unhide("index.json")
        }),
        (
            "signing key changed",
            &|| {
                repo.write(
                    "key.pub",
                    other_key.pk.to_box().unwrap().to_string().as_bytes(),
                )
            },
            &|| repo.write("key.pub", &real_key),
        ),
        ("lib/util.lua", &|| hide("lib"), &|| unhide("lib")),
    ];
    for (expected, break_repo, fix_repo) in failures {
        std::fs::rename(&live, &old).unwrap();
        break_repo();
        let report = store.update(None).await.unwrap();
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(report.failed[0].1.contains(expected), "{report:?}");
        assert!(live.is_dir() && !old.exists(), "{expected}");
        assert_eq!(
            first_title(&store.load_installed().unwrap()).await.unwrap(),
            "v1"
        );
        fix_repo();
    }

    std::fs::rename(&live, &old).unwrap();
    assert!(updated(&store, None).await.is_empty());
    assert!(live.is_dir() && !old.exists());
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v1"
    );
}

/// Every file under `dir`, relative and sorted.
fn folder_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for sub in std::fs::read_dir(dir).unwrap() {
        let sub = sub.unwrap().path();
        for f in std::fs::read_dir(&sub).unwrap() {
            let f = f.unwrap().path();
            let rel = f.strip_prefix(dir).unwrap().to_str().unwrap();
            out.push(rel.replace('\\', "/"));
        }
    }
    out.sort();
    out
}

#[tokio::test]
async fn failed_sync_changes_nothing() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let mut repo = repo_with_t(&server.uri());
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    let file = env.installed_file("t");
    let before = std::fs::read(&file).unwrap();
    let row = env.row("t");
    let index_before = env.db.plugin_repos().unwrap()[0].index_json.clone();

    repo.source(
        "t",
        2,
        &format!("--\n{}", plugin("t", &server.uri())),
        json!({}),
    );
    repo.lib("gone", "return {}");
    std::fs::remove_file(repo.dir.path().join("lib/gone.lua")).unwrap();
    repo.publish();
    let report = store.update(Some("t")).await.unwrap();
    assert!(report.changed.is_empty(), "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(report.failed[0].1.contains("lib/gone.lua"), "{report:?}");

    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(env.row("t"), row);
    assert_eq!(env.db.plugin_repos().unwrap()[0].index_json, index_before);
    assert_eq!(
        env.db
            .plugin_libs(row.repo_id)
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["util"]
    );
    assert!(
        !env.plugins
            .path()
            .join(format!("{}.tmp", row.repo_id))
            .exists()
    );
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v1"
    );
}

#[tokio::test]
async fn bad_hash_in_repo_refused() {
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t("http://unused");
    store.add_repo(repo.path(), false, None).await.unwrap();
    repo.write("sources/t.lua", b"return {}");
    let err = store.install("t").await.unwrap_err();
    assert!(format!("{err:#}").contains("hash"), "{err:#}");
    assert!(env.db.plugin_sources().unwrap().is_empty());
}

#[tokio::test]
async fn a_broken_novel_source_stays_among_the_novels() {
    let env = Env::new();
    let store = env.store();
    let mut repo = Repo::new("Novels");
    let code = r#"return {
        id = "n", name = "N", lang = "en", api = 3, kind = "novel",
        search = function() return {} end, chapters = function() return {} end,
        text = function() return "" end,
    }"#;
    repo.source("n", 1, code, json!({ "api": 3, "kind": "novel" }));
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("n").await.unwrap();
    assert_eq!(store.load_installed().unwrap()[0].kind(), Kind::Novel);

    std::fs::write(env.installed_file("n"), "return {}").unwrap();
    let sources = store.load_installed().unwrap();
    assert!(sources[0].search("x").await.is_err());
    assert_eq!(sources[0].kind(), Kind::Novel);
    assert!(crate::sources::of_kind(sources, Kind::Manga).is_empty());
}

#[tokio::test]
async fn tampered_file_on_disk_becomes_broken() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t(&server.uri());
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();

    let file = env.installed_file("t");
    let mut code = std::fs::read_to_string(&file).unwrap();
    code.push_str("\n-- edited");
    std::fs::write(&file, code).unwrap();
    let sources = store.load_installed().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].id().slug(), "t");
    let err = sources[0].search("x").await.unwrap_err();
    assert!(err.to_string().contains("hash"), "{err}");

    std::fs::remove_file(&file).unwrap();
    let sources = store.load_installed().unwrap();
    assert!(sources[0].search("x").await.is_err());

    // A tampered lib fails too.
    store.install("t").await.unwrap();
    let lib = file
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("lib/util.lua");
    std::fs::write(&lib, util("evil")).unwrap();
    let err = first_title(&store.load_installed().unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("hash"), "{err}");
}

#[tokio::test]
async fn duplicate_id_across_repos_refused() {
    let env = Env::new();
    let store = env.store();
    let a = repo_with_t("http://unused");
    let mut b = Repo::new("Other repo");
    b.lib("util", &util("b"))
        .source("t", 1, &plugin("t", "http://unused"), json!({}));
    b.publish();
    let a_info = store.add_repo(a.path(), false, None).await.unwrap();
    let b_info = store.add_repo(b.path(), false, None).await.unwrap();

    let err = store.install("t").await.unwrap_err();
    assert_eq!(
        err.to_string(),
        format!(
            "t is in more than one repo ({}, {}); remove one",
            a_info.location, b_info.location
        )
    );

    store.remove_repo(&b_info.location).unwrap();
    store.install("t").await.unwrap();
    store.add_repo(b.path(), false, None).await.unwrap();
    let err = store.install("t").await.unwrap_err();
    assert_eq!(
        err.to_string(),
        format!(
            "t is in more than one repo ({}, {}); remove one",
            a_info.location, b_info.location
        )
    );

    // Either can be picked, though.
    store.remove("t").unwrap();
    store
        .install_from("t", Some(&b_info.location))
        .await
        .unwrap();
    let rows = store.list_sources(false).unwrap();
    let from_b = rows
        .iter()
        .find(|r| r.repo_location == b_info.location)
        .unwrap();
    assert_eq!(from_b.status, Status::Installed);
    let err = store.install_from("t", Some("/nowhere")).await.unwrap_err();
    assert_eq!(err.to_string(), "/nowhere doesn't offer `t`");
    store.remove("t").unwrap();
    store
        .install_from("t", Some(&a_info.location))
        .await
        .unwrap();

    // Installed from a, and only b lists it now.
    let mut a = a;
    a.drop_source("t").publish();
    updated(&store, None).await;
    let err = store.install("t").await.unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("t is already installed from {}", a_info.location)
    );
}

#[tokio::test]
async fn remove_repo_deletes_its_files() {
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t("http://unused");
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    let folder = env.installed_file("t");
    let folder = folder.parent().unwrap().parent().unwrap().to_path_buf();
    assert!(folder.is_dir());
    let repo_id = env.row("t").repo_id;
    let leftovers = ["old", "tmp"].map(|l| env.plugins.path().join(format!("{repo_id}.{l}")));
    for dir in &leftovers {
        std::fs::create_dir_all(dir.join("sources")).unwrap();
    }
    assert!(store.remove_repo("no such repo").is_err());
    store.remove_repo("Test repo").unwrap();
    assert!(!folder.exists());
    for dir in &leftovers {
        assert!(!dir.exists(), "{}", dir.display());
    }
    assert!(env.db.plugin_sources().unwrap().is_empty());
    assert!(store.load_installed().unwrap().is_empty());
}

/// `abs` written relative to the current folder: `./` and one `..` per folder of it, then
/// `abs` without its root. `None` when the two are on different Windows drives.
fn relative_to_cwd(abs: &Path) -> Option<String> {
    use std::path::Component;
    let cwd = std::env::current_dir().unwrap();
    if cwd.components().next() != abs.components().next() {
        return None;
    }
    let ups = cwd
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    let mut rel = std::path::PathBuf::from(".");
    for _ in 0..ups {
        rel.push("..");
    }
    for c in abs.components() {
        if let Component::Normal(part) = c {
            rel.push(part);
        }
    }
    Some(rel.to_str().unwrap().to_string())
}

#[tokio::test]
async fn one_folder_is_added_once_and_removed_by_any_spelling() {
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t("http://unused");
    let sep = std::path::MAIN_SEPARATOR;
    let abs = repo.path().to_string();
    let mut spellings = vec![abs.clone(), format!("{abs}{sep}")];
    if let Some(rel) = relative_to_cwd(repo.dir.path()) {
        spellings.push(format!("{rel}{sep}"));
        spellings.push(rel);
    }
    for spelling in &spellings {
        let info = store.add_repo(&abs, false, None).await.unwrap();
        for again in &spellings {
            let err = store.add_repo(again, false, None).await.unwrap_err();
            assert!(err.to_string().contains("already added"), "{again}: {err}");
        }
        store.remove_repo(spelling).unwrap();
        assert!(store.list_repos().unwrap().is_empty(), "{spelling}");
        assert!(store.remove_repo(&info.location).is_err());
    }
}

#[test]
fn https_repo_is_removed_by_its_base_url() {
    let env = Env::new();
    let store = env.store();
    for (stored, given) in [
        ("https://h.example/r/index.json", "https://h.example/r"),
        ("https://h.example/r/index.json", "https://h.example/r/"),
        (
            "https://h.example/r/index.json",
            "https://h.example/r/index.json",
        ),
    ] {
        env.db
            .add_plugin_repo(stored, "https", "key", "R", "{}")
            .unwrap();
        store.remove_repo(given).unwrap();
        assert!(store.list_repos().unwrap().is_empty(), "{given}");
    }
}

/// A refused `repo add --git` leaves no clone behind under `plugins/checkouts/`.
#[tokio::test]
async fn failed_git_add_removes_its_clone() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        println!("skipping failed_git_add_removes_its_clone: git is not on PATH");
        return;
    }
    let env = Env::new();
    let store = env.store();
    let checkouts = env.plugins.path().join("checkouts");
    let count = || std::fs::read_dir(&checkouts).map_or(0, |d| d.count());

    // No key.pub and no --key.
    let repo = repo_with_t("http://unused");
    std::fs::remove_file(repo.dir.path().join("key.pub")).unwrap();
    git(repo.dir.path(), &["init", "-q", "--initial-branch=main"]);
    commit_all(repo.dir.path());
    let url = format!("file://{}", repo.path().replace('\\', "/"));
    let err = store.add_repo(&url, true, None).await.unwrap_err();
    assert!(err.to_string().contains("key.pub"), "{err}");
    assert_eq!(count(), 0);

    // A signature that doesn't verify.
    let repo = repo_with_t("http://unused");
    let mut sig = std::fs::read_to_string(repo.dir.path().join("index.json.minisig")).unwrap();
    sig = sig.replace("trusted comment:", "trusted comment: changed");
    std::fs::write(repo.dir.path().join("index.json.minisig"), sig).unwrap();
    git(repo.dir.path(), &["init", "-q", "--initial-branch=main"]);
    commit_all(repo.dir.path());
    let url = format!("file://{}", repo.path().replace('\\', "/"));
    assert!(store.add_repo(&url, true, None).await.is_err());
    assert_eq!(count(), 0);
    assert!(store.list_repos().unwrap().is_empty());
}

#[tokio::test]
async fn git_repo_is_removed_by_the_url_it_was_added_with() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        println!("skipping git_repo_is_removed_by_the_url_it_was_added_with: git is not on PATH");
        return;
    }
    let env = Env::new();
    let store = env.store();
    let repo = repo_with_t("http://unused");
    let bare = tempfile::tempdir().unwrap();
    git(repo.dir.path(), &["init", "-q", "--initial-branch=main"]);
    commit_all(repo.dir.path());
    let bare_path = bare.path().join("bare.git");
    git(
        repo.dir.path(),
        &["clone", "-q", "--bare", ".", bare_path.to_str().unwrap()],
    );
    let url = reqwest::Url::from_file_path(&bare_path)
        .unwrap()
        .to_string();
    store.add_repo(&url, true, None).await.unwrap();
    store.remove_repo(&url).unwrap();
    assert!(store.list_repos().unwrap().is_empty());
}

#[tokio::test]
async fn wrong_manifest_id_becomes_broken() {
    let env = Env::new();
    let store = env.store();
    let mut repo = Repo::new("R");
    repo.lib("util", &util("v1"))
        .source("t", 1, &plugin("alpha", "http://unused"), json!({}));
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    let sources = store.load_installed().unwrap();
    assert_eq!(sources[0].id().slug(), "t");
    let err = sources[0].search("x").await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "T: the plugin calls itself `alpha`, but its repo lists it as `t`"
    );
}

/// Runs a test-side git command with an identity and no signing, whatever the user's
/// config.
fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=hon", "-c", "user.email=hon@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn commit_all(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "publish"]);
}

#[tokio::test]
async fn git_repo_is_stored_by_url_and_cloned_fresh() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        println!("skipping git_repo_is_stored_by_url_and_cloned_fresh: git is not on PATH");
        return;
    }
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let mut repo = repo_with_t(&server.uri());
    git(repo.dir.path(), &["init", "-q", "--initial-branch=main"]);
    commit_all(repo.dir.path());

    let url = reqwest::Url::from_file_path(repo.dir.path())
        .unwrap()
        .to_string();
    let info = store.add_repo(&url, true, None).await.unwrap();
    assert_eq!(info.location, format!("git:{url}"));
    assert_eq!(env.db.plugin_repos().unwrap()[0].kind, "git");
    store.install("t").await.unwrap();
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v1"
    );

    // An update reads the new commit, not a stale checkout.
    repo.lib("util", &util("v2")).source(
        "t",
        2,
        &format!("--\n{}", plugin("t", &server.uri())),
        json!({}),
    );
    repo.publish();
    commit_all(repo.dir.path());
    assert_eq!(updated(&store, Some("t")).await, ["t"]);
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v2"
    );

    let checkouts = env.plugins.path().join("checkouts");
    assert_eq!(std::fs::read_dir(&checkouts).unwrap().count(), 1);
    store.remove_repo(&info.location).unwrap();
    assert_eq!(std::fs::read_dir(&checkouts).unwrap().count(), 0);
}

#[test]
fn installed_paths_come_from_ids_not_index_files() {
    let folder = Path::new("/p/3");
    assert_eq!(
        source_file(folder, "t").unwrap(),
        Path::new("/p/3/sources/t.lua")
    );
    assert!(source_file(folder, "../t").is_err());
    assert_eq!(lib_name("lib/util.lua"), Some("util"));
    assert!(lib_file(folder, "../x").is_err());
    assert_eq!(
        lib_file(folder, "util").unwrap(),
        Path::new("/p/3/lib/util.lua")
    );
    for bad in [
        "lib/../x.lua",
        "lib/a/b.lua",
        "lib/.lua",
        "x/util.lua",
        "lib/U.lua",
    ] {
        assert_eq!(lib_name(bad), None, "{bad}");
    }
}

fn saved(repo: &Repo, sources: &[&str]) -> SavedRepo {
    SavedRepo {
        name: repo.name.clone(),
        location: canonical_dir(repo.dir.path())
            .unwrap()
            .to_str()
            .unwrap()
            .to_string(),
        pubkey: repo.pubkey(),
        sources: sources.iter().map(|s| s.to_string()).collect(),
        settings: None,
    }
}

/// Restores `library`'s side of the database, as both apps do.
fn restored(env: &Env, library: &Library, mode: Mode, settings: Settings) {
    env.db
        .restore_library(library, mode, settings, &[])
        .unwrap()
        .commit()
        .unwrap();
}

#[tokio::test]
async fn a_backup_brings_the_settings_of_its_sources() {
    let mut repo = Repo::new("R");
    let api = json!({ "api": 2 });
    for id in ["t", "other"] {
        let code = with_settings(id, &["main", "backup"]);
        repo.source(id, 1, &code, api.clone());
    }
    repo.publish();
    let old = Env::new();
    let store = old.store();
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    store.install("other").await.unwrap();
    store.set_setting("t", "server", Some("backup")).unwrap();
    store.set_setting("t", "small", Some("on")).unwrap();
    let library = old.db.save_library().unwrap();
    assert!(library.has_settings());

    // On a hon without the sources: they come with their settings, once agreed to.
    let new = Env::new();
    let store = new.store();
    restored(&new, &library, Mode::Merge, Settings::No);
    let Wanted::Install { repo: wanted, .. } = store.wanted(&library.repos[0]).unwrap() else {
        panic!("it should ask for the repo");
    };
    let done = store.install_saved(&wanted).await;
    assert!(done.failed.is_empty(), "{done:?}");
    assert_eq!(new.db.save_library().unwrap().repos, library.repos);
    let found = store.load_source("t").unwrap().search("").await.unwrap();
    assert_eq!(found[0].title, "backup true");

    // On one that has them, set another way.
    let set = |id: &str| new.db.plugin_settings(id).unwrap();
    let mine = || {
        store.set_setting("t", "server", Some("main")).unwrap();
        store.set_setting("t", "small", None).unwrap();
        store.set_setting("other", "small", Some("on")).unwrap();
    };
    let theirs = HashMap::from([
        ("server".to_string(), "backup".to_string()),
        ("small".to_string(), "on".to_string()),
    ]);
    for settings in [Settings::IfUnset, Settings::No] {
        mine();
        restored(&new, &library, Mode::Merge, settings);
        assert_eq!(set("t")["server"], "main", "{settings:?}");
        assert_eq!((set("t").len(), set("other").len()), (1, 1));
    }
    for (mode, settings) in [
        (Mode::Merge, Settings::Yes),
        (Mode::Replace, Settings::IfUnset),
    ] {
        mine();
        restored(&new, &library, mode, settings);
        assert_eq!(set("t"), theirs, "{mode:?}");
        assert!(set("other").is_empty(), "as the backup has it");
    }
    // Where nothing is set, a merge takes the backup's unless told not to.
    for (settings, taken) in [(Settings::No, 0), (Settings::IfUnset, 2)] {
        store.set_setting("t", "server", None).unwrap();
        store.set_setting("t", "small", None).unwrap();
        restored(&new, &library, Mode::Merge, settings);
        assert_eq!(set("t").len(), taken, "{settings:?}");
    }

    // A backup from before settings says nothing about them, and one of another repo that
    // has a source by the same name isn't about this one.
    let mut before = library.clone();
    before.repos[0].settings = None;
    restored(&new, &before, Mode::Replace, Settings::Yes);
    assert_eq!(set("t"), theirs);
    let mut elsewhere = library.clone();
    elsewhere.repos[0].location = "https://elsewhere.invalid/index.json".into();
    elsewhere.repos[0].settings = Some(Default::default());
    restored(&new, &elsewhere, Mode::Replace, Settings::Yes);
    assert_eq!(set("t"), theirs);
}

#[tokio::test]
async fn a_backups_repo_installs_through_the_usual_checks() {
    let site = site().await;
    let repo = repo_with_t(&site.uri());
    let env = Env::new();
    let store = env.store();
    let wanted = saved(&repo, &["t", "gone"]);
    assert_eq!(
        store.wanted(&wanted).unwrap(),
        Wanted::Install {
            repo: wanted.clone(),
            new: true
        }
    );
    assert!(
        store.list_repos().unwrap().is_empty(),
        "asking adds nothing"
    );
    let done = store.install_saved(&wanted).await;
    assert_eq!(done.sources, ["t"]);
    assert_eq!(done.failed.len(), 1);
    assert_eq!(done.failed[0].0, "gone");
    assert_eq!(store.load_installed().unwrap().len(), 1);
    assert_eq!(
        store.wanted(&saved(&repo, &["t"])).unwrap(),
        Wanted::Nothing
    );
}

#[tokio::test]
async fn a_backup_cant_get_round_signatures_or_hashes() {
    let site = site().await;
    let repo = repo_with_t(&site.uri());
    let env = Env::new();
    let store = env.store();
    let other = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();

    let mut wrong_key = saved(&repo, &["t"]);
    wrong_key.pubkey = other.pk.to_base64();
    let done = store.install_saved(&wrong_key).await;
    assert!(
        done.sources.is_empty() && done.failed.len() == 1,
        "{done:?}"
    );
    assert!(store.list_repos().unwrap().is_empty());

    repo.write("sources/t.lua", b"return 'tampered'");
    let done = store.install_saved(&saved(&repo, &["t"])).await;
    assert!(
        done.sources.is_empty() && done.failed.len() == 1,
        "{done:?}"
    );
    assert!(store.load_installed().unwrap().is_empty());

    // The repo is here now, with its own key: the backup can't swap it.
    let refused = store.wanted(&wrong_key).unwrap();
    assert!(matches!(refused, Wanted::Unavailable(_)), "{refused:?}");
    store.install_saved(&wrong_key).await;
    assert_eq!(store.list_repos().unwrap()[0].pubkey, repo.pubkey());
}

#[test]
fn a_backups_repo_must_be_reachable_here() {
    let env = Env::new();
    let store = env.store();
    let key = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .unwrap()
        .pk;
    for location in [
        "/no/such/folder",
        "relative",
        "http://example.com/index.json",
        "git:ext::sh -c evil",
        "https://example.com/r",
    ] {
        let repo = SavedRepo {
            name: "R".into(),
            location: location.into(),
            pubkey: key.to_base64(),
            sources: Vec::new(),
            settings: None,
        };
        let wanted = store.wanted(&repo).unwrap();
        assert!(
            matches!(wanted, Wanted::Unavailable(_)),
            "{location}: {wanted:?}"
        );
    }
}

/// Plugin `t` for api 2 with a switch `small` and a choice `server` out of `servers`, whose
/// search returns one result titled by their values.
fn with_settings(id: &str, servers: &[&str]) -> String {
    let options: String = servers
        .iter()
        .map(|s| format!(r#"{{ id = "{s}", name = "{s}" }},"#))
        .collect();
    format!(
        r#"return {{
            id = "{id}", name = "{id}", lang = "en", api = 2,
            settings = {{
                {{ id = "server", type = "choice", name = "Server", options = {{ {options} }},
                  default = "{}" }},
                {{ id = "small", type = "switch", name = "Small", default = false }},
            }},
            search = function()
                local s = hon.settings
                return {{ {{ id = "a", url = "u", title = s.server .. " " .. tostring(s.small) }} }}
            end,
            chapters = function(manga) return {{}} end,
            pages = function(chapter) return {{}} end,
        }}"#,
        servers[0],
    )
}

#[tokio::test]
async fn settings_survive_updates_and_go_with_the_source() {
    let env = Env::new();
    let store = env.store();
    let mut repo = Repo::new("R");
    let api = json!({ "api": 2 });
    repo.source(
        "t",
        1,
        &with_settings("t", &["main", "backup"]),
        api.clone(),
    )
    .source(
        "other",
        1,
        &with_settings("other", &["main", "backup"]),
        api.clone(),
    );
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    store.install("other").await.unwrap();
    let title = async |id: &str| {
        let found = store.load_source(id).unwrap().search("").await.unwrap();
        found[0].title.clone()
    };
    assert_eq!(title("t").await, "main false");

    store.set_setting("t", "server", Some("backup")).unwrap();
    store.set_setting("t", "small", Some("on")).unwrap();
    assert_eq!(title("t").await, "backup true");
    assert_eq!(
        title("other").await,
        "main false",
        "another source's settings"
    );

    // An update that keeps the option keeps the choice.
    let v2 = with_settings("t", &["main", "third", "backup"]);
    repo.source("t", 2, &v2, api.clone()).publish();
    assert_eq!(updated(&store, None).await, ["t"]);
    assert_eq!(title("t").await, "backup true");

    // One that drops it falls back to the default, and one that brings it back finds it.
    let v3 = with_settings("t", &["third", "main"]);
    repo.source("t", 3, &v3, api.clone()).publish();
    updated(&store, None).await;
    assert_eq!(title("t").await, "third true");
    let values = store.settings("t").unwrap();
    assert_eq!(values[0].value.to_string(), "third");
    repo.source("t", 4, &v2, api.clone()).publish();
    updated(&store, None).await;
    assert_eq!(title("t").await, "backup true");

    store.set_setting("t", "server", None).unwrap();
    assert_eq!(title("t").await, "main true");

    store.remove("t").unwrap();
    assert!(env.db.plugin_settings("t").unwrap().is_empty());
    store.install("t").await.unwrap();
    assert_eq!(title("t").await, "main false");

    store.set_setting("other", "small", Some("on")).unwrap();
    store.remove_repo(repo.path()).unwrap();
    assert!(env.db.plugin_settings("other").unwrap().is_empty());
}

#[tokio::test]
async fn set_setting_takes_only_what_the_source_declares() {
    let env = Env::new();
    let store = env.store();
    let mut repo = Repo::new("R");
    repo.source(
        "t",
        1,
        &with_settings("t", &["main", "backup"]),
        json!({ "api": 2 }),
    )
    .source(
        "old",
        1,
        &plugin("old", "http://unused"),
        json!({ "libs": ["lib/util.lua"] }),
    )
    .lib("util", &util("v1"));
    repo.publish();
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    store.install("old").await.unwrap();
    let err = |id: &str, setting: &str, value: &str| {
        store
            .set_setting(id, setting, Some(value))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        err("t", "server", "x"),
        "`server` can be main, backup, not `x`"
    );
    assert_eq!(
        err("t", "small", "true"),
        "`small` can be on, off, not `true`"
    );
    assert_eq!(
        err("t", "sever", "x"),
        "t has no setting `sever`; it has server, small"
    );
    assert_eq!(err("old", "server", "x"), "old has no settings");
    assert_eq!(err("gone", "server", "x"), "gone is not installed");
    assert!(env.db.plugin_settings("t").unwrap().is_empty());
}

/// What an older hon does with a source that moved to an `api` it doesn't have, seen from
/// this one: the installed version stays and works.
#[tokio::test]
async fn a_source_that_needs_a_newer_hon_keeps_its_installed_version() {
    let server = site().await;
    let env = Env::new();
    let store = env.store();
    let mut repo = repo_with_t(&server.uri());
    store.add_repo(repo.path(), false, None).await.unwrap();
    store.install("t").await.unwrap();
    let extra = json!({ "api": API_VERSION + 1, "libs": ["lib/util.lua"] });
    repo.source("t", 2, "return { api = 99 }", extra).publish();
    assert!(updated(&store, None).await.is_empty());
    assert_eq!(status_of(&store, "t"), "needs a newer hon");
    assert_eq!(env.row("t").version, 1);
    assert_eq!(
        first_title(&store.load_installed().unwrap()).await.unwrap(),
        "v1"
    );
}
