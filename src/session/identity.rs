//! Canonical 7-field worker identity and session binding (spec 23).

use std::fmt::Write as _;

use crate::provider::ProtocolKind;
use crate::routing::EngineKind;
use crate::sanitize::redact_secrets;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerIdentity {
    pub program: String,
    pub model: String,
    pub reasoning: String,
    pub context: String,
    pub session: String,
    pub session_id: String,
    pub session_log: String,
    pub provider_profile: String,
    pub protocol: ProtocolKind,
    pub vendor_session_dir: String,
    pub workspace: String,
}

impl WorkerIdentity {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        engine: EngineKind,
        model: impl Into<String>,
        reasoning: impl Into<String>,
        context_tokens: Option<u64>,
        session: impl Into<String>,
        session_id: impl Into<String>,
        session_log: impl Into<String>,
        provider_profile: impl Into<String>,
        protocol: ProtocolKind,
        vendor_session_dir: impl Into<String>,
        workspace: impl Into<String>,
    ) -> Self {
        let context = context_tokens
            .map(|n| n.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        Self {
            program: format!("HoverStare / {}", engine.as_str()),
            model: model.into(),
            reasoning: reasoning.into(),
            context,
            session: session.into(),
            session_id: session_id.into(),
            session_log: session_log.into(),
            provider_profile: provider_profile.into(),
            protocol,
            vendor_session_dir: vendor_session_dir.into(),
            workspace: workspace.into(),
        }
    }

    /// Render the canonical Markdown identity header (spec 23 §1).
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "# Identity");
        let _ = writeln!(out);
        let _ = writeln!(out, "- program: {}", self.program);
        let _ = writeln!(out, "- model: {}", self.model);
        let _ = writeln!(out, "- reasoning: {}", self.reasoning);
        let _ = writeln!(out, "- context: {}", self.context);
        let _ = writeln!(out, "- session: {}", self.session);
        let _ = writeln!(out, "- session_id: {:?}", self.session_id);
        let _ = writeln!(out, "- session_log: {:?}", self.session_log);
        let _ = writeln!(out, "- provider_profile: {}", self.provider_profile);
        let _ = writeln!(out, "- protocol: {}", self.protocol.as_str());
        let _ = writeln!(out, "- vendor_session_dir: {:?}", self.vendor_session_dir);
        let _ = writeln!(out, "- workspace: {:?}", self.workspace);
        redact_secrets(&out)
    }
}
