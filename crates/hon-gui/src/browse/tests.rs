use std::cell::RefCell;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use hon::commands::Ctx;
use hon::config::{Config, Paths};
use hon_core::db::Db;
use hon_core::local::LocalSource;
use hon_core::plugins::runtime::sha256_hex;
use hon_core::plugins::store::Store;
use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::covers::Covers;
use crate::snapshots::Harness;
use crate::{Message, Pref, Screen, Size, Started, settings, sources};

const HARBOR: &str = include_str!("harbor.lua");
/// A plugin from before lists and settings.
const LANTERN: &str = r#"return {
    id = "lantern", name = "Lantern", lang = "en", api = 1, version = 1,
    search = function() return {} end,
    chapters = function() return {} end,
    pages = function() return {} end,
}"#;
const PER_PAGE: usize = 30;
const PAGES: usize = 3;

/// A made-up site, served from this computer.
struct Site {
    base: String,
    asked: Arc<Mutex<Vec<String>>>,
    /// Answers every page after the first with an error.
    down: Arc<AtomicBool>,
}

impl Site {
    fn open() -> Site {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = Site {
            base: format!("http://{}", listener.local_addr().unwrap()),
            asked: Arc::default(),
            down: Arc::default(),
        };
        let (asked, down) = (site.asked.clone(), site.down.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (asked, down) = (asked.clone(), down.clone());
                std::thread::spawn(move || answer(stream, &asked, &down));
            }
        });
        site
    }

    /// The pages of lists asked for since the last call.
    fn lists(&self) -> Vec<String> {
        let mut asked = self.asked.lock().unwrap();
        let (covers, lists) = asked.drain(..).partition(|p| p.starts_with("/cover/"));
        *asked = covers;
        lists
    }

    fn covers(&self) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|p| p.starts_with("/cover/")).count()
    }
}

fn answer(mut stream: TcpStream, asked: &Mutex<Vec<String>>, down: &AtomicBool) {
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let Some(Ok(first)) = lines.next() else {
        return;
    };
    for line in lines.by_ref() {
        if line.is_ok_and(|l| l.is_empty()) {
            break;
        }
    }
    let path = first.split(' ').nth(1).unwrap_or("/").to_string();
    asked.lock().unwrap().push(path.clone());
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let (status, body) = match parts[..] {
        ["cover", "bad"] => (200, b"not an image".to_vec()),
        ["cover", n] => (200, art(n.parse().unwrap())),
        [_, _, n] if n != "1" && down.load(Ordering::Relaxed) => (500, b"down".to_vec()),
        [_, "finished", _] => (200, json!({ "results": [] }).to_string().into_bytes()),
        [_, list, n] => (200, list_page(list, n.parse().unwrap()).into_bytes()),
        _ => (404, b"no".to_vec()),
    };
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

/// Each page starts with the last series of the one before, as when a list moves on while
/// it's read.
fn list_page(list: &str, page: usize) -> String {
    let start = (page - 1) * PER_PAGE;
    let shift = if list == "latest" { 41 } else { 0 };
    let results: Vec<_> = (start.saturating_sub(1)..start + PER_PAGE)
        .map(|i| {
            let n = (i + shift) % (PER_PAGE * PAGES);
            let cover = match n {
                3 => None,
                12 => Some("cover/bad".to_string()),
                n => Some(format!("cover/{n}")),
            };
            match cover {
                Some(cover) => json!({ "id": format!("s{n}"), "title": title(n), "cover": cover }),
                None => json!({ "id": format!("s{n}"), "title": title(n) }),
            }
        })
        .collect();
    let next = (page < PAGES).then_some(page + 1);
    json!({ "results": results, "next": next }).to_string()
}

fn title(n: usize) -> String {
    const FIRST: [&str; 10] = [
        "Paper", "Salt", "Midnight", "Copper", "Quiet", "Winter", "Glass", "Hollow", "Amber",
        "Seventh",
    ];
    const LAST: [&str; 9] = [
        "Lantern Street",
        "Harbor",
        "Courier",
        "Orchard",
        "Tidebreakers",
        "Witch of Pier Nine",
        "Atlas",
        "Kitchen",
        "Observatory",
    ];
    format!("{} {}", FIRST[n % 10], LAST[(n + n / 10) % 9])
}

/// Cover art for a series: hills under a sun, in colors of its own.
fn art(n: usize) -> Vec<u8> {
    let (w, h) = (300u32, 426u32);
    let hue = (n * 67 % 360) as f32;
    let sun = (60. + (n * 53 % 180) as f32, 90. + (n * 31 % 120) as f32);
    let size = 28. + (n * 17 % 34) as f32;
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let down = y / h as f32;
        let hill = |k: f32| {
            let at = x / 60. * k + n as f32;
            h as f32 * (0.45 + 0.14 * k) - 38. * at.sin() - 14. * (at * 2.3).cos()
        };
        let from_sun = ((x - sun.0).powi(2) + (y - sun.1).powi(2)).sqrt();
        let (shift, light) = if y > hill(3.) {
            (30., 0.12)
        } else if y > hill(2.) {
            (20., 0.24)
        } else if y > hill(1.) {
            (10., 0.38)
        } else if from_sun < size {
            (-160., 0.88)
        } else {
            (0., 0.42 + 0.35 * down)
        };
        rgb(hue + shift, 0.55, light)
    });
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn rgb(hue: f32, saturation: f32, light: f32) -> image::Rgb<u8> {
    let a = saturation * light.min(1. - light);
    let channel = |n: f32| {
        let k = (n + hue.rem_euclid(360.) / 30.) % 12.;
        ((light - a * (k - 3.).min(9. - k).clamp(-1., 1.)) * 255.) as u8
    };
    image::Rgb([channel(0.), channel(8.), channel(4.)])
}

