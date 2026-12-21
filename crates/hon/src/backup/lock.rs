//! Which hons have the library open. Each holds a shared lock on `hon.lock` beside the
//! database, and a restore needs it to itself: an open hon would write the settings and
//! bookmarks it still has over the restored ones.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;

use anyhow::{Context, bail};

use crate::config::Paths;

/// This hon's hold on the library, let go of when it's dropped or the process ends.
pub struct InUse {
    /// `None` where the file system has no locks.
    file: Option<File>,
    shared: bool,
}

impl InUse {
    /// Marks the library as open here, waiting for a restore that's running to end.
    pub fn mark(paths: &Paths) -> anyhow::Result<InUse> {
        let mut in_use = InUse::unmarked(paths)?;
        in_use.shared = true;
        in_use.share()?;
        Ok(in_use)
    }

    /// As `mark`, going on without the mark when it can't be made: it only guards restores.
    pub fn mark_or_warn(paths: &Paths) -> InUse {
        InUse::mark(paths).unwrap_or_else(|e| {
            eprintln!("warning: a restore in another hon can't see this one: {e:#}");
            InUse {
                file: None,
                shared: false,
            }
        })
    }

    /// For a command that only restores, and doesn't keep the library open itself.
    pub fn unmarked(paths: &Paths) -> anyhow::Result<InUse> {
        let path = paths.db_file.with_file_name("hon.lock");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        Ok(InUse {
            file: Some(file),
            shared: false,
        })
    }

    fn share(&mut self) -> anyhow::Result<()> {
        let Some(file) = self.file.as_ref().filter(|_| self.shared) else {
            return Ok(());
        };
        match file.lock_shared() {
            Err(e) if e.kind() == ErrorKind::Unsupported => self.file = None,
            locked => locked.context("locking hon.lock")?,
        }
        Ok(())
    }

    /// The library to this hon alone while the guard lives. Fails when another has it open.
    pub fn alone(&mut self) -> anyhow::Result<Alone<'_>> {
        if let Some(file) = &self.file {
            // Not every system can turn a shared lock into an exclusive one. Windows fails to
            // unlock a file that isn't locked; one still locked is caught by `try_lock`.
            let _ = file.unlock();
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => {
                    self.share()?;
                    bail!(
                        "another hon is open and would write over what's restored; close it and \
                         try again"
                    );
                }
                Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Unsupported => {
                    self.file = None;
                }
                Err(TryLockError::Error(e)) => {
                    self.share()?;
                    return Err(e).context("locking hon.lock");
                }
            }
        }
        Ok(Alone(self))
    }
}

pub struct Alone<'a>(&'a mut InUse);

impl Drop for Alone<'_> {
    fn drop(&mut self) {
        if let Some(file) = &self.0.file {
            let _ = file.unlock();
        }
        let _ = self.0.share();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restore_needs_every_other_hon_closed() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("new"));
        let mut gui = InUse::mark(&paths).unwrap();
        let terminal = InUse::mark(&paths).unwrap();
        let mut command = InUse::unmarked(&paths).unwrap();
        let e = command.alone().err().unwrap().to_string();
        assert!(e.contains("another hon is open"), "{e}");
        assert!(gui.alone().is_err());
        drop(terminal);
        assert!(command.alone().is_err(), "the desktop app still has it");
        drop(gui.alone().unwrap());
        assert!(command.alone().is_err(), "and has it again after its own");
        drop(gui);
        drop(command.alone().unwrap());
        InUse::mark(&paths).unwrap();
    }
}
