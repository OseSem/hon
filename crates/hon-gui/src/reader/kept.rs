//! Where downloaded pages, and the covers of sources browsed, wait on disk.
//!
//! Each running hon-gui has one folder in the temp folder, with a folder per chapter in it,
//! and holds a lock on a file there for as long as it runs. Quitting can skip the cleanup,
//! so a start removes the folders of the hon-guis that are gone: the ones whose lock is free.

use std::fs::{self, File};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

const PREFIX: &str = "hon-pages-";
const LOCK: &str = "lock";

/// This hon-gui's folder, there for as long as a chapter has pages in it.
struct Root {
    // Let go of first, so the folder can go on Windows.
    _lock: File,
    dir: tempfile::TempDir,
}

/// The folder of one chapter's pages, deleted when it's dropped.
pub struct ChapterDir {
    dir: tempfile::TempDir,
    _root: Arc<Root>,
}

impl ChapterDir {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

static ROOT: Mutex<Weak<Root>> = Mutex::new(Weak::new());

pub fn chapter_dir() -> Option<ChapterDir> {
    chapter_dir_in(&ROOT, &std::env::temp_dir())
}

fn chapter_dir_in(held: &Mutex<Weak<Root>>, temp: &Path) -> Option<ChapterDir> {
    let mut held = held.lock().ok()?;
    let root = match held.upgrade() {
        Some(root) => root,
        None => {
            let root = Arc::new(root_in(temp)?);
            *held = Arc::downgrade(&root);
            root
        }
    };
    let dir = tempfile::tempdir_in(root.dir.path()).ok()?;
    Some(ChapterDir { dir, _root: root })
}

fn root_in(temp: &Path) -> Option<Root> {
    let dir = tempfile::Builder::new()
        .prefix(PREFIX)
        .tempdir_in(temp)
        .ok()?;
    let lock = File::create(dir.path().join(LOCK)).ok()?;
    lock.try_lock().ok()?;
    Some(Root { _lock: lock, dir })
}

/// Removes the page folders left by hon-guis that aren't running any more.
pub fn sweep() {
    sweep_in(&std::env::temp_dir());
}

fn sweep_in(temp: &Path) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let dir = entry.path();
        // No lock file yet: a hon-gui that's starting right now.
        let Ok(lock) = File::open(dir.join(LOCK)) else {
            continue;
        };
        if lock.try_lock().is_err() {
            continue;
        }
        // Windows won't delete a folder with an open file in it.
        drop(lock);
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapters_share_a_folder_that_goes_with_the_last_of_them() {
        let temp = tempfile::tempdir().unwrap();
        let held = Mutex::new(Weak::new());
        let one = chapter_dir_in(&held, temp.path()).unwrap();
        let two = chapter_dir_in(&held, temp.path()).unwrap();
        let root = one.path().parent().unwrap().to_path_buf();
        assert_eq!(two.path().parent(), Some(root.as_path()));
        assert_ne!(one.path(), two.path());

        let gone = one.path().to_path_buf();
        drop(one);
        assert!(!gone.exists() && two.path().exists());
        drop(two);
        assert!(!root.exists(), "nothing is left in the temp folder");

        let later = chapter_dir_in(&held, temp.path()).unwrap();
        assert!(later.path().exists());
    }

    #[test]
    fn a_sweep_removes_only_the_folders_of_hon_guis_that_are_gone() {
        let temp = tempfile::tempdir().unwrap();
        let running = root_in(temp.path()).unwrap();
        let chapter = tempfile::tempdir_in(running.dir.path()).unwrap();
        fs::write(chapter.path().join("0"), b"page").unwrap();

        let gone = temp.path().join(format!("{PREFIX}gone"));
        fs::create_dir_all(gone.join("chapter")).unwrap();
        fs::write(gone.join("chapter/0"), b"page").unwrap();
        File::create(gone.join(LOCK)).unwrap();

        let starting = temp.path().join(format!("{PREFIX}starting"));
        fs::create_dir(&starting).unwrap();
        let other = temp.path().join("something-else");
        fs::create_dir(&other).unwrap();
        File::create(other.join(LOCK)).unwrap();

        sweep_in(temp.path());

        assert!(!gone.exists(), "a folder nobody holds goes");
        assert!(chapter.path().join("0").exists(), "a running one's stays");
        assert!(starting.exists(), "one without a lock yet stays");
        assert!(other.exists(), "other folders aren't touched");

        drop(chapter);
        drop(running);
        sweep_in(temp.path());
        let left: Vec<_> = fs::read_dir(temp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
    }
}