/// A repo with both plugins, signed with a new key.
fn repo(site: &Site, harbor: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sources")).unwrap();
    let harbor = harbor.replace("@BASE@", &site.base);
    let mut listed = Vec::new();
    for (id, name, api, code) in [
        ("harbor", "Harbor", 2, harbor.as_str()),
        ("lantern", "Lantern", 1, LANTERN),
    ] {
        let file = format!("sources/{id}.lua");
        std::fs::write(dir.path().join(&file), code).unwrap();
        listed.push(json!({
            "id": id, "name": name, "version": 1, "lang": "en", "nsfw": false, "api": api,
            "file": file, "sha256": sha256_hex(code.as_bytes()), "libs": [],
        }));
    }
    let index = json!({ "name": "Pier", "api": 2, "sources": listed, "libs": [] });
    let bytes = serde_json::to_vec(&index).unwrap();
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let sig = minisign::sign(Some(&kp.pk), &kp.sk, Cursor::new(&bytes), None, None).unwrap();
    let write = |name: &str, bytes: &[u8]| std::fs::write(dir.path().join(name), bytes).unwrap();
    write("index.json", &bytes);
    write("index.json.minisig", sig.to_string().as_bytes());
    write("key.pub", kp.pk.to_box().unwrap().to_string().as_bytes());
    dir
}

struct Setup {
    h: Harness,
    site: Site,
    /// hon's files and the repo's, for as long as the test runs.
    dirs: [TempDir; 2],
}

/// hon in a folder of its own with both plugins installed, on Discover.
fn setup(out: &Path) -> Setup {
    setup_with(out, HARBOR)
}

