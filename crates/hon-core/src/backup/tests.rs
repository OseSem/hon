use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::Path;

use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::*;

fn series(key: &str) -> SavedSeries {
    SavedSeries {
        key: key.into(),
        title: key.to_uppercase(),
        progress: vec![SavedProgress {
            chapter: "10.5".into(),
            read: true,
            last_page: Some(3),
            page_count: None,
            source: None,
            updated_at: 1_700_000_000,
        }],
        ..SavedSeries::default()
    }
}

fn contents(library: Library) -> Contents {
    Contents {
        manifest: Manifest::new(),
        library,
        files: BTreeMap::from([(CONFIG.to_string(), "format = \"cbz\"\n".to_string())]),
    }
}

fn library() -> Library {
    Library {
        series: vec![series("a"), series("b")],
        ..Library::default()
    }
}

/// Reads `bytes` as a backup file.
fn reading(bytes: &[u8]) -> anyhow::Result<Contents> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.zip");
    std::fs::write(&path, bytes).unwrap();
    read(&path)
}

fn error(bytes: &[u8]) -> String {
    format!("{:#}", reading(bytes).unwrap_err())
}

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn only_novels_have_volumes() {
    let with = |chapter: &str| {
        let mut s = series("a");
        s.progress[0].chapter = chapter.into();
        s
    };
    let mut saved = library();
    // The same title as a manga there.
    saved.novels = Some(vec![with("3:7")]);
    let read = reading(&encode(&contents(saved.clone())).unwrap()).unwrap();
    assert_eq!(read.library, saved);
    saved.novels = Some(vec![with("3:x")]);
    let e = error(&encode(&contents(saved.clone())).unwrap());
    assert!(e.contains("not a chapter number"), "{e}");
    saved.novels = Some(vec![with("1"), with("1")]);
    let e = error(&encode(&contents(saved.clone())).unwrap());
    assert!(e.contains("more than once"), "{e}");
    saved.novels = None;
    saved.series = vec![with("3:7")];
    let e = error(&encode(&contents(saved)).unwrap());
    assert!(e.contains("not a chapter number"), "{e}");
}

#[test]
fn a_backup_reads_back_as_it_was_written() {
    let saved = contents(library());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.zip");
    write(&path, &encode(&saved).unwrap(), false).unwrap();
    assert_eq!(read(&path).unwrap(), saved);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let e = write(&path, b"other", false).unwrap_err().to_string();
    assert!(e.ends_with("already exists"), "{e}");
    assert_eq!(read(&path).unwrap(), saved, "the one there is untouched");
    write(&path, b"other", true).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"other");
    let files = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(files, 1, "nothing left beside it");
    assert!(write(Path::new("/nowhere/b.zip"), b"x", false).is_err());
}

#[test]
fn any_damaged_byte_is_noticed_or_harmless() {
    let saved = contents(library());
    let bytes = encode(&saved).unwrap();
    for cut in [0, 10, bytes.len() / 2, bytes.len() - 1] {
        assert!(error(&bytes[..cut]).contains("damaged"), "cut at {cut}");
    }
    let mut noticed = 0;
    for i in 0..bytes.len() {
        let mut bad = bytes.clone();
        bad[i] ^= 0x55;
        match reading(&bad) {
            // Some bytes of a zip say nothing, like a file's date.
            Ok(read) => {
                assert_eq!(read.library, saved.library, "byte {i}");
                assert_eq!(read.manifest, saved.manifest, "byte {i}");
            }
            Err(_) => noticed += 1,
        }
    }
    assert!(noticed > bytes.len() / 2);
}

#[test]
fn other_files_arent_backups() {
    assert!(error(b"hello").contains("isn't a hon backup"));
    let comic = zip_of(&[("001.jpg", b"x")]);
    assert!(error(&comic).contains("isn't a hon backup"));
    let no_library = zip_of(&[(
        "manifest.json",
        br#"{"format":1,"hon":"0.3.0","created_at":1}"#,
    )]);
    assert!(error(&no_library).contains("it has no library.json"));
}

#[test]
fn a_newer_format_says_to_update_hon() {
    let newer = zip_of(&[
        (
            "manifest.json",
            br#"{"format":2,"hon":"9.1.0","made":{"other":"shape"}}"#,
        ),
        ("library.sqlite", b"?"),
    ]);
    let e = error(&newer);
    assert!(e.contains("made by a newer hon (9.1.0)"), "{e}");
    assert!(e.contains("update hon"), "{e}");
}

#[test]
fn fields_a_later_hon_adds_are_ignored() {
    let mut value = serde_json::to_value(library()).unwrap();
    value["series"][0]["rating"] = 9.into();
    let manifest = serde_json::to_vec(&Manifest::new()).unwrap();
    let bytes = zip_of(&[
        ("manifest.json", &manifest),
        ("library.json", &serde_json::to_vec(&value).unwrap()),
        ("../../evil", b"x"),
    ]);
    let read = reading(&bytes).unwrap();
    assert_eq!(read.library, library());
    assert!(read.files.is_empty());
}

