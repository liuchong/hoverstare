//! Unified cross-engine session continuity, failure preservation, and CI awareness (spec 23).

pub mod ci;
pub mod failure;
pub mod handoff;
pub mod identity;
pub mod notebook;
pub mod packet;

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub use ci::CiTimeBudget;
pub use failure::{FailureKind, FailureRecord};
pub use handoff::{FailureCheckpoint, HandoffState, WorkerPointer};
pub use identity::WorkerIdentity;
pub use notebook::{NotebookEvent, NotebookEventKind, now_unix_secs};
pub use packet::build_context_packet;

use crate::routing::EngineKind;
use crate::sanitize::redact_secrets;

pub const MAX_WIP_PATCH_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub struct SessionHub {
    scope: String,
    scope_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionExportBundle {
    scope: String,
    entries: Vec<BundleEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BundleEntry {
    path: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    bytes_hex: Option<String>,
}

impl SessionHub {
    pub fn default_root() -> PathBuf {
        if let Some(dir) = std::env::var_os("HOVERSTARE_SESSION_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir);
        }
        if let Some(state_home) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(state_home).join("hoverstare/sessions");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join(".local/state/hoverstare/sessions");
        }
        std::env::temp_dir().join("hoverstare/sessions")
    }

    pub fn open(root: Option<&Path>, scope: &str) -> anyhow::Result<Self> {
        validate_scope(scope)?;
        let root_dir = root
            .map(Path::to_path_buf)
            .unwrap_or_else(Self::default_root);
        let scope_dir = root_dir.join(scope);
        fs::create_dir_all(scope_dir.join("artifacts")).with_context(|| {
            format!(
                "failed to create session artifacts in {}",
                scope_dir.display()
            )
        })?;
        for engine in [
            EngineKind::Builtin,
            EngineKind::Claude,
            EngineKind::Codex,
            EngineKind::Agy,
        ] {
            fs::create_dir_all(scope_dir.join("vendors").join(engine.as_str()))?;
        }
        Ok(Self {
            scope: scope.to_string(),
            scope_dir,
        })
    }

    pub fn scope(&self) -> &str {
        &self.scope
    }

    pub fn dir(&self) -> &Path {
        &self.scope_dir
    }

    pub fn notebook_path(&self) -> PathBuf {
        self.scope_dir.join("notebook.jsonl")
    }

    pub fn handoff_path(&self) -> PathBuf {
        self.scope_dir.join("handoff.json")
    }

    pub fn context_packet_path(&self) -> PathBuf {
        self.scope_dir.join("context-packet.md")
    }

    pub fn artifacts_dir(&self) -> PathBuf {
        self.scope_dir.join("artifacts")
    }

    pub fn vendor_dir(&self, engine: EngineKind) -> PathBuf {
        self.scope_dir.join("vendors").join(engine.as_str())
    }

    pub fn read_only_shared_paths(&self) -> Vec<PathBuf> {
        vec![self.scope_dir.clone()]
    }

    pub fn record_event(&self, event: NotebookEvent) -> anyhow::Result<()> {
        let mut line = serde_json::to_string(&event)?;
        line = redact_secrets(&line);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.notebook_path())?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    pub fn load_notebook(&self) -> anyhow::Result<Vec<NotebookEvent>> {
        let path = self.notebook_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)?;
        let mut events = Vec::new();
        for (idx, line) in raw.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<NotebookEvent>(trimmed) {
                Ok(ev) => events.push(ev),
                Err(e) => {
                    tracing::warn!(
                        line = idx + 1,
                        "skipping malformed notebook.jsonl line: {e}"
                    );
                }
            }
        }
        Ok(events)
    }

    pub fn load_handoff(&self) -> anyhow::Result<HandoffState> {
        let path = self.handoff_path();
        if !path.exists() {
            return Ok(HandoffState {
                scope: self.scope.clone(),
                ..Default::default()
            });
        }
        let raw = fs::read_to_string(&path)?;
        let mut state: HandoffState = serde_json::from_str(&raw)?;
        if state.scope.is_empty() {
            state.scope = self.scope.clone();
        }
        Ok(state)
    }

    pub fn save_handoff(&self, state: &HandoffState) -> anyhow::Result<()> {
        let serialized = serde_json::to_string_pretty(state)?;
        let redacted = redact_secrets(&serialized);
        fs::write(self.handoff_path(), redacted)?;
        Ok(())
    }

    pub fn register_run_start(
        &self,
        engine: EngineKind,
        identity: &WorkerIdentity,
        task_kind: &str,
    ) -> anyhow::Result<u32> {
        let mut handoff = self.load_handoff()?;
        let round = handoff.next_round();
        handoff.current_round = round;
        handoff.active_workers.insert(
            engine.as_str().to_string(),
            WorkerPointer {
                engine,
                provider: identity.provider_profile.clone(),
                vendor_session_id: identity.session_id.clone(),
                vendor_session_dir: identity.vendor_session_dir.clone(),
                last_round: round,
                status: "running".to_string(),
            },
        );
        self.save_handoff(&handoff)?;
        self.record_event(NotebookEvent::new(
            round,
            NotebookEventKind::RoundStarted,
            engine.as_str(),
            &identity.provider_profile,
            &identity.session_id,
            format!(
                "started {task_kind} run via {}@{}",
                engine.as_str(),
                identity.provider_profile
            ),
            json!({ "task_kind": task_kind, "model": identity.model }),
        ))?;
        Ok(round)
    }

    pub fn record_round_success(
        &self,
        round: u32,
        engine: EngineKind,
        provider: &str,
        session_id: &str,
        summary: &str,
    ) -> anyhow::Result<()> {
        let mut handoff = self.load_handoff()?;
        if let Some(w) = handoff.active_workers.get_mut(engine.as_str()) {
            w.status = "completed".to_string();
            w.provider = provider.to_string();
            w.vendor_session_id = session_id.to_string();
            w.last_round = round;
        }
        handoff.last_failure = None;
        handoff
            .completed_items
            .push(redact_secrets(&format!("[round {round}] {summary}")));
        if handoff.completed_items.len() > 30 {
            let drain = handoff.completed_items.len() - 30;
            handoff.completed_items.drain(..drain);
        }
        self.save_handoff(&handoff)?;
        self.record_event(NotebookEvent::new(
            round,
            NotebookEventKind::RoundCompleted,
            engine.as_str(),
            provider,
            session_id,
            summary,
            json!({}),
        ))
    }

    pub fn record_round_failure(&self, record: &FailureRecord) -> anyhow::Result<()> {
        let diag_path = self.artifacts_dir().join("last-error.txt");
        let redacted_raw = redact_secrets(&record.raw_error);
        fs::write(&diag_path, &redacted_raw)?;

        let mut handoff = self.load_handoff()?;
        if let Some(w) = handoff.active_workers.get_mut(record.engine.as_str()) {
            w.status = "failed".to_string();
            w.provider = record.provider.clone();
            w.last_round = record.round;
        }
        for lesson in &record.avoid_repeating {
            let clean = redact_secrets(lesson);
            if !handoff.lessons.contains(&clean) {
                handoff.lessons.push(clean);
            }
        }
        handoff.last_failure = Some(FailureCheckpoint {
            round: record.round,
            kind: record.kind,
            engine: record.engine.as_str().to_string(),
            provider: record.provider.clone(),
            summary: redact_secrets(&record.summary),
            changed_files: record.changed_files.clone(),
            wip_patch_path: record.wip_patch_path.clone(),
            avoid_repeating: record
                .avoid_repeating
                .iter()
                .map(|l| redact_secrets(l))
                .collect(),
            timestamp_unix_secs: now_unix_secs(),
        });
        self.save_handoff(&handoff)?;

        self.record_event(NotebookEvent::new(
            record.round,
            NotebookEventKind::RoundFailure,
            record.engine.as_str(),
            &record.provider,
            "",
            &record.summary,
            json!({
                "kind": record.kind.as_str(),
                "changed_files": record.changed_files,
                "wip_patch_path": record.wip_patch_path,
                "avoid_repeating": record.avoid_repeating,
            }),
        ))
    }

    pub fn write_wip_patch(&self, round: u32, raw_patch: &str) -> anyhow::Result<PathBuf> {
        let redacted = redact_secrets(raw_patch);
        let bounded = truncate_utf8_bytes(&redacted, MAX_WIP_PATCH_BYTES);
        let path = self
            .artifacts_dir()
            .join(format!("wip-round-{round}.patch"));
        fs::write(&path, bounded)?;
        Ok(path)
    }

    pub fn build_context_packet(
        &self,
        current_engine: EngineKind,
        identity: &WorkerIdentity,
        budget_tokens: Option<u64>,
    ) -> anyhow::Result<String> {
        let handoff = self.load_handoff()?;
        let notebook = self.load_notebook()?;
        let packet =
            build_context_packet(current_engine, identity, &handoff, &notebook, budget_tokens);
        fs::write(self.context_packet_path(), &packet)?;
        Ok(packet)
    }

    pub fn export_to(&self, out_file: &Path) -> anyhow::Result<()> {
        let mut entries = Vec::new();
        collect_bundle_entries(&self.scope_dir, &self.scope_dir, &mut entries)?;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let bundle = SessionExportBundle {
            scope: self.scope.clone(),
            entries,
        };
        if let Some(parent) = out_file.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_string_pretty(&bundle)?;
        fs::write(out_file, encoded)?;
        Ok(())
    }

    pub fn import_from(root: Option<&Path>, scope: &str, in_file: &Path) -> anyhow::Result<Self> {
        let hub = Self::open(root, scope)?;
        let raw = fs::read_to_string(in_file)
            .with_context(|| format!("failed to read export archive {}", in_file.display()))?;
        let bundle: SessionExportBundle = serde_json::from_str(&raw)
            .with_context(|| format!("invalid session export bundle {}", in_file.display()))?;
        for entry in bundle.entries {
            let rel = validate_safe_rel_path(&entry.path)?;
            let dest = hub.dir().join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            if let Some(text) = entry.text {
                fs::write(&dest, redact_secrets(&text))?;
            } else if let Some(hex) = entry.bytes_hex {
                let bytes = decode_hex(&hex)?;
                fs::write(&dest, bytes)?;
            }
        }
        Ok(hub)
    }
}

