//! External CLI agent drivers (spec 22).

pub mod agy;
pub mod claude;
pub mod codex;
pub mod opencode;
pub mod pi;

use std::path::{Path, PathBuf};

use crate::agent::{AgentError, ReviewRequest, TaskKind, ToolCallRecord};
use crate::prompt::augment_with_runtime_context;
use crate::provider::ProtocolKind;
use crate::routing::EngineKind;

pub struct DriverPrepareCtx<'a> {
    pub binary: String,
    pub req: &'a ReviewRequest,
    pub relay_base_url: &'a str,
    pub relay_token: &'a str,
    pub workspace: &'a Path,
    pub runtime_dir: &'a Path,
    pub vendor_session_dir: &'a Path,
    pub agy_model: Option<&'a str>,
    pub allow_exec: bool,
    pub soft_timeout_secs: u64,
    pub is_develop: bool,
}

#[derive(Debug, Clone)]
pub struct DriverInvocation {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<String>,
    pub output_file: Option<PathBuf>,
    pub vendor_session_dir: PathBuf,
}

#[derive(Debug, Default)]
pub struct DriverOutput {
    pub text: String,
    pub vendor_session_id: Option<String>,
    pub tool_trace: Vec<ToolCallRecord>,
    pub budget_exhausted: bool,
}

pub trait CliDriver: Send + Sync {
    fn engine(&self) -> EngineKind;
    fn native_protocol(&self) -> ProtocolKind;
    fn prepare(&self, ctx: &DriverPrepareCtx<'_>) -> Result<DriverInvocation, AgentError>;
    fn parse_output(
        &self,
        stdout: &str,
        stderr: &str,
        output_file_text: Option<&str>,
    ) -> Result<DriverOutput, AgentError>;
}

pub fn driver_for(engine: EngineKind) -> Result<Box<dyn CliDriver>, AgentError> {
    match engine {
        EngineKind::Claude => Ok(Box::new(claude::ClaudeDriver)),
        EngineKind::Codex => Ok(Box::new(codex::CodexDriver)),
        EngineKind::Agy => Ok(Box::new(agy::AgyDriver)),
        EngineKind::Opencode => Ok(Box::new(opencode::OpencodeDriver)),
        EngineKind::Pi => Ok(Box::new(pi::PiDriver)),
        EngineKind::Builtin => Err(AgentError::Backend(
            "builtin engine does not use a CliDriver".to_string(),
        )),
    }
}

pub fn compose_driver_prompt(req: &ReviewRequest) -> String {
    let is_develop = req.task_kind == TaskKind::Develop;
    let system = augment_with_runtime_context(
        &req.system_prompt,
        req.ci_budget.as_ref(),
        req.session_context.as_ref(),
        is_develop,
    );
    if system.trim().is_empty() {
        req.user_prompt.clone()
    } else if req.user_prompt.trim().is_empty() {
        system
    } else {
        format!("{system}\n\n---\n\n{}", req.user_prompt)
    }
}

pub(crate) fn extract_budget_exhausted(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("max_turns")
        || lower.contains("budget_exhausted")
        || lower.contains("tool budget")
        || lower.contains("rate_limit_error")
        || lower.contains("turn limit")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ReviewRequest;

    #[test]
    fn driver_lookup_prompt_and_budget_detection() {
        assert!(driver_for(EngineKind::Claude).is_ok());
        assert!(driver_for(EngineKind::Codex).is_ok());
        assert!(driver_for(EngineKind::Agy).is_ok());
        assert!(driver_for(EngineKind::Opencode).is_ok());
        assert!(driver_for(EngineKind::Pi).is_ok());
        assert!(driver_for(EngineKind::Builtin).is_err());

        let mut req = ReviewRequest {
            user_prompt: "inspect diff".into(),
            ..Default::default()
        };
        assert_eq!(compose_driver_prompt(&req), "inspect diff");
        req.system_prompt = "sys".into();
        req.user_prompt.clear();
        assert!(compose_driver_prompt(&req).contains("sys"));
        req.user_prompt = "diff".into();
        let full = compose_driver_prompt(&req);
        assert!(full.contains("sys"));
        assert!(full.contains("diff"));

        assert!(extract_budget_exhausted("hit MAX_TURNS limit"));
        assert!(extract_budget_exhausted("rate_limit_error from relay"));
        assert!(!extract_budget_exhausted("all good"));
    }
}