fn setup_with(out: &Path, harbor: &str) -> Setup {
    let home = tempfile::tempdir().unwrap();
    let site = Site::open();
    let repo = repo(&site, harbor);
    let paths = Paths::under(home.path());
    // Nothing from AniList in a test.
    std::fs::write(home.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
    let config = Config::load(&paths).unwrap();
    let db = Db::open(&paths.db_file).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut loaded = rt.block_on(async {
        let store = Store::new(&db, &paths.plugins_dir);
        let from = repo.path().to_str().unwrap();
        store.add_repo(from, false, None).await.unwrap();
        store.install("harbor").await.unwrap();
        store.install("lantern").await.unwrap();
        store.load_installed().unwrap()
    });
    let local = Arc::new(LocalSource::new(config.local_roots()));
    loaded.push(local.clone());
    let ctx = Rc::new(Ctx {
        sources: Vec::new(),
        db,
        config: config.clone(),
        tracking: None,
    });
    let data = home.path().to_path_buf();
    let started = Started {
        latest: Rc::new(RefCell::new(ctx.clone())),
        ctx,
        sources: loaded,
        sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
        covers: Covers::new(data.join("covers")),
        settings: settings::Store::new(&data),
        local,
        paths,
        config,
    };
    let mut h = Harness::from(started, rt);
    h.shots_to(out);
    h.app.welcome = None;
    h.send(Message::Nav(Screen::Discover));
    Setup {
        h,
        site,
        dirs: [home, repo],
    }
}

fn at(list: &str) -> At {
    At {
        source: "harbor".into(),
        list: list.into(),
    }
}

fn say(h: &mut Harness, msg: Msg) {
    h.send(Message::Browse(msg));
}

fn shelf<'a>(h: &'a Harness, list: &str) -> &'a Shelf {
    h.app.browse.shelf(&at(list)).expect("the list was read")
}

#[test]
fn a_list_is_read_when_shown_and_goes_on_as_its_end_nears() {
    let Setup {
        mut h,
        site,
        dirs: _dirs,
    } = setup(Path::new(""));
    let tabs: Vec<_> = browsable(&h.app.sources).map(|s| s.id()).collect();
    assert_eq!(tabs.len(), 1, "a source without lists has no tab: {tabs:?}");
    assert!(site.lists().is_empty(), "trending asks no source anything");

    say(&mut h, Msg::Tab(Some("harbor".into())));
    assert_eq!(site.lists(), ["/main/popular/1"]);
    assert_eq!(shelf(&h, "popular").entries().len(), PER_PAGE);
    assert_eq!(shelf(&h, "popular").state, State::Idle);

    say(&mut h, Msg::Shown(at("popular"), 5..20));
    assert!(site.lists().is_empty(), "the end isn't near yet");
    say(&mut h, Msg::Shown(at("popular"), 15..35));
    assert_eq!(site.lists(), ["/main/popular/2"]);
    let ids: HashMap<&str, ()> = shelf(&h, "popular")
        .entries()
        .iter()
        .map(|e| (e.manga.id.as_str(), ()))
        .collect();
    assert_eq!(
        ids.len(),
        2 * PER_PAGE,
        "the series on both pages is there once"
    );
    assert_eq!(shelf(&h, "popular").entries().len(), 2 * PER_PAGE);

    say(&mut h, Msg::More);
    assert_eq!(site.lists(), ["/main/popular/3"]);
    assert!(shelf(&h, "popular").listing.done());
    say(&mut h, Msg::More);
    say(&mut h, Msg::Shown(at("popular"), 80..200));
    assert!(site.lists().is_empty(), "nothing follows the last page");

    // Each list is read on its own, once.
    say(&mut h, Msg::List("latest".into()));
    say(&mut h, Msg::List("popular".into()));
    say(&mut h, Msg::Tab(None));
    say(&mut h, Msg::Tab(Some("harbor".into())));
    assert_eq!(site.lists(), ["/main/latest/1"]);
    say(&mut h, Msg::Reload);
    assert_eq!(site.lists(), ["/main/popular/1"]);
    assert_eq!(shelf(&h, "popular").entries().len(), PER_PAGE);

    say(&mut h, Msg::List("finished".into()));
    assert!(shelf(&h, "finished").entries().is_empty());
    assert!(shelf(&h, "finished").listing.done());
}

