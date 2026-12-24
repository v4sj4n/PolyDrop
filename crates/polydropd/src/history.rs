//! The last 100 transfers, in `~/.local/state/polydrop/history.json`.

use std::path::PathBuf;

use polydrop_dbus::{HistoryEntry, Transfer};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::config::write_file;

const LIMIT: usize = 100;

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    time: u64,
    direction: String,
    device: String,
    files: Vec<String>,
    size: u64,
    result: String,
}

pub struct History {
    path: PathBuf,
    /// Newest first.
    entries: Vec<Entry>,
}

impl History {
    pub fn load(path: PathBuf) -> Self {
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { path, entries }
    }

    pub fn add(&mut self, transfer: &Transfer, now: u64) {
        self.entries.insert(
            0,
            Entry {
                time: now,
                direction: transfer.direction.clone(),
                device: transfer.device.clone(),
                files: transfer.files.clone(),
                size: transfer.size,
                result: transfer.state.clone(),
            },
        );
        self.entries.truncate(LIMIT);
        self.save();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.save();
    }

    pub fn newest(&self, limit: usize) -> Vec<HistoryEntry> {
        self.entries
            .iter()
            .take(limit)
            .cloned()
            .map(|e| HistoryEntry {
                time: e.time,
                direction: e.direction,
                device: e.device,
                files: e.files,
                size: e.size,
                result: e.result,
            })
            .collect()
    }

    /// Losing the history is not worth stopping a transfer for.
    fn save(&self) {
        let written = serde_json::to_string(&self.entries)
            .map_err(anyhow::Error::from)
            .and_then(|text| write_file(&self.path, &text));
        if let Err(e) = written {
            warn!("The history was not saved: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_hundred_across_restarts() {
        let path = std::env::temp_dir()
            .join(format!("polydrop-history-{}", std::process::id()))
            .join("history.json");
        let _ = std::fs::remove_file(&path);
        let mut history = History::load(path.clone());
        for n in 0..150 {
            history.add(&Transfer::default(), n);
        }
        let history = History::load(path);
        assert_eq!(history.newest(usize::MAX).len(), LIMIT);
        assert_eq!(history.newest(1)[0].time, 149);
    }
}
