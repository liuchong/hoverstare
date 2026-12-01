//! Failure classification, diagnostic preservation, and guaranteed reply formatting (spec 23).

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::routing::EngineKind;
use crate::sanitize::redact_secrets;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Timeout,
    BudgetExhausted,
    ProviderUnavailable,
    CliError,
    GitConflict,
    HeadTampered,
    Internal,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::BudgetExhausted => "budget_exhausted",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::CliError => "cli_error",
            Self::GitConflict => "git_conflict",
            Self::HeadTampered => "head_tampered",
            Self::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FailureRecord {
    pub round: u32,
    pub kind: FailureKind,
    pub engine: EngineKind,
    pub provider: String,
    pub summary: String,
    pub raw_error: String,
    pub changed_files: Vec<String>,
    pub wip_patch_path: Option<String>,
    pub avoid_repeating: Vec<String>,
    pub suggested_restart: String,
}

impl FailureRecord {
    /// Format a redacted, user-actionable PR/Issue failure report comment.
    pub fn format_failure_comment(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "### HoverStare Round {} Interrupted ({})",
            self.round,
            self.kind.as_str()
        );
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "- **Engine / Provider**: `{}@{}`",
            self.engine.as_str(),
            self.provider
        );
        let _ = writeln!(out, "- **Reason**: {}", redact_secrets(&self.summary));

        if !self.changed_files.is_empty() {
            let _ = writeln!(
                out,
                "- **Preserved Changed Files**: {}",
                self.changed_files
                    .iter()
                    .map(|f| format!("`{f}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if let Some(patch) = &self.wip_patch_path {
            let _ = writeln!(out, "- **WIP Patch**: `{patch}`");
        }
        if !self.avoid_repeating.is_empty() {
            let _ = writeln!(out, "- **Lessons Recorded for Next Run**:");
            for lesson in &self.avoid_repeating {
                let _ = writeln!(out, "  - {}", redact_secrets(lesson));
            }
        }
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "**How to Resume**: `{}` (session state & lessons will be injected automatically).",
            self.suggested_restart
        );
        redact_secrets(&out)
    }
}
