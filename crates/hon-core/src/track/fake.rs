//! A tracker in memory, for tests.

use std::collections::HashMap;
use std::sync::Mutex;

use super::{ANILIST, Entry, Listed, Match, Status, TrackError, Tracker, Unit};
use crate::model::Kind;

/// A tracker in memory: entries by id, every save recorded.
#[derive(Default)]
pub struct Fake {
    pub entries: Mutex<HashMap<i64, Entry>>,
    pub saves: Mutex<Vec<(i64, u32, Status)>>,
    /// What each save counted.
    pub units: Mutex<Vec<Unit>>,
    /// The kind each search was for.
    pub searched: Mutex<Vec<Kind>>,
    pub fail: Mutex<Option<TrackError>>,
    pub matches: Vec<Match>,
    pub list: Vec<Listed>,
}

#[async_trait::async_trait]
impl Tracker for Fake {
    fn name(&self) -> &'static str {
        ANILIST
    }
    async fn search(&self, _title: &str, kind: Kind) -> anyhow::Result<Vec<Match>> {
        self.searched.lock().unwrap().push(kind);
        Ok(self.matches.clone())
    }
    async fn entry(&self, id: i64, _unit: Unit) -> anyhow::Result<Entry> {
        if let Some(e) = self.fail.lock().unwrap().take() {
            return Err(e.into());
        }
        Ok(self
            .entries
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .unwrap_or(Entry {
                progress: None,
                status: None,
                total: None,
            }))
    }
    async fn save(&self, id: i64, unit: Unit, progress: u32, status: Status) -> anyhow::Result<()> {
        self.units.lock().unwrap().push(unit);
        self.saves.lock().unwrap().push((id, progress, status));
        self.entries.lock().unwrap().insert(
            id,
            Entry {
                progress: Some(progress),
                status: Some(status),
                total: None,
            },
        );
        Ok(())
    }
    async fn list(&self, _account: &str) -> anyhow::Result<Vec<Listed>> {
        Ok(self.list.clone())
    }
}
