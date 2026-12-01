//! Cross-engine handoff state and failure checkpoint storage (spec 23).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::routing::EngineKind;
use crate::session::failure::FailureKind;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerPointer {
    pub engine: EngineKind,
    pub provider: String,
    pub vendor_session_id: String,
    pub vendor_session_dir: String,
    pub last_round: u32,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureCheckpoint {
    pub round: u32,
    pub kind: FailureKind,
    pub engine: String,
    pub provider: String,
    pub summary: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub wip_patch_path: Option<String>,
    #[serde(default)]
    pub avoid_repeating: Vec<String>,
    pub timestamp_unix_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HandoffState {
    pub scope: String,
    #[serde(default)]
    pub current_round: u32,
    #[serde(default)]
    pub active_workers: BTreeMap<String, WorkerPointer>,
    #[serde(default)]
    pub last_failure: Option<FailureCheckpoint>,
    #[serde(default)]
    pub completed_items: Vec<String>,
    #[serde(default)]
    pub lessons: Vec<String>,
}

impl HandoffState {
    pub fn next_round(&self) -> u32 {
        self.current_round.saturating_add(1)
    }

    /// Return pointers to other engines' read-only vendor directories.
    /// Callers must never pass another engine's `vendor_session_id` as a CLI resume flag.
    pub fn foreign_vendor_pointers(&self, current: EngineKind) -> Vec<&WorkerPointer> {
        self.active_workers
            .values()
            .filter(|w| w.engine != current)
            .collect()
    }
}