/// `library.json` as hon wrote it before it had categories and source settings.
#[test]
fn a_backup_from_before_categories_still_reads() {
    let key = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .unwrap()
        .pk
        .to_base64();
    let library = format!(
        r#"{{
          "series": [{{ "key": "a", "title": "A", "added_at": 5,
            "progress": [{{ "chapter": "1", "read": true, "updated_at": 7 }}] }}],
          "repos": [{{ "name": "R", "location": "https://r/index.json", "pubkey": "{key}",
            "sources": ["alpha"] }}]
        }}"#
    );
    let bytes = zip_of(&[
        (
            "manifest.json",
            br#"{"format":1,"hon":"0.2.2","created_at":1}"#,
        ),
        ("library.json", library.as_bytes()),
    ]);
    let library = reading(&bytes).unwrap().library;
    assert_eq!(library.series[0].progress.len(), 1);
    assert!(library.series[0].categories.is_empty());
    assert_eq!(library.categories, None, "not the same as having none");
    assert_eq!(library.repos[0].sources, ["alpha"]);
    assert_eq!(library.repos[0].settings, None);
    assert!(!library.has_settings());
}

#[test]
fn categories_and_source_settings_are_checked() {
    let with = |names: &[&str], used: &str, new_series: SavedNewSeries| {
        let mut library = library();
        library.series[0].categories = vec![used.into()];
        library.categories = Some(SavedCategories {
            names: names.iter().map(|n| n.to_string()).collect(),
            new_series,
        });
        encode(&contents(library)).unwrap()
    };
    let to = |name: &str| SavedNewSeries::Category(name.into());

    let odd = with(
        &[" To\u{1b}  read", "TO READ", "Émile"],
        "to read",
        to("ÉMILE"),
    );
    let library = reading(&odd).unwrap().library;
    let categories = library.categories.unwrap();
    assert_eq!(categories.names, ["To read", "Émile"]);
    assert_eq!(categories.new_series, to("Émile"));
    assert_eq!(library.series[0].categories, ["To read"]);

    for (bytes, why) in [
        (with(&["A", " \u{7}"], "A", to("A")), "has no name"),
        (with(&["A"], "B", to("A")), "no category \"B\""),
        (with(&["A"], "A", to("C")), "no category \"C\""),
    ] {
        let e = error(&bytes);
        assert!(e.contains("damaged") && e.contains(why), "{e}");
    }

    let key = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .unwrap()
        .pk
        .to_base64();
    let set = |source: &str, setting: &str, value: &str| {
        let mut library = self::library();
        let settings = BTreeMap::from([(setting.to_string(), value.to_string())]);
        library.repos = vec![SavedRepo {
            name: "R".into(),
            location: "https://r/index.json".into(),
            pubkey: key.clone(),
            sources: vec!["alpha".into()],
            settings: Some(BTreeMap::from([(source.to_string(), settings)])),
        }];
        encode(&contents(library)).unwrap()
    };
    assert!(
        reading(&set("alpha", "server", "eu-1"))
            .unwrap()
            .library
            .has_settings()
    );
    for (bytes, why) in [
        (set("beta", "server", "eu-1"), "isn't one of its sources"),
        (set("alpha", "Server", "eu-1"), "is invalid"),
        (set("alpha", "server", "my password"), "is invalid"),
        (set("alpha", "server", &"x".repeat(65)), "is invalid"),
    ] {
        let e = error(&bytes);
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn whats_in_the_library_is_checked() {
    let fails = |change: fn(&mut Library), why: &str| {
        let mut library = library();
        change(&mut library);
        let e = error(&encode(&contents(library)).unwrap());
        assert!(e.contains("damaged") && e.contains(why), "{e}");
    };
    fails(
        |l| l.series[0].progress[0].chapter = "-1".into(),
        "chapter number",
    );
    fails(|l| l.series[1].aliases = vec!["a".into()], "more than once");
    let repo = |location: &str, key: &str, source: &str| SavedRepo {
        name: "R".into(),
        location: location.into(),
        pubkey: key.into(),
        sources: vec![source.into()],
        settings: None,
    };
    let key = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .unwrap()
        .pk
        .to_base64();
    for (bad, why) in [
        (repo("https://r/index.json", "nope", "x"), "signing key"),
        (repo("https://r/\u{1b}[2J", &key, "x"), "invalid address"),
        (repo("https://r/index.json", &key, "../x"), "source id"),
    ] {
        let mut library = library();
        library.repos = vec![bad];
        let e = error(&encode(&contents(library)).unwrap());
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn times_ahead_and_unprintable_titles_are_put_right() {
    let mut library = library();
    library.series[0].title = "A\u{1b}[2J".into();
    library.series[0].progress[0].updated_at = i64::MAX;
    library.series[0].added_at = Some(-5);
    let read = reading(&encode(&contents(library)).unwrap()).unwrap();
    let s = &read.library.series[0];
    assert_eq!(s.title, "A [2J");
    assert_eq!(s.added_at, Some(0));
    assert!(s.progress[0].updated_at <= now());
}
