//! Following a theme as it changes: a file watcher for themes kept in files, and the
//! desktop's own settings for its light or dark mode and accent.

use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use futures::channel::mpsc;
use futures::stream::{Stream, StreamExt};
use iced::Color;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::source::{Loaded, Places, Source, Watch};

/// Themes are written as a few files in a row; read once they've settled.
const QUIET: Duration = Duration::from_millis(250);
/// How often a watcher with nothing to report checks that it's still wanted.
const CHECK: Duration = Duration::from_secs(5);

/// The theme read again each time its files change, for `Subscription::run_with`.
pub fn changes(key: &(Source, Places)) -> impl Stream<Item = Result<Loaded, String>> + use<> {
    let (source, places) = key.clone();
    let (tx, rx) = mpsc::unbounded();
    std::thread::spawn(move || watch(source, places, tx));
    rx
}

fn watch(source: Source, places: Places, out: mpsc::UnboundedSender<Result<Loaded, String>>) {
    let (tx, rx) = channel();
    let t0 = std::time::Instant::now();
    let Ok(mut watcher) = notify::recommended_watcher(tx) else {
        eprintln!("DBG {:?} watcher failed", t0.elapsed());
        return;
    };
    let mut watched = rewatch(&mut watcher, &[], &source.watches(&places));
    eprintln!("DBG {:?} watching {:?}", t0.elapsed(), watched.iter().map(|w| &w.dir).collect::<Vec<_>>());
    loop {
        let got = rx.recv_timeout(CHECK);
        match &got {
            Ok(Ok(e)) => eprintln!("DBG {:?} event {:?} {:?} matters={}", t0.elapsed(), e.kind, e.paths, matters(e, &watched)),
            other => eprintln!("DBG {:?} other {:?}", t0.elapsed(), other.as_ref().map(|r| r.as_ref().map(|_| ()))),
        }
        match got {
            Ok(Ok(event)) if matters(&event, &watched) => {
                while let Ok(r) = rx.recv_timeout(QUIET) {
                    eprintln!("DBG {:?} drained {:?}", t0.elapsed(), r.map(|e| (e.kind, e.paths)));
                }
                let loaded = source.load(&places).map_err(|e| format!("{e:#}"));
                eprintln!("DBG {:?} loaded ok={}", t0.elapsed(), loaded.is_ok());
                if out.unbounded_send(loaded).is_err() {
                    return;
                }
                // A theme moved in is a new folder, which the old watch doesn't see.
                watched = rewatch(&mut watcher, &watched, &source.watches(&places));
                eprintln!("DBG {:?} rewatched {:?}", t0.elapsed(), watched.iter().map(|w| &w.dir).collect::<Vec<_>>());
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) if out.is_closed() => return,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Swaps the watches for `want`, keeping those whose folders are there.
fn rewatch(watcher: &mut RecommendedWatcher, had: &[Watch], want: &[Watch]) -> Vec<Watch> {
    for w in had {
        let _ = watcher.unwatch(&w.dir);
    }
    want.iter()
        .filter(|w| watcher.watch(&w.dir, RecursiveMode::NonRecursive).is_ok())
        .cloned()
        .collect()
}

/// A change to one of the names watched, not a read.
fn matters(event: &notify::Event, watched: &[Watch]) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    event.paths.iter().any(|p| counts(p, watched))
}

fn counts(path: &Path, watched: &[Watch]) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    watched.iter().any(|w| {
        w.names.iter().any(|n| n == name) && path.parent().is_some_and(|d| same(d, &w.dir))
    })
}

/// macOS reports `/private/var/…` for `/var/…`, so compare where both really are.
fn same(a: &Path, b: &Path) -> bool {
    a == b
        || a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .is_some_and(|(a, b)| a == b)
}

/// What the desktop says about how it looks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Desktop {
    /// `None` when it states no preference.
    pub light: Option<bool>,
    pub accent: Option<Color>,
}

impl From<mundy::Preferences> for Desktop {
    fn from(p: mundy::Preferences) -> Desktop {
        Desktop {
            light: match p.color_scheme {
                mundy::ColorScheme::Light => Some(true),
                mundy::ColorScheme::Dark => Some(false),
                mundy::ColorScheme::NoPreference => None,
            },
            accent: p
                .accent_color
                .0
                .map(|c| Color::from_rgb(c.red as f32, c.green as f32, c.blue as f32)),
        }
    }
}

fn interest() -> mundy::Interest {
    mundy::Interest::ColorScheme | mundy::Interest::AccentColor
}

/// The desktop's settings now. Called on the main thread, as macOS wants.
pub fn desktop_now() -> Desktop {
    // AppKit answers on the main thread only; elsewhere (tests) there's nothing to ask.
    #[cfg(target_os = "macos")]
    if objc2::MainThreadMarker::new().is_none() {
        return Desktop::default();
    }
    mundy::Preferences::once_blocking(interest(), Duration::from_millis(250))
        .map(Desktop::from)
        .unwrap_or_default()
}

/// The desktop's settings each time they change, for `Subscription::run`.
pub fn desktop() -> impl Stream<Item = Desktop> {
    mundy::Preferences::stream(interest()).map(Desktop::from)
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::super::source::tests::{places, put};
    use super::*;

    #[test]
    fn only_the_names_watched_count() {
        let watched = vec![Watch {
            dir: "/s/omarchy/current".into(),
            names: vec!["theme".into()],
        }];
        assert!(counts(Path::new("/s/omarchy/current/theme"), &watched));
        assert!(!counts(
            Path::new("/s/omarchy/current/next-theme"),
            &watched
        ));
        assert!(!counts(Path::new("/s/other/theme"), &watched));
    }

    /// Needs the command sandbox off on macOS, which blocks FSEvents.
    #[test]
    fn a_theme_moved_in_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let places = places(&root);
        let current = places.state.join("omarchy/current");
        put(
            &current.join("theme/colors.toml"),
            super::super::source::omarchy_sample(),
        );
        let mut stream = changes(&(Source::Omarchy, places.clone()));
        let (done, got) = channel();
        std::thread::spawn(move || {
            while let Some(loaded) = futures::executor::block_on(stream.next()) {
                if done.send(loaded).is_err() {
                    return;
                }
            }
        });
        // As omarchy-theme-set does it: stage the next theme, remove the old, move it in.
        // The OS may take a moment to start reporting, so do it again until it's seen.
        let mut seen = None;
        for _ in 0..8 {
            let next = current.join("next-theme");
            put(
                &next.join("colors.toml"),
                &super::super::source::omarchy_sample().replace("#1a1b26", "#202020"),
            );
            std::fs::remove_dir_all(current.join("theme")).unwrap();
            std::fs::rename(&next, current.join("theme")).unwrap();
            eprintln!("DBG test: swapped theme");
            if let Ok(loaded) = got.recv_timeout(Duration::from_secs(1)) {
                seen = Some(loaded);
                break;
            }
        }
        let loaded = seen.expect("no change seen").unwrap();
        assert_eq!(loaded.palette.bg, super::super::hex("#202020").unwrap());
    }
}
