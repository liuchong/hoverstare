//! Codex external CLI driver (`openai-responses` protocol via LoopbackRelay) (spec 22).

use std::time::Duration;

use serde_json::Value;

use crate::agent::drivers::{
    CliDriver, DriverInvocation, DriverOutput, DriverPrepareCtx, compose_driver_prompt,
    extract_budget_exhausted,
};
use crate::agent::{AgentError, TaskKind, ToolCallRecord};
use crate::provider::ProtocolKind;
use crate::routing::EngineKind;

pub struct CodexDriver;

impl CliDriver for CodexDriver {
    fn engine(&self) -> EngineKind {
        EngineKind::Codex
    }

    fn native_protocol(&self) -> ProtocolKind {
        ProtocolKind::OpenaiResponses
    }

    fn prepare(&self, ctx: &DriverPrepareCtx<'_>) -> Result<DriverInvocation, AgentError> {
        let codex_home = ctx.vendor_session_dir.join("codex-home");
        std::fs::create_dir_all(&codex_home).map_err(|e| {
            AgentError::Backend(format!("failed to create isolated CODEX_HOME: {e}"))
        })?;

        let relay_v1 = format!("{}/v1", ctx.relay_base_url.trim_end_matches('/'));
        // Never configure fast_mode or service_tier = "fast" (spec 22).
        let config_toml = format!(
            "model_provider = \"hoverstare\"\n\
             project_doc_max_bytes = 0\n\n\
             [model_providers.hoverstare]\n\
             name = \"HoverStare Loopback Relay\"\n\
             base_url = {:?}\n\
             env_key = \"HOVERSTARE_RELAY_TOKEN\"\n\
             wire_api = \"responses\"\n\
             supports_websockets = false\n",
            relay_v1
        );
        std::fs::write(codex_home.join("config.toml"), config_toml).map_err(|e| {
            AgentError::Backend(format!(
                "failed to write isolated CODEX_HOME/config.toml: {e}"
            ))
        })?;

        let last_msg_path = ctx.runtime_dir.join("codex-last-message.txt");
        let sandbox = match ctx.req.task_kind {
            TaskKind::Develop => "workspace-write",
            TaskKind::Review | TaskKind::Discuss | TaskKind::Reformat => "read-only",
        };

        let mut args = vec![
            "-a".to_string(),
            "never".to_string(),
            "exec".to_string(),
            "--json".to_string(),
            "--ephemeral".to_string(),
            "--ignore-rules".to_string(),
            "-C".to_string(),
            ctx.workspace.display().to_string(),
            "--skip-git-repo-check".to_string(),
            "-s".to_string(),
            sandbox.to_string(),
            "-o".to_string(),
            last_msg_path.display().to_string(),
        ];

        if let Some(session) = &ctx.req.session_context {
            args.push("--add-dir".to_string());
            args.push(session.session_dir.display().to_string());
        }

        if let Some(schema) = &ctx.req.output_schema {
            let schema_path = ctx.runtime_dir.join("codex-output-schema.json");
            std::fs::write(&schema_path, schema.to_string()).map_err(|e| {
                AgentError::Backend(format!("failed to write codex output schema file: {e}"))
            })?;
            args.push("--output-schema".to_string());
            args.push(schema_path.display().to_string());
        }

        args.push("-".to_string());

        let prompt = compose_driver_prompt(ctx.req);

        let env = vec![
            ("CODEX_HOME".to_string(), codex_home.display().to_string()),
            (
                "HOVERSTARE_RELAY_TOKEN".to_string(),
                ctx.relay_token.to_string(),
            ),
        ];

        Ok(DriverInvocation {
            program: ctx.binary.clone(),
            args,
            env,
            stdin: Some(prompt),
            output_file: Some(last_msg_path),
            vendor_session_dir: codex_home,
        })
    }