fn validate_scope(scope: &str) -> anyhow::Result<()> {
    let trimmed = scope.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("invalid session scope {scope:?}: use ASCII letters, digits, '-' or '_'");
    }
    Ok(())
}

fn validate_safe_rel_path(raw: &str) -> anyhow::Result<PathBuf> {
    if raw.is_empty() || raw.contains('\\') {
        bail!("unsafe relative path in session bundle: {raw:?}");
    }
    let path = Path::new(raw);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            _ => bail!("path traversal rejected in session bundle: {raw:?}"),
        }
    }
    if clean.as_os_str().is_empty() {
        bail!("empty path in session bundle");
    }
    Ok(clean)
}

fn collect_bundle_entries(
    root: &Path,
    dir: &Path,
    entries: &mut Vec<BundleEntry>,
) -> anyhow::Result<()> {
    for entry_res in fs::read_dir(dir)? {
        let entry = entry_res?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_bundle_entries(root, &path, entries)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| anyhow::anyhow!("strip_prefix error: {e}"))?;
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let raw_bytes = fs::read(&path)?;
            if let Ok(text) = std::str::from_utf8(&raw_bytes) {
                entries.push(BundleEntry {
                    path: rel_str,
                    text: Some(redact_secrets(text)),
                    bytes_hex: None,
                });
            } else {
                entries.push(BundleEntry {
                    path: rel_str,
                    text: None,
                    bytes_hex: Some(encode_hex(&raw_bytes)),
                });
            }
        }
    }
    Ok(())
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn decode_hex(hex: &str) -> anyhow::Result<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        bail!("invalid odd-length hex payload in session bundle");
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair)?;
        out.push(u8::from_str_radix(s, 16)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProtocolKind;
    use crate::routing::EngineKind;
    use serde_json::json;

    #[test]
    fn scope_validation_path_traversal_and_ci_budget_guards() {
        assert!(SessionHub::open(None, "").is_err());
        assert!(SessionHub::open(None, "../escape").is_err());
        assert!(validate_safe_rel_path("../etc/passwd").is_err());
        assert!(validate_safe_rel_path("a\\b").is_err());
        assert!(validate_safe_rel_path("/abs/path").is_err());
        assert_eq!(truncate_utf8_bytes("你好世界", 4), "你");

        let root = tempfile::tempdir().unwrap();
        let hub = SessionHub::open(Some(root.path()), "pr-77").unwrap();
        let id = WorkerIdentity::new(
            EngineKind::Builtin,
            "m",
            "low",
            None,
            "o/r#77",
            "sid-1",
            hub.notebook_path().display().to_string(),
            "cc",
            ProtocolKind::OpenaiChat,
            hub.vendor_dir(EngineKind::Builtin).display().to_string(),
            root.path().display().to_string(),
        );
        let r = hub
            .register_run_start(EngineKind::Builtin, &id, "review")
            .unwrap();
        hub.record_event(NotebookEvent::new(
            r,
            NotebookEventKind::RoundCompleted,
            "builtin",
            "cc",
            "",
            "done",
            json!({}),
        ))
        .unwrap();
        // Corrupt binary file hex error on import
        let bad = root.path().join("bad-bundle.tar.gz");
        std::fs::write(
            &bad,
            r#"{"scope":"x","entries":[{"path":"artifacts/x.bin","text":null,"bytes_hex":"abc"}]}"#,
        )
        .unwrap();
        assert!(SessionHub::import_from(Some(root.path()), "pr-78", &bad).is_err());

        let budget = CiTimeBudget::from_override(std::time::Duration::from_secs(10), true);
        assert!(!budget.past_hard_deadline());
        assert!(budget.soft_secs() <= budget.hard_secs());
    }
}