#[test]
fn a_page_that_fails_keeps_what_was_read_and_can_be_tried_again() {
    let Setup {
        mut h,
        site,
        dirs: _dirs,
    } = setup(Path::new(""));
    say(&mut h, Msg::Tab(Some("harbor".into())));
    site.down.store(true, Ordering::Relaxed);
    say(&mut h, Msg::Shown(at("popular"), 20..40));
    let State::Failed(error) = &shelf(&h, "popular").state else {
        panic!("{:?}", shelf(&h, "popular").state);
    };
    assert_eq!(error, "the site answered 500");
    assert_eq!(shelf(&h, "popular").entries().len(), PER_PAGE);

    // Scrolling on doesn't ask a failing site over and over.
    site.lists();
    say(&mut h, Msg::Shown(at("popular"), 25..45));
    assert!(site.lists().is_empty());

    site.down.store(false, Ordering::Relaxed);
    say(&mut h, Msg::More);
    assert_eq!(site.lists(), ["/main/popular/2"], "from where it failed");
    assert_eq!(shelf(&h, "popular").entries().len(), 2 * PER_PAGE);
}

#[test]
fn covers_near_the_screen_are_fetched_and_a_bad_one_is_left_out() {
    let Setup {
        mut h,
        site,
        dirs: _dirs,
    } = setup(Path::new(""));
    say(&mut h, Msg::Tab(Some("harbor".into())));
    say(&mut h, Msg::Shown(at("popular"), 0..15));
    // One entry has no cover. The first list drawn asks for what a screen may hold.
    assert_eq!(site.covers(), FIRST_SEEN - 1);
    let has = |h: &Harness, i: usize| {
        let entry = &shelf(h, "popular").entries()[i];
        h.app.browse.cover(entry).is_some()
    };
    assert!(has(&h, 0) && has(&h, 14));
    assert!(!has(&h, 3), "none given");
    assert!(!has(&h, 12), "not an image");
    assert!(!has(&h, 29), "far from the screen");
    say(&mut h, Msg::Shown(at("popular"), 10..15));
    assert_eq!(site.covers(), FIRST_SEEN - 1, "each is fetched once");

    // AniList is asked for the two left without one.
    let app = &mut h.app;
    let shown = Msg::Shown(at("popular"), 0..15);
    let (_, titles) = app.browse.update(shown, &app.sources, &app.rt);
    let ids: Vec<_> = titles.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["s3", "s12"]);
}

#[test]
fn late_answers_change_nothing() {
    let Setup {
        mut h,
        site: _site,
        dirs: _dirs,
    } = setup(Path::new(""));
    say(&mut h, Msg::Tab(Some("harbor".into())));
    let page = |n: usize| {
        let mut entry = shelf(&h, "popular").entries()[0].clone();
        entry.manga.id = format!("late{n}");
        Arc::new(BrowsePage {
            entries: vec![entry],
            next: None,
        })
    };
    let (one, two) = (page(1), page(2));
    say(&mut h, Msg::Page(at("popular"), 1, Ok(one)));
    say(&mut h, Msg::Page(at("gone"), 1, Ok(two)));
    assert_eq!(shelf(&h, "popular").entries().len(), PER_PAGE);
    assert!(h.app.browse.shelf(&at("gone")).is_none());
}

#[test]
fn a_listed_series_opens_on_its_source() {
    let Setup {
        mut h,
        site: _site,
        dirs: _dirs,
    } = setup(Path::new(""));
    say(&mut h, Msg::Tab(Some("harbor".into())));
    let entry = shelf(&h, "popular").entries()[7].manga.clone();
    say(&mut h, Msg::Open(Box::new(entry.clone())));
    let view = &h.app.tab().expect("its page opened").series;
    assert_eq!(view.series.title, entry.title);
    assert_eq!(view.source.as_ref(), Some(&entry.source));
    assert_eq!(view.chapters().len(), 2);
    assert_eq!(view.failed, None);

    // Back on Discover the list is as it was left.
    h.send(Message::Back);
    assert!(h.app.tab().is_none());
    assert_eq!(h.app.screen, Screen::Discover);
    assert_eq!(shelf(&h, "popular").entries().len(), PER_PAGE);
}