    fn parse_output(
        &self,
        stdout: &str,
        stderr: &str,
        output_file_text: Option<&str>,
    ) -> Result<DriverOutput, AgentError> {
        let mut messages = Vec::new();
        let mut vendor_session_id: Option<String> = None;
        let mut tool_trace = Vec::new();
        let mut budget_exhausted = extract_budget_exhausted(stderr);
        let mut json_lines = 0usize;

        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            json_lines += 1;
            let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            match ev_type {
                "thread.started" => {
                    if let Some(tid) = val.get("thread_id").and_then(Value::as_str)
                        && !tid.is_empty()
                    {
                        vendor_session_id = Some(tid.to_string());
                    }
                }
                "item.completed" => {
                    if let Some(item) = val.get("item") {
                        match item.get("type").and_then(Value::as_str) {
                            Some("agent_message") => {
                                if let Some(t) = item.get("text").and_then(Value::as_str)
                                    && !t.is_empty()
                                {
                                    messages.push(t.to_string());
                                }
                            }
                            Some("command_execution" | "mcp_tool_call" | "file_change") => {
                                let name = item
                                    .get("type")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_string();
                                let args_summary = item
                                    .get("command")
                                    .or_else(|| item.get("tool"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                tool_trace.push(ToolCallRecord {
                                    name,
                                    args_summary,
                                    duration: Duration::default(),
                                    result_bytes: 0,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                "turn.failed" | "error" => {
                    let msg = val
                        .get("message")
                        .or_else(|| val.get("error").and_then(|e| e.get("message")))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if extract_budget_exhausted(msg) {
                        budget_exhausted = true;
                    }
                }
                _ => {}
            }
        }

        let text = if let Some(last) = messages.last().filter(|s| !s.trim().is_empty()) {
            last.clone()
        } else if let Some(file_text) = output_file_text.filter(|s| !s.trim().is_empty()) {
            file_text.trim().to_string()
        } else if json_lines == 0 {
            stdout.trim().to_string()
        } else {
            String::new()
        };

        if extract_budget_exhausted(&text) {
            budget_exhausted = true;
        }

        Ok(DriverOutput {
            text,
            vendor_session_id,
            tool_trace,
            budget_exhausted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ReviewRequest;
    use serde_json::json;

    #[test]
    fn codex_driver_prepare_never_uses_fast_mode_and_parses_events() {
        let dir = tempfile::tempdir().unwrap();
        let req = ReviewRequest {
            task_kind: TaskKind::Review,
            output_schema: Some(json!({"type": "object"})),
            system_prompt: "sys".into(),
            user_prompt: "review".into(),
            ..Default::default()
        };
        let inv = CodexDriver
            .prepare(&DriverPrepareCtx {
                binary: "codex".into(),
                req: &req,
                relay_base_url: "http://127.0.0.1:9999/",
                relay_token: "rtok",
                workspace: dir.path(),
                runtime_dir: dir.path(),
                vendor_session_dir: dir.path(),
                agy_model: None,
                allow_exec: false,
                soft_timeout_secs: 60,
                is_develop: false,
            })
            .unwrap();
        assert!(inv.args.contains(&"read-only".to_string()));
        assert!(inv.args.contains(&"--output-schema".to_string()));
        assert!(!inv.args.iter().any(|a| a.contains("fast")));
        let cfg_toml = std::fs::read_to_string(dir.path().join("codex-home/config.toml")).unwrap();
        assert!(!cfg_toml.contains("fast_mode"));
        assert!(!cfg_toml.contains("service_tier"));

        let stdout = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"th-1\"}\n",
            "{\"type\":\"item.completed\",\"item\":{\"type\":\"command_execution\",\"command\":\"git status\"}}\n",
            "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"final ans\"}}\n",
            "{\"type\":\"turn.failed\",\"error\":{\"message\":\"hit turn limit\"}}\n"
        );
        let parsed = CodexDriver.parse_output(stdout, "", None).unwrap();
        assert_eq!(parsed.vendor_session_id.as_deref(), Some("th-1"));
        assert_eq!(parsed.tool_trace.len(), 1);
        assert_eq!(parsed.text, "final ans");
        assert!(parsed.budget_exhausted);

        let fallback = CodexDriver
            .parse_output("{}", "", Some("from output file"))
            .unwrap();
        assert_eq!(fallback.text, "from output file");
    }
}
