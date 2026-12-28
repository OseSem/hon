use std::io::Cursor;
use std::path::Path;
use std::process::{Command, Output};

use hon_core::db::Db;
use hon_core::plugins::repo::canonical_dir;
use hon_core::plugins::runtime::sha256_hex;
use minisign::KeyPair;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NO_SOURCES: &str =
    "error: No sources installed. Add a source repo with `hon repo add <url>`.\n";

fn hon(args: &[&str]) -> (tempfile::TempDir, Output) {
    let home = tempfile::tempdir().unwrap();
    let output = hon_in(home.path(), args);
    (home, output)
}

/// Runs hon with `HON_HOME=home`.
fn hon_in(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hon"))
        .args(args)
        .env("HON_HOME", home)
        .output()
        .unwrap()
}

/// hon in `home`, which must succeed; its stdout.
fn ok(home: &Path, args: &[&str]) -> String {
    let out = hon_in(home, args);
    assert!(
        out.status.success(),
        "hon {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

/// A local-folder repo, signed with its own key on every `publish`.
struct Repo {
    dir: TempDir,
    /// The folder's canonical path, which hon stores and prints.
    path: String,
    kp: KeyPair,
    sources: Vec<Value>,
    libs: Vec<Value>,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let path = canonical_dir(dir.path()).unwrap();
        Repo {
            path: path.to_str().unwrap().to_string(),
            dir,
            kp: KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap(),
            sources: Vec::new(),
            libs: Vec::new(),
        }
    }

    fn path(&self) -> &str {
        &self.path
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Writes `sources/<id>.lua` and lists it (replacing an earlier entry for `id`).
    fn source(&mut self, id: &str, code: &str, extra: Value) -> &mut Repo {
        let file = format!("sources/{id}.lua");
        self.write(&file, code.as_bytes());
        let mut entry = json!({
            "id": id, "name": id.to_uppercase(), "version": 1, "lang": "en",
            "nsfw": false, "api": 1, "file": file, "sha256": sha256_hex(code.as_bytes()),
            "libs": ["lib/util.lua"],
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

    /// Writes `index.json` signed with the repo's key, and `key.pub`.
    fn publish(&self) {
        let index = json!({
            "name": "Test sources", "api": 1, "sources": self.sources, "libs": self.libs,
        });
        self.write("index.json", &serde_json::to_vec_pretty(&index).unwrap());
        self.sign();
    }

    /// Signs the `index.json` that's there and writes `key.pub`.
    fn sign(&self) {
        let bytes = std::fs::read(self.dir.path().join("index.json")).unwrap();
        let sig = minisign::sign(
            Some(&self.kp.pk),
            &self.kp.sk,
            Cursor::new(&bytes),
            None,
            None,
        )
        .unwrap()
        .to_string();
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

/// Plugin `id`: its search returns one result whose id is the site's `/search` body and whose
/// title comes from lib `util`; one chapter; one page.
fn plugin(id: &str, base: &str) -> String {
    format!(
        r#"local util = require("util")
        return {{
            id = "{id}", name = "{upper}", lang = "en", api = 1, requests_per_second = 50,
            search = function(query)
                log.debug("searching " .. query)
                local body = http.get("{base}/search").body
                return {{ {{ id = body, title = util.title(), url = "{base}/m" }} }}
            end,
            chapters = function(manga)
                return {{ {{ id = manga.id .. "-c1", number = 1, title = "One" }} }}
            end,
            pages = function(chapter) return {{ "{base}/" .. chapter.id .. ".jpg" }} end,
        }}"#,
        upper = id.to_uppercase(),
    )
}

const UTIL: &str = r#"return { title = function() return "Solo Leveling" end }"#;

/// Sets source `id`'s version in the one repo's stored index, leaving what's installed.
fn set_stored_version(home: &Path, id: &str, version: u32) {
    let db = Db::open(&home.join("hon.db")).unwrap();
    let repo = db.plugin_repos().unwrap().remove(0);
    let mut index: Value = serde_json::from_str(&repo.index_json).unwrap();
    for source in index["sources"].as_array_mut().unwrap() {
        if source["id"] == id {
            source["version"] = json!(version);
        }
    }
    let rows = db.plugin_sources().unwrap();
    let libs: Vec<(String, String)> = db.plugin_libs(repo.id).unwrap().into_iter().collect();
    db.sync_plugin_repo(repo.id, &repo.name, &index.to_string(), &rows, &libs)
        .unwrap();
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

#[test]
fn help_lists_commands() {
    let (_home, out) = hon(&["--help"]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let commands: Vec<&str> = stdout
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    for cmd in ["search", "download", "read", "repo", "source"] {
        assert!(commands.contains(&cmd), "{cmd} missing from:\n{stdout}");
    }
    assert!(!commands.contains(&"man"), "{stdout}");
}

#[test]
fn no_sources_says_how_to_add_one() {
    for args in [
        &["search", "x"][..],
        &["download", "x", "1"],
        &["download", "x", "1", "--source", "foo"],
        &["read", "x"],
        &["read", "x", "3", "--source", "foo"],
    ] {
        let (_home, out) = hon(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(stderr(&out), NO_SOURCES, "{args:?}");
    }
}

/// A 0.1.0 install has a download folder, which makes a Local source, but no plugins.
#[test]
fn upgrade_from_0_1_without_sources_says_how_to_add_one() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("downloads")).unwrap();
    for args in [
        &["download", "x", "1"][..],
        &["download", "x", "1", "--source", "foo"],
        &["read", "x", "3", "--source", "foo"],
    ] {
        let out = hon_in(home.path(), args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(stderr(&out), NO_SOURCES, "{args:?}");
    }
    let out = hon_in(home.path(), &["search", "x"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!("error: no results for \"x\" on disk. {}", &NO_SOURCES[7..])
    );
}

#[test]
fn interactive_mode_needs_a_terminal() {
    let (_home, out) = hon(&[]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        "error: hon needs an interactive terminal (try `hon search`)\n"
    );
}

#[test]
fn bad_config_reports_cause() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), "colour = \"red\"\n").unwrap();
    let out = hon_in(home.path(), &["search", "x"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = stderr(&out);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(stderr.contains("colour"), "{stderr}");
}

#[test]
fn man_page_is_current() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../man/hon.1");
    // The crates.io package has no man/ folder.
    let Ok(committed) = std::fs::read(path) else {
        return;
    };
    assert!(
        committed == hon::cli::man_page(),
        "man/hon.1 is out of date; run `cargo run -- man > man/hon.1`"
    );
}

#[test]
fn repo_add_list_remove() {
    let home = tempfile::tempdir().unwrap();
    let mut repo = Repo::new();
    repo.lib("util", UTIL)
        .source("alpha", &plugin("alpha", "http://127.0.0.1:9"), json!({}));
    repo.publish();

    let added = ok(home.path(), &["repo", "add", repo.path()]);
    assert_eq!(
        added,
        format!(
            "Added Test sources ({})\nSigning key: {}\n",
            repo.path(),
            repo.pubkey()
        )
    );
    let again = hon_in(home.path(), &["repo", "add", repo.path()]);
    assert!(!again.status.success());
    assert!(
        stderr(&again).contains("already added"),
        "{}",
        stderr(&again)
    );

    let listed = ok(home.path(), &["repo", "list"]);
    assert_eq!(listed, format!("Test sources  {}\n", repo.path()));

    ok(home.path(), &["repo", "remove", "Test sources"]);
    assert_eq!(
        ok(home.path(), &["repo", "list"]),
        "no source repos added\n"
    );
    let gone = hon_in(home.path(), &["repo", "remove", "Test sources"]);
    assert!(!gone.status.success());
    assert!(
        stderr(&gone).contains("no repo is named"),
        "{}",
        stderr(&gone)
    );
}

#[test]
fn repo_add_with_wrong_key_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let mut repo = Repo::new();
    repo.lib("util", UTIL)
        .source("alpha", &plugin("alpha", "http://127.0.0.1:9"), json!({}));
    repo.publish();
    let other = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let out = hon_in(
        home.path(),
        &["repo", "add", repo.path(), "--key", &other.pk.to_base64()],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("doesn't match"), "{}", stderr(&out));
}

#[tokio::test(flavor = "multi_thread")]
async fn source_install_then_search_uses_it() {
    let server = site().await;
    let home = tempfile::tempdir().unwrap();
    let mut repo = Repo::new();
    repo.lib("util", UTIL)
        .source("alpha", &plugin("alpha", &server.uri()), json!({}));
    repo.publish();
    let no_repos = hon_in(home.path(), &["source", "install", "alpha"]);
    assert!(!no_repos.status.success());
    assert_eq!(
        stderr(&no_repos),
        "error: no source repos added; add one with `hon repo add <url>`\n"
    );
    ok(home.path(), &["repo", "add", repo.path()]);

    let missing = hon_in(home.path(), &["source", "install", "zeta"]);
    assert!(!missing.status.success());
    assert_eq!(
        stderr(&missing),
        "error: no added repo offers `zeta`; run `hon source update` to refresh the repo lists\n"
    );

    assert_eq!(
        ok(home.path(), &["source", "install", "alpha"]),
        "Installed alpha\n"
    );
    let found = ok(home.path(), &["search", "solo"]);
    assert!(found.starts_with("Solo Leveling\n  ALPHA "), "{found}");
    assert!(found.contains("1 ch   latest 1"), "{found}");

    let unknown = hon_in(home.path(), &["download", "x", "1", "--source", "foo"]);
    assert!(!unknown.status.success());
    assert!(
        stderr(&unknown).contains("unknown source \"foo\"; installed: alpha"),
        "{}",
        stderr(&unknown)
    );

    assert_eq!(
        ok(home.path(), &["source", "remove", "alpha"]),
        "Removed alpha\n"
    );
    let out = hon_in(home.path(), &["search", "solo"]);
    assert_eq!(stderr(&out), NO_SOURCES);
}

#[test]
fn source_list_statuses() {
    let home = tempfile::tempdir().unwrap();
    let base = "http://127.0.0.1:9";
    let mut repo = Repo::new();
    repo.lib("util", UTIL)
        .source("alpha", &plugin("alpha", base), json!({}))
        .source("beta", &plugin("beta", base), json!({ "version": 3 }))
        .source("gamma", &plugin("gamma", base), json!({ "api": 99 }))
        .source("delta", &plugin("delta", base), json!({ "lang": "ja" }))
        .source("epsilon", &plugin("epsilon", base), json!({ "nsfw": true }));
    repo.publish();
    ok(home.path(), &["repo", "add", repo.path()]);
    ok(home.path(), &["source", "install", "alpha"]);
    let refused = hon_in(home.path(), &["source", "install", "gamma"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("can't install gamma: needs a newer hon"),
        "{}",
        stderr(&refused)
    );

    assert_eq!(
        ok(home.path(), &["source", "list"]),
        "alpha  ALPHA  en  v1  Test sources  installed\n\
         beta   BETA   en  v3  Test sources  available\n\
         delta  DELTA  ja  v1  Test sources  language not supported yet\n\
         gamma  GAMMA  en  v1  Test sources  needs a newer hon\n"
    );
    let with_nsfw = ok(home.path(), &["source", "list", "--nsfw"]);
    assert!(
        with_nsfw.contains("epsilon  EPSILON  en  v1  Test sources  available\n"),
        "{with_nsfw}"
    );

    assert_eq!(
        ok(home.path(), &["source", "update"]),
        "everything is up to date\n"
    );
    repo.source("alpha", &plugin("alpha", base), json!({ "version": 2 }));
    repo.publish();
    assert_eq!(ok(home.path(), &["source", "update"]), "updated alpha\n");

    // A stored index newer than what's installed, as if a sync recorded it without
    // installing it.
    set_stored_version(home.path(), "alpha", 3);
    let listed = ok(home.path(), &["source", "list"]);
    assert_eq!(
        listed.lines().next(),
        Some("alpha  ALPHA  en  v2 → v3  Test sources  update available"),
        "{listed}"
    );

    repo.drop_source("alpha");
    repo.publish();
    ok(home.path(), &["source", "update", "alpha"]);
    let listed = ok(home.path(), &["source", "list"]);
    assert!(
        listed.starts_with("alpha  ALPHA  en  v2  Test sources  removed from repo\n"),
        "{listed}"
    );

    std::fs::remove_file(repo.dir.path().join("index.json")).unwrap();
    let failed = hon_in(home.path(), &["source", "update"]);
    assert!(!failed.status.success());
    let err = stderr(&failed);
    assert!(
        err.starts_with(&format!("warning: {}: ", repo.path())),
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn source_test_runs_file_without_installing() {
    let server = site().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("sources")).unwrap();
    std::fs::create_dir_all(dir.path().join("lib")).unwrap();
    std::fs::write(dir.path().join("lib/util.lua"), UTIL).unwrap();
    let file = dir.path().join("sources/alpha.lua");
    std::fs::write(&file, plugin("alpha", &server.uri())).unwrap();
    let file = file.to_str().unwrap();
    let home = tempfile::tempdir().unwrap();

    let out = hon_in(home.path(), &["source", "test", file, "--search", "solo"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        String::from_utf8(out.stdout.clone()).unwrap(),
        format!("m1  Solo Leveling  {}/m\n", server.uri())
    );
    assert_eq!(stderr(&out), "alpha: searching solo\n");

    assert_eq!(
        ok(home.path(), &["source", "test", file, "--chapters", "m1"]),
        "1  m1-c1  One\n"
    );
    assert_eq!(
        ok(home.path(), &["source", "test", file, "--pages", "m1-c1"]),
        format!("{}/m1-c1.jpg\n", server.uri())
    );
    assert_eq!(
        ok(home.path(), &["source", "list"]),
        "no sources available; add a repo with `hon repo add <url>`\n",
        "nothing installed"
    );

    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("util.lua"), UTIL).unwrap();
    let lone = elsewhere.path().join("alpha.lua");
    std::fs::write(&lone, plugin("alpha", &server.uri())).unwrap();
    let lone = lone.to_str().unwrap();
    let lib_dir = elsewhere.path().to_str().unwrap();
    let args = [
        "source",
        "test",
        lone,
        "--lib-dir",
        lib_dir,
        "--search",
        "x",
    ];
    assert!(ok(home.path(), &args).starts_with("m1  "));

    let broken = dir.path().join("sources/broken.lua");
    std::fs::write(&broken, "return {").unwrap();
    let out = hon_in(
        home.path(),
        &["source", "test", broken.to_str().unwrap(), "--search", "x"],
    );
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.starts_with("error: broken.lua: "), "{err}");
    assert!(err.contains("Expected"), "{err}");

    let no_mode = hon_in(home.path(), &["source", "test", file]);
    assert!(!no_mode.status.success());
}

/// A plugin for api 2 with a list, `popular`, and two settings.
const BROWSING: &str = r#"return {
    id = "harbor", name = "Harbor", lang = "en", api = 2,
    lists = { { id = "popular", name = "Popular" } },
    settings = {
        { id = "server", type = "choice", name = "Image server", default = "main",
          options = { { id = "main", name = "Main" }, { id = "backup", name = "Backup" } } },
        { id = "small", type = "switch", name = "Smaller images", default = false },
    },
    browse = function(list, from)
        if from == "end" then return { results = {} } end
        local page = from or 1
        local base = "https://example.com/" .. page
        return {
            results = {
                { id = "a" .. page, title = "Blue Harbor", url = base, cover = base .. ".jpg" },
                { id = "b" .. page, title = "Salt", url = base },
            },
            next = page == 1 and 2 or "end",
        }
    end,
    search = function() return {} end,
    chapters = function() return {} end,
    pages = function()
        return { "https://" .. hon.settings.server .. ".example.com/" .. tostring(hon.settings.small) }
    end,
}"#;

#[test]
fn source_test_browses_and_takes_settings() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("harbor.lua");
    std::fs::write(&file, BROWSING).unwrap();
    let file = file.to_str().unwrap();
    let test = |args: &[&str]| {
        let all: Vec<&str> = ["source", "test", file]
            .iter()
            .chain(args)
            .copied()
            .collect();
        hon_in(home.path(), &all)
    };
    let printed = |args: &[&str]| {
        let out = test(args);
        assert!(out.status.success(), "{}", stderr(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(
        printed(&["--browse", "popular"]),
        "a1  Blue Harbor  https://example.com/1  https://example.com/1.jpg\n\
         b1  Salt  https://example.com/1\nnext: 2\n"
    );
    assert!(printed(&["--browse", "popular", "--from", "2"]).ends_with("\nnext: end\n"));
    assert_eq!(
        printed(&["--browse", "popular", "--from", "end"]),
        "end of the list\n"
    );
    assert_eq!(
        printed(&["--pages", "c"]),
        "https://main.example.com/false\n"
    );
    assert_eq!(
        printed(&[
            "--pages",
            "c",
            "--set",
            "server=backup",
            "--set",
            "small=on"
        ]),
        "https://backup.example.com/true\n"
    );
    for (args, expected) in [
        (
            &["--browse", "latest"][..],
            "no list `latest`; it has popular",
        ),
        (
            &["--pages", "c", "--set", "server=x"],
            "`server` can be main, backup, not `x`",
        ),
        (
            &["--pages", "c", "--set", "sever=x"],
            "declares no setting `sever`",
        ),
        (&["--pages", "c", "--set", "server"], "isn't SETTING=VALUE"),
        (&["--pages", "c", "--from", "2"], "--from"),
    ] {
        let out = test(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            stderr(&out).contains(expected),
            "{args:?}: {}",
            stderr(&out)
        );
    }

    let old = home.path().join("old.lua");
    std::fs::write(&old, BROWSING.replace("api = 2", "api = 1")).unwrap();
    let old = old.to_str().unwrap();
    let out = hon_in(home.path(), &["source", "test", old, "--browse", "popular"]);
    assert!(stderr(&out).contains("need `api = 2`"), "{}", stderr(&out));
}

#[test]
fn source_settings_are_shown_changed_and_reset() {
    let home = tempfile::tempdir().unwrap();
    let mut repo = Repo::new();
    repo.lib("util", UTIL)
        .source("harbor", BROWSING, json!({ "api": 2 }));
    repo.publish();
    ok(home.path(), &["repo", "add", repo.path()]);
    ok(home.path(), &["source", "install", "harbor"]);
    let settings = |args: &[&str]| {
        let all: Vec<&str> = ["source", "settings", "harbor"]
            .iter()
            .chain(args)
            .copied()
            .collect();
        hon_in(home.path(), &all)
    };
    let shown = |args: &[&str]| String::from_utf8(settings(args).stdout).unwrap();
    assert_eq!(
        shown(&[]),
        "server  main  Image server (main, backup)\nsmall   off   Smaller images (on, off)\n"
    );
    assert_eq!(shown(&["server", "backup"]), "server is now backup\n");
    assert!(shown(&[]).starts_with("server  backup  "));
    assert_eq!(shown(&["server", "--reset"]), "server is now main\n");
    assert!(shown(&[]).starts_with("server  main  "));
    for bad in [
        &["server", "x"][..],
        &["server"],
        &["--reset"],
        &["server", "main", "--reset"],
    ] {
        assert!(!settings(bad).status.success(), "{bad:?}");
    }
}

#[test]
fn a_novel_plugin_can_be_tried_indexed_and_installed() {
    let home = tempfile::tempdir().unwrap();
    let repo = Repo::new();
    let novel = r#"return {
        id = "novel", name = "Novel", lang = "en", api = 3, kind = "novel",
        search = function() return { { id = "t", title = "The Tale", url = "https://x.test/t" } } end,
        chapters = function()
            return { { id = "a", volume = 1, title = "Prologue" }, { id = "b", volume = 1, number = 1 } }
        end,
        text = function(chapter)
            return "<h1>" .. chapter.id .. "</h1><p>One<br>two</p><hr>"
                .. "<img src='//x.test/1.png' alt='Map'>"
        end,
    }"#;
    repo.write("sources/novel.lua", novel.as_bytes());
    let file = repo.dir.path().join("sources/novel.lua");
    let test = |call: &str| {
        ok(
            home.path(),
            &["source", "test", file.to_str().unwrap(), call, "a"],
        )
    };
    assert_eq!(test("--chapters"), "1:0  a  Prologue\n1:1  b\n");
    assert_eq!(
        test("--text"),
        "# a\n\nOne\ntwo\n\n---\n\n![Map](https://x.test/1.png)\n\n"
    );

    ok(home.path(), &["source", "index", repo.path()]);
    let index = std::fs::read(repo.dir.path().join("index.json")).unwrap();
    let index: Value = serde_json::from_slice(&index).unwrap();
    assert_eq!(index["sources"][0]["kind"], "novel");
    repo.sign();
    ok(home.path(), &["repo", "add", repo.path()]);
    ok(home.path(), &["source", "install", "novel"]);
    let listed = ok(home.path(), &["source", "list"]);
    assert!(listed.contains("Novel (novels)"), "{listed}");
    let found = ok(home.path(), &["search", "tale"]);
    assert!(found.contains("The Tale"), "{found}");
}

#[test]
fn source_index_writes_hashes() {
    let home = tempfile::tempdir().unwrap();
    let repo = Repo::new();
    let alpha = plugin("alpha", "http://127.0.0.1:9");
    let beta = r#"return {
        id = "beta", name = "Beta", lang = "en", api = 1, version = 4, nsfw = true,
        search = function() return {} end,
        chapters = function() return {} end,
        pages = function() return {} end,
    }"#;
    repo.write("sources/alpha.lua", alpha.as_bytes());
    repo.write("sources/beta.lua", beta.as_bytes());
    repo.write("sources/notes.txt", b"not a plugin");
    repo.write("lib/util.lua", UTIL.as_bytes());
    repo.write("lib/unused.lua", b"return {}");
    repo.write("lib/Not-A-Module.lua", b"return {}");

    let out = ok(home.path(), &["source", "index", repo.path()]);
    let index_path = Path::new(repo.path()).join("index.json");
    let shown = index_path.display().to_string();
    let mut lines = out.lines();
    assert_eq!(lines.next(), Some(shown.as_str()));
    assert_eq!(
        lines.next(),
        Some(format!("sign it: minisign -Sm {shown}").as_str())
    );
    assert_eq!(
        lines.next(),
        Some(
            "note: a source's libs are the modules its file requires at the top level; \
             require libs at the top of the file, not inside functions"
        )
    );
    assert_eq!(lines.next(), None);

    let index: Value = serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
    let name = repo.dir.path().file_name().unwrap().to_str().unwrap();
    assert_eq!(
        index,
        json!({
            "name": name,
            "api": 1,
            "sources": [
                {
                    "id": "alpha", "name": "ALPHA", "version": 1, "lang": "en", "nsfw": false,
                    "api": 1, "file": "sources/alpha.lua",
                    "sha256": sha256_hex(alpha.as_bytes()), "libs": ["lib/util.lua"],
                },
                {
                    "id": "beta", "name": "Beta", "version": 4, "lang": "en", "nsfw": true,
                    "api": 1, "file": "sources/beta.lua",
                    "sha256": sha256_hex(beta.as_bytes()), "libs": [],
                },
            ],
            "libs": [
                { "file": "lib/unused.lua", "sha256": sha256_hex(b"return {}") },
                { "file": "lib/util.lua", "sha256": sha256_hex(UTIL.as_bytes()) },
            ],
        })
    );

    // A second run keeps the name the index has.
    let mut renamed = index.clone();
    renamed["name"] = json!("My sources");
    std::fs::write(&index_path, serde_json::to_vec(&renamed).unwrap()).unwrap();
    ok(home.path(), &["source", "index", repo.path()]);
    let again: Value = serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
    assert_eq!(again["name"], "My sources");

    // Signed, it's a repo hon installs from.
    repo.sign();
    ok(home.path(), &["repo", "add", repo.path()]);
    ok(home.path(), &["source", "install", "alpha"]);
}

/// Runs `hon restore` in `home`, answering every question with `answer`. Returns what it
/// printed and the questions.
async fn restore_asking(
    home: &Path,
    file: &Path,
    replace: bool,
    answer: bool,
) -> (String, Vec<String>) {
    use hon::commands::backup::{Options, restore};
    let mut asked = Vec::new();
    let mut ask = |question: &str| {
        asked.push(question.to_string());
        Ok(Some(answer))
    };
    let options = Options {
        replace,
        settings: false,
        yes: false,
    };
    let mut out = Vec::new();
    let paths = hon::config::Paths::under(home);
    restore(&paths, file, options, &mut ask, &mut out)
        .await
        .unwrap();
    (String::from_utf8(out).unwrap(), asked)
}

#[tokio::test]
async fn backup_and_restore_on_another_machine() {
    let site = site().await;
    let mut repo = Repo::new();
    repo.lib("util", UTIL)
        .source("alpha", &plugin("alpha", &site.uri()), json!({}));
    repo.publish();
    let old = tempfile::tempdir().unwrap();
    ok(old.path(), &["repo", "add", repo.path()]);
    ok(old.path(), &["source", "install", "alpha"]);
    let db = Db::open(&old.path().join("hon.db")).unwrap();
    let series = db
        .series(&["solo leveling".into()], "Solo Leveling")
        .unwrap();
    db.add_to_library(series.id).unwrap();
    db.set_link(series.id, "anilist", "8", Some(1), None)
        .unwrap();
    std::fs::write(old.path().join("config.toml"), "viewer = \"evil\"\n").unwrap();

    let file = old.path().join("b.zip");
    let arg = file.to_str().unwrap();
    let saved = ok(old.path(), &["backup", arg]);
    assert!(saved.starts_with("Saved 1 series, 1 source to "), "{saved}");
    let again = hon_in(old.path(), &["backup", arg]);
    assert!(stderr(&again).contains("already exists"));
    for _ in 0..2 {
        ok(old.path(), &["backup", old.path().to_str().unwrap()]);
    }
    let dated = std::fs::read_dir(old.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("hon-backup-"))
        .count();
    assert_eq!(dated, 2);

    // With nobody to ask, the repo and the viewer command stay out, --yes or not.
    let new = tempfile::tempdir().unwrap();
    let said = ok(new.path(), &["restore", arg, "--yes"]);
    assert!(
        said.contains("Left out: the viewer command \"evil\""),
        "{said}"
    );
    assert!(
        said.contains("Left out: the source repo Test sources"),
        "{said}"
    );
    assert!(said.contains("AniList hears"), "{said}");
    assert_eq!(ok(new.path(), &["repo", "list"]), "no source repos added\n");
    let db = Db::open(&new.path().join("hon.db")).unwrap();
    assert_eq!(db.library_series().unwrap().len(), 1);

    // Asked and refused, then agreed to.
    let (said, asked) = restore_asking(new.path(), &file, false, false).await;
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[1].contains(&repo.pubkey()) && asked[1].contains(repo.path()));
    assert!(said.contains("Left out: the source repo"), "{said}");
    let (said, _) = restore_asking(new.path(), &file, false, true).await;
    assert!(said.contains("Installed alpha"), "{said}");
    assert!(ok(new.path(), &["search", "solo"]).contains("Solo Leveling"));
    let (_, asked) = restore_asking(new.path(), &file, false, true).await;
    assert!(asked.is_empty(), "it's all here: {asked:?}");
}

#[tokio::test]
async fn replacing_asks_first_and_other_hons_must_be_closed() {
    let home = tempfile::tempdir().unwrap();
    let db = Db::open(&home.path().join("hon.db")).unwrap();
    let file = home.path().join("b.zip");
    let arg = file.to_str().unwrap();
    ok(home.path(), &["backup", arg]);
    let later = db.series(&["later".into()], "Later").unwrap();
    db.add_to_library(later.id).unwrap();
    let count = || db.library_series().unwrap().len();

    let out = hon_in(home.path(), &["restore", arg, "--replace"]);
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
    let (said, _) = restore_asking(home.path(), &file, true, false).await;
    assert!(said.contains("Nothing changed"));
    assert_eq!(count(), 1);

    let paths = hon::config::Paths::under(home.path());
    let open = hon::backup::InUse::mark(&paths).unwrap();
    let out = hon_in(home.path(), &["restore", arg, "--replace", "--yes"]);
    assert!(stderr(&out).contains("another hon is open"));
    ok(home.path(), &["backup", home.path().to_str().unwrap()]);
    drop(open);
    ok(home.path(), &["restore", arg, "--replace", "--yes"]);
    assert_eq!(count(), 0);
}