#[test]
fn a_setting_changed_reads_the_source_afresh() {
    let Setup {
        mut h,
        site,
        dirs: _dirs,
    } = setup(Path::new(""));
    say(&mut h, Msg::Tab(Some("harbor".into())));
    assert_eq!(site.lists(), ["/main/popular/1"]);

    let set = |setting: &str, value: &str| {
        let value = Some(value.to_string());
        Message::Sources(sources::Msg::Set("harbor".into(), setting.into(), value))
    };
    h.send(Message::Nav(Screen::Sources));
    h.send(set("server", "north"));
    assert_eq!(h.app.notes, [""; 0]);
    assert_eq!(h.app.sources[0].settings()[0].value.to_string(), "north");
    assert!(h.app.browse.shelf(&at("popular")).is_none());
    assert!(site.lists().is_empty(), "only read again when it's shown");
    h.send(Message::Nav(Screen::Discover));
    assert_eq!(site.lists(), ["/north/popular/1"]);

    // One it doesn't take leaves the one there is.
    h.send(Message::Nav(Screen::Sources));
    h.send(set("server", "nowhere"));
    h.send(Message::Nav(Screen::Discover));
    assert_eq!(site.lists(), ["/north/popular/1"]);

    h.send(Message::Sources(sources::Msg::Defaults("harbor".into())));
    assert_eq!(site.lists(), ["/main/popular/1"]);
}

#[test]
fn a_list_read_afresh_opens_at_its_top_and_any_other_keeps_its_place() {
    let Setup {
        mut h,
        site: _site,
        dirs: _dirs,
    } = setup(Path::new(""));
    let down = |list: &str| crate::ui::scroll::offset(&at(list).rows_id()).1;
    let set = |value: &str| {
        let value = Some(value.to_string());
        Message::Sources(sources::Msg::Set("harbor".into(), "server".into(), value))
    };
    say(&mut h, Msg::Tab(Some("harbor".into())));
    say(&mut h, Msg::List("latest".into()));
    scrolled(&at("latest").rows_id(), 900.);
    say(&mut h, Msg::List("popular".into()));
    scrolled(&at("popular").rows_id(), 600.);

    let entry = shelf(&h, "popular").entries()[7].manga.clone();
    say(&mut h, Msg::Open(Box::new(entry)));
    h.send(Message::Back);
    assert_eq!((down("popular"), down("latest")), (600., 900.));

    h.send(Message::Nav(Screen::Sources));
    h.send(set("north"));
    h.send(Message::Nav(Screen::Discover));
    assert_eq!((down("popular"), down("latest")), (0., 0.));

    scrolled(&at("latest").rows_id(), 900.);
    scrolled(&at("popular").rows_id(), 600.);
    say(&mut h, Msg::Reload);
    assert_eq!((down("popular"), down("latest")), (0., 900.));
}

/// Has the scrollable `id` drawn next `y` points down.
fn scrolled(id: &str, y: f32) {
    let top = gpui::point(gpui::px(0.), gpui::px(-y));
    crate::ui::scroll::handle(id).set_offset(top);
}

