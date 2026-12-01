//! Append-only cross-engine session notebook log (spec 23).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sanitize::redact_secrets;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotebookEventKind {
    RoundStarted,
    RoundCompleted,
    RoundFailure,
    FailoverSwitched,
    RouteChanged,
    ForkGateFallback,
    ToolSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotebookEvent {
    pub timestamp_unix_secs: u64,
    pub round: u32,
    pub kind: NotebookEventKind,
    pub engine: String,
    pub provider: String,
    pub session_id: String,
    pub summary: String,
    #[serde(default)]
    pub details: Value,
}

impl NotebookEvent {
    pub fn new(
        round: u32,
        kind: NotebookEventKind,
        engine: impl Into<String>,
        provider: impl Into<String>,
        session_id: impl Into<String>,
        summary: impl Into<String>,
        details: Value,
    ) -> Self {
        Self {
            timestamp_unix_secs: now_unix_secs(),
            round,
            kind,
            engine: engine.into(),
            provider: provider.into(),
            session_id: session_id.into(),
            summary: redact_secrets(&summary.into()),
            details: redact_json_value(details),
        }
    }
}

pub fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn redact_json_value(val: Value) -> Value {
    match val {
        Value::String(s) => Value::String(redact_secrets(&s)),
        Value::Array(arr) => Value::Array(arr.into_iter().map(redact_json_value).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, redact_json_value(v)))
                .collect(),
        ),
        other => other,
    }
}
