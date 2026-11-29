//! Watching the library folders, so files added, renamed or removed show up without a
//! rescan.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use futures::channel::mpsc;
use futures::stream::Stream;
use notify::{EventKind, RecursiveMode, Watcher};

/// How long the folders must stay quiet before a rescan: copying a volume is one rescan,
/// not one per page.
const QUIET: Duration = Duration::from_millis(1200);
/// How often a watcher with nothing to report checks that it's still wanted.
const CHECK: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub enum Change {
    /// Something in the folders changed and settled.
    Changed,
    /// A folder can't be watched (a network drive, say); it reads on a rescan only.
    Unwatched(String),
}

/// Changes in `roots`, for `Subscription::run_with`, which hands over a `&Vec`.
#[allow(clippy::ptr_arg)]
pub fn changes(roots: &Vec<PathBuf>) -> impl Stream<Item = Change> + use<> {
    let roots = roots.clone();
    let (tx, rx) = mpsc::unbounded();
    std::thread::spawn(move || watch(roots, tx));
    rx
}

/// Runs on its own thread until the subscription drops its end.
fn watch(roots: Vec<PathBuf>, out: mpsc::UnboundedSender<Change>) {
    let (tx, rx) = channel();
    let mut watcher = match notify::recommended_watcher(tx) {
        Ok(watcher) => watcher,
        Err(e) => {
            let _ = out.unbounded_send(Change::Unwatched(format!("{e}")));
            return;
        }
    };
    for root in roots.iter().filter(|r| r.is_dir()) {
        if let Err(e) = watcher.watch(root, RecursiveMode::Recursive) {
            let note = format!("{} isn't watched for changes: {e}", root.display());
            let _ = out.unbounded_send(Change::Unwatched(note));
        }
    }
    loop {
        match rx.recv_timeout(CHECK) {
            Ok(Ok(event)) if matters(&event) => {
                while rx.recv_timeout(QUIET).is_ok() {}
                if out.unbounded_send(Change::Changed).is_err() {
                    return;
                }
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) if out.is_closed() => return,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Changes to what's there, not reads, and not to files hon hides (`.part`, dotfiles).
fn matters(event: &notify::Event) -> bool {
    !matches!(event.kind, EventKind::Access(_))
        && event.paths.iter().any(|p| !hidden_or_partial(p))
}

fn hidden_or_partial(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with('.') || name.ends_with(".part")
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::*;

    fn event(kind: EventKind, path: &str) -> notify::Event {
        notify::Event::new(kind).add_path(PathBuf::from(path))
    }

    #[test]
    fn reads_and_hidden_or_partial_files_dont_count() {
        use notify::event::{AccessKind, CreateKind};
        let create = EventKind::Create(CreateKind::File);
        assert!(matters(&event(create, "/lib/Series/Ch 1.cbz")));
        assert!(!matters(&event(create, "/lib/Series/Ch 1.cbz.part")));
        assert!(!matters(&event(create, "/lib/Series/.DS_Store")));
        assert!(!matters(&event(
            EventKind::Access(AccessKind::Any),
            "/lib/Series/Ch 1.cbz"
        )));
    }

    #[test]
    fn adding_a_file_is_reported_once_it_settles() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (tx, rx) = mpsc::unbounded();
        let roots = vec![root.clone()];
        std::thread::spawn(move || watch(roots, tx));
        let (done, got) = channel();
        std::thread::spawn(move || {
            let mut rx = rx;
            let _ = done.send(format!("{:?}", futures::executor::block_on(rx.next())));
        });
        // The OS may take a moment to start reporting, so keep adding files until it does.
        let mut reported = None;
        // Further apart than `QUIET`, or each write would push the report back.
        for n in 0..6 {
            std::fs::write(root.join(format!("Ch {n}.cbz")), b"x").unwrap();
            if let Ok(got) = got.recv_timeout(QUIET * 2) {
                reported = Some(got);
                break;
            }
        }
        let got = reported.expect("no change reported");
        assert_eq!(got, "Some(Changed)");
    }
}
