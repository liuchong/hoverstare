//! Agy external CLI driver (`gemini` protocol via LoopbackRelay) (spec 22).

use serde_json::{Value, json};

use crate::agent::drivers::{
    CliDriver, DriverInvocation, DriverOutput, DriverPrepareCtx, compose_driver_prompt,
    extract_budget_exhausted,
};
use crate::agent::{AgentError, TaskKind};
use crate::provider::ProtocolKind;
use crate::routing::EngineKind;

pub struct AgyDriver;

impl CliDriver for AgyDriver {
    fn engine(&self) -> EngineKind {
        EngineKind::Agy
    }

    fn native_protocol(&self) -> ProtocolKind {
        ProtocolKind::Gemini
    }

    fn prepare(&self, ctx: &DriverPrepareCtx<'_>) -> Result<DriverInvocation, AgentError> {
        let agy_dir = ctx.vendor_session_dir.join("agy-state");
        std::fs::create_dir_all(&agy_dir)
            .map_err(|e| AgentError::Backend(format!("failed to create isolated agy dir: {e}")))?;

        let is_read_only = matches!(
            ctx.req.task_kind,
            TaskKind::Review | TaskKind::Discuss | TaskKind::Reformat
        );
        let settings = if is_read_only {
            json!({
                "modelProvider": "gemini",
                "allowNonWorkspaceAccess": false,
                "enableTerminalSandbox": true,
                "permissions": {
                    "deny": ["run_command", "write_file", "edit_file", "multi_replace_file_content", "replace_file_content"]
                }
            })
        } else {
            json!({
                "modelProvider": "gemini",
                "allowNonWorkspaceAccess": false,
                "enableTerminalSandbox": true
            })
        };
        let settings_path = ctx.runtime_dir.join("agy-settings.json");
        std::fs::write(&settings_path, settings.to_string())
            .map_err(|e| AgentError::Backend(format!("failed to write agy settings file: {e}")))?;

        let prompt = compose_driver_prompt(ctx.req);
        let timeout_arg = format!("{}s", ctx.soft_timeout_secs.max(1));

        let mut args = vec![
            "--output-format".to_string(),
            "json".to_string(),
            "--disable-slash-commands".to_string(),
            "--sandbox".to_string(),
            "--settings".to_string(),
            settings_path.display().to_string(),
            "--print-timeout".to_string(),
            timeout_arg,
        ];

        if let Some(session) = &ctx.req.session_context {
            args.push("--add-dir".to_string());
            args.push(session.session_dir.display().to_string());
        }
        if let Some(model) = ctx.agy_model.filter(|m| !m.trim().is_empty()) {
            args.push("--model".to_string());
            args.push(model.trim().to_string());
        }
        if let Some(schema) = &ctx.req.output_schema {
            args.push("--json-schema".to_string());
            args.push(schema.to_string());
        }
        // `--print=<prompt>` must stay attached with `=` (Phase 0 Spike finding).
        args.push(format!("--print={prompt}"));

        let env = vec![
            (
                "GOOGLE_GEMINI_BASE_URL".to_string(),
                ctx.relay_base_url.to_string(),
            ),
            ("GEMINI_API_KEY".to_string(), ctx.relay_token.to_string()),
        ];

        Ok(DriverInvocation {
            program: ctx.binary.clone(),
            args,
            env,
            stdin: None,
            output_file: None,
            vendor_session_dir: agy_dir,
        })
    }

    fn parse_output(
        &self,
        stdout: &str,
        stderr: &str,
        _output_file_text: Option<&str>,
    ) -> Result<DriverOutput, AgentError> {
        let mut vendor_session_id = None;
        let mut budget_exhausted = extract_budget_exhausted(stderr);

        let text = if let Ok(val) = serde_json::from_str::<Value>(stdout.trim()) {
            if let Some(sid) = val
                .get("session_id")
                .or_else(|| val.get("conversation_id"))
                .and_then(Value::as_str)
            {
                vendor_session_id = Some(sid.to_string());
            }
            val.get("response")
                .or_else(|| val.get("text"))
                .or_else(|| val.get("result"))
                .or_else(|| val.get("output"))
                .and_then(Value::as_str)
                .map(|s| s.to_string())
                .unwrap_or_else(|| stdout.trim().to_string())
        } else {
            stdout.trim().to_string()
        };

        if extract_budget_exhausted(&text) {
            budget_exhausted = true;
        }

        Ok(DriverOutput {
            text,
            vendor_session_id,
            tool_trace: Vec::new(),
            budget_exhausted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ReviewRequest;

    #[test]
    fn agy_driver_prepare_and_parse_output() {
        let dir = tempfile::tempdir().unwrap();
        let req = ReviewRequest {
            task_kind: TaskKind::Review,
            output_schema: Some(json!({"type": "object"})),
            system_prompt: "sys".into(),
            user_prompt: "check".into(),
            ..Default::default()
        };
        let inv = AgyDriver
            .prepare(&DriverPrepareCtx {
                binary: "agy".into(),
                req: &req,
                relay_base_url: "http://127.0.0.1:9999",
                relay_token: "gtok",
                workspace: dir.path(),
                runtime_dir: dir.path(),
                vendor_session_dir: dir.path(),
                agy_model: Some("gemini-2.5-pro"),
                allow_exec: false,
                soft_timeout_secs: 45,
                is_develop: false,
            })
            .unwrap();
        assert!(inv.args.iter().any(|a| a.starts_with("--print=")));
        assert!(inv.args.contains(&"gemini-2.5-pro".to_string()));
        assert!(inv.args.contains(&"--json-schema".to_string()));
        let settings = std::fs::read_to_string(dir.path().join("agy-settings.json")).unwrap();
        assert!(settings.contains("enableTerminalSandbox"));

        let out = AgyDriver
            .parse_output(
                r#"{"conversation_id":"c-9","response":"clean review"}"#,
                "",
                None,
            )
            .unwrap();
        assert_eq!(out.vendor_session_id.as_deref(), Some("c-9"));
        assert_eq!(out.text, "clean review");

        let plain = AgyDriver
            .parse_output("not-json rate_limit_error", "", None)
            .unwrap();
        assert!(plain.budget_exhausted);
    }
}