/// Discover's source tabs and a source's settings, at a normal size and a narrow one. Makes
/// everything it shows itself: it needs no `HON_HOME` and no network.
#[test]
#[ignore = "needs HON_SNAPSHOTS"]
fn browsing() {
    let out = std::path::PathBuf::from(std::env::var_os("HON_SNAPSHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let Setup {
        mut h,
        site,
        dirs: _dirs,
    } = setup(&out);
    for (size, suffix) in [(crate::WINDOW, ""), (Size::new(940., 620.), "-narrow")] {
        h.size = size;
        h.send(Message::Nav(Screen::Discover));
        say(&mut h, Msg::Tab(Some("harbor".into())));
        say(&mut h, Msg::List("popular".into()));
        // A still picture runs no tasks, so what it would ask for is fetched first.
        say(&mut h, Msg::Shown(at("popular"), 0..PER_PAGE - 1));
        h.shot(&format!("browse-popular{suffix}"));

        h.send(Message::Nav(Screen::Sources));
        h.send(Message::Sources(sources::Msg::Settings("harbor".into())));
        let north = Some("north".to_string());
        let set = sources::Msg::Set("harbor".into(), "server".into(), north);
        h.send(Message::Sources(set));
        // The rows under the repos, which a narrow window has below its edge.
        let down = if suffix.is_empty() { 0. } else { 360. };
        scrolled("page:sources", down);
        h.shot(&format!("source-settings{suffix}"));
        h.send(Message::Sources(sources::Msg::Defaults("harbor".into())));
        h.send(Message::Sources(sources::Msg::Settings("harbor".into())));
    }
    h.send(Message::Pref(Pref::Covers(false)));
    h.send(Message::Nav(Screen::Discover));
    site.down.store(true, Ordering::Relaxed);
    say(&mut h, Msg::Shown(at("popular"), 20..60));
    h.shot("browse-failed-narrow");
    scrolled(&at("popular").rows_id(), 2060.);
    h.shot("browse-failed-narrow");
    say(&mut h, Msg::List("finished".into()));
    h.shot("browse-empty-narrow");
    say(&mut h, Msg::Tab(None));
    h.shot("browse-trending-narrow");
    drop(h);

    // More lists than a segmented control has room for.
    let more = r#"lists = {
    { id = "stories", name = "Short stories" }, { id = "staff", name = "Picked by the staff" },
    { id = "color", name = "In full color" },"#;
    let many = HARBOR.replace("lists = {", more);
    let Setup {
        mut h,
        site: _site,
        dirs: _dirs,
    } = setup_with(&out, &many);
    h.size = Size::new(940., 620.);
    say(&mut h, Msg::Tab(Some("harbor".into())));
    h.shot("browse-many-lists-narrow");
}

/// A series whose source gives no cover, or a broken one, shows AniList's. Asks AniList
/// itself.
#[test]
#[ignore = "needs HON_SNAPSHOTS and the network"]
fn anilist_fills_in_missing_covers() {
    let out = std::path::PathBuf::from(std::env::var_os("HON_SNAPSHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    const UNKNOWN: &str = "Zzqx Pier Nobody Wrote";
    // The third has no cover, the thirteenth one that's no image.
    let titled = format!(
        r#"local titles = {{ s3 = "Berserk", s12 = "Vagabond", s5 = "{UNKNOWN}" }}
      item.title = titles[item.id] or item.title
      if item.id == "s5" then item.cover = nil end
      item.url = BASE"#
    );
    let harbor = HARBOR.replace("item.url = BASE", &titled);
    let Setup {
        mut h,
        site,
        dirs: _dirs,
    } = setup_with(&out, &harbor);
    h.send(Message::Pref(Pref::Covers(true)));
    say(&mut h, Msg::Tab(Some("harbor".into())));
    say(&mut h, Msg::Shown(at("popular"), 0..15));
    assert_eq!(site.covers(), FIRST_SEEN - 2, "the site has the others");
    let art = |h: &Harness, title: &str| h.app.cover(title).and_then(|c| c.image.clone());
    assert!(art(&h, "Berserk").is_some(), "none given");
    assert!(art(&h, "Vagabond").is_some(), "not an image");
    assert!(art(&h, UNKNOWN).is_none());
    assert!(art(&h, &title(0)).is_none(), "its source gave one");
    h.shot("browse-anilist-covers");
}
