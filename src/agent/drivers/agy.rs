//! Agy external CLI driver (`gemini` protocol via LoopbackRelay) (spec 22).

use serde_json::{Value, json};

use crate::agent::drivers::{
    CliDriver, DriverInvocation, DriverOutput, DriverPrepareCtx, compose_driver_prompt,
    extract_budget_exhausted,
};
use crate::agent::{AgentError, TaskKind};
use crate::provider::ProtocolKind;
use crate::routing::EngineKind;
use crate::sanitize::redact_secrets;

const AGY_INLINE_PROMPT_LIMIT: usize = 64 * 1024;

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

        let model_key = ctx
            .agy_model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or("hoverstare");
        let custom_model_uri =
            format!("gemini-api://generativelanguage.googleapis.com/models/{model_key}");

        let is_read_only = matches!(
            ctx.req.task_kind,
            TaskKind::Review | TaskKind::Discuss | TaskKind::Reformat
        );
        let permissions = if is_read_only {
            json!({
                "allow": ["read_file(*)"],
                "deny": [
                    "write_file(*)",
                    "command(*)",
                    "read_url(*)",
                    "execute_url(*)",
                    "mcp(*)",
                    "unsandboxed(*)"
                ]
            })
        } else if ctx.allow_exec {
            json!({
                "allow": ["read_file(*)", "write_file(*)", "command(*)"],
                "deny": ["read_url(*)", "execute_url(*)", "mcp(*)", "unsandboxed(*)"]
            })
        } else {
            json!({
                "allow": ["read_file(*)", "write_file(*)"],
                "deny": [
                    "command(*)",
                    "read_url(*)",
                    "execute_url(*)",
                    "mcp(*)",
                    "unsandboxed(*)"
                ]
            })
        };

        let settings = json!({
            "modelProvider": "gemini",
            "allowNonWorkspaceAccess": false,
            "enableTerminalSandbox": true,
            "customModelsConfig": {
                "customModels": {
                    model_key: {
                        "modelName": custom_model_uri,
                        "displayName": format!("HoverStare Relay ({model_key})"),
                        "supportsImages": false
                    }
                }
            },
            "permissions": permissions
        });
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
            "--mode".to_string(),
            if is_read_only {
                "plan".to_string()
            } else {
                "accept-edits".to_string()
            },
            "--model".to_string(),
            model_key.to_string(),
        ];

        if let Some(session) = &ctx.req.session_context {
            args.push("--add-dir".to_string());
            args.push(session.session_dir.display().to_string());
        }
        if let Some(schema) = &ctx.req.output_schema {
            args.push("--json-schema".to_string());
            args.push(schema.to_string());
        }

        // `--print=<prompt>` must stay attached with `=` (Phase 0 Spike finding).
        // Oversized prompts spill into a file readable via `--add-dir` so we never hit E2BIG.
        let print_arg = if prompt.len() > AGY_INLINE_PROMPT_LIMIT {
            let prompt_path = ctx.runtime_dir.join("agy-prompt.md");
            std::fs::write(&prompt_path, &prompt).map_err(|e| {
                AgentError::Backend(format!("failed to write agy prompt spill file: {e}"))
            })?;
            args.push("--add-dir".to_string());
            args.push(ctx.runtime_dir.display().to_string());
            format!(
                "--print=Read the complete task instructions from {} and follow them strictly.",
                prompt_path.display()
            )
        } else {
            format!("--print={prompt}")
        };
        args.push(print_arg);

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

            let is_error = val
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("ERROR"))
                || val.get("is_error").and_then(Value::as_bool) == Some(true);
            if is_error {
                let detail = val
                    .get("error")
                    .and_then(|e| {
                        e.as_str()
                            .map(ToString::to_string)
                            .or_else(|| {
                                e.get("message")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string)
                            })
                            .or_else(|| Some(e.to_string()))
                    })
                    .or_else(|| {
                        val.get("message")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    })
                    .or_else(|| {
                        val.get("response")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    })
                    .unwrap_or_else(|| stderr.trim().to_string());
                return Err(AgentError::Backend(format!(
                    "agy returned ERROR status: {}",
                    redact_secrets(&detail)
                )));
            }

            if let Some(structured) = val.get("structured_output").filter(|v| !v.is_null()) {
                structured.to_string()
            } else {
                val.get("response")
                    .or_else(|| val.get("text"))
                    .or_else(|| val.get("result"))
                    .or_else(|| val.get("output"))
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| stdout.trim().to_string())
            }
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
        assert!(inv.args.contains(&"plan".to_string()));
        let settings = std::fs::read_to_string(dir.path().join("agy-settings.json")).unwrap();
        assert!(settings.contains("enableTerminalSandbox"));
        assert!(settings.contains("customModelsConfig"));
        assert!(settings.contains("read_file(*)"));
        assert!(settings.contains("write_file(*)"));

        let out = AgyDriver
            .parse_output(
                r#"{"conversation_id":"c-9","response":"clean review"}"#,
                "",
                None,
            )
            .unwrap();
        assert_eq!(out.vendor_session_id.as_deref(), Some("c-9"));
        assert_eq!(out.text, "clean review");

        let structured = AgyDriver
            .parse_output(
                r#"{"status":"SUCCESS","response":"prose","structured_output":{"findings":[]}}"#,
                "",
                None,
            )
            .unwrap();
        assert_eq!(structured.text, r#"{"findings":[]}"#);

        let err = AgyDriver
            .parse_output(
                r#"{"status":"ERROR","error":"invalid model selection"}"#,
                "",
                None,
            )
            .unwrap_err();
        assert!(err.to_string().contains("invalid model selection"));

        let plain = AgyDriver
            .parse_output("not-json rate_limit_error", "", None)
            .unwrap();
        assert!(plain.budget_exhausted);
    }

    #[test]
    fn agy_driver_defaults_model_and_spills_oversized_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let req = ReviewRequest {
            task_kind: TaskKind::Develop,
            system_prompt: "sys".into(),
            user_prompt: "x".repeat(AGY_INLINE_PROMPT_LIMIT + 128),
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
                agy_model: None,
                allow_exec: true,
                soft_timeout_secs: 60,
                is_develop: true,
            })
            .unwrap();
        assert!(inv.args.contains(&"hoverstare".to_string()));
        assert!(inv.args.contains(&"accept-edits".to_string()));
        assert!(dir.path().join("agy-prompt.md").is_file());
        let print_arg = inv.args.iter().find(|a| a.starts_with("--print=")).unwrap();
        assert!(print_arg.len() < 1024);
    }
}
