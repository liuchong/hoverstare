//! Claude Code external CLI driver (`anthropic` protocol via LoopbackRelay) (spec 22).

use std::time::Duration;

use serde_json::Value;

use crate::agent::drivers::{
    CliDriver, DriverInvocation, DriverOutput, DriverPrepareCtx, compose_driver_prompt,
    extract_budget_exhausted,
};
use crate::agent::{AgentError, TaskKind, ToolCallRecord};
use crate::provider::ProtocolKind;
use crate::routing::EngineKind;

pub struct ClaudeDriver;

impl CliDriver for ClaudeDriver {
    fn engine(&self) -> EngineKind {
        EngineKind::Claude
    }

    fn native_protocol(&self) -> ProtocolKind {
        ProtocolKind::Anthropic
    }

    fn prepare(&self, ctx: &DriverPrepareCtx<'_>) -> Result<DriverInvocation, AgentError> {
        let config_dir = ctx.vendor_session_dir.join("claude-config");
        std::fs::create_dir_all(&config_dir).map_err(|e| {
            AgentError::Backend(format!("failed to create isolated CLAUDE_CONFIG_DIR: {e}"))
        })?;

        let mut args = vec![
            "-p".to_string(),
            "--bare".to_string(),
            "--strict-mcp-config".to_string(),
            "--disable-slash-commands".to_string(),
            "--no-session-persistence".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--verbose".to_string(),
        ];

        match ctx.req.task_kind {
            TaskKind::Review | TaskKind::Discuss | TaskKind::Reformat => {
                args.extend([
                    "--restricted".to_string(),
                    "--tools".to_string(),
                    "Read,Grep,Glob".to_string(),
                    "--permission-mode".to_string(),
                    "dontAsk".to_string(),
                    "--permission-prompts".to_string(),
                    "none".to_string(),
                ]);
            }
            TaskKind::Develop => {
                let tools = if ctx.allow_exec {
                    "Read,Edit,Write,Grep,Glob,Bash"
                } else {
                    "Read,Edit,Write,Grep,Glob"
                };
                args.extend([
                    "--tools".to_string(),
                    tools.to_string(),
                    "--permission-mode".to_string(),
                    "bypassPermissions".to_string(),
                    "--disallowedTools".to_string(),
                    "Bash(git commit*),Bash(git push*),Bash(git reset*),Bash(git rebase*),Bash(git checkout*)".to_string(),
                ]);
            }
        }

        if let Some(session) = &ctx.req.session_context {
            args.push("--add-dir".to_string());
            args.push(session.session_dir.display().to_string());
        }

        if let Some(schema) = &ctx.req.output_schema {
            args.push("--json-schema".to_string());
            args.push(schema.to_string());
        }

        let prompt = compose_driver_prompt(ctx.req);

        let env = vec![
            (
                "CLAUDE_CONFIG_DIR".to_string(),
                config_dir.display().to_string(),
            ),
            (
                "ANTHROPIC_BASE_URL".to_string(),
                ctx.relay_base_url.to_string(),
            ),
            ("ANTHROPIC_API_KEY".to_string(), ctx.relay_token.to_string()),
        ];

        Ok(DriverInvocation {
            program: ctx.binary.clone(),
            args,
            env,
            stdin: Some(prompt),
            output_file: None,
            vendor_session_dir: config_dir,
        })
    }

    fn parse_output(
        &self,
        stdout: &str,
        stderr: &str,
        _output_file_text: Option<&str>,
    ) -> Result<DriverOutput, AgentError> {
        let mut final_result: Option<String> = None;
        let mut assistant_chunks: Vec<String> = Vec::new();
        let mut vendor_session_id: Option<String> = None;
        let mut tool_trace = Vec::new();
        let mut budget_exhausted = extract_budget_exhausted(stderr);
        let mut parse_hits = 0usize;

        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            parse_hits += 1;

            if vendor_session_id.is_none()
                && let Some(sid) = val.get("session_id").and_then(Value::as_str)
                && !sid.is_empty()
            {
                vendor_session_id = Some(sid.to_string());
            }

            let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "result" => {
                    if let Some(subtype) = val.get("subtype").and_then(Value::as_str)
                        && extract_budget_exhausted(subtype)
                    {
                        budget_exhausted = true;
                    }
                    if let Some(text) = val.get("result").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        final_result = Some(text.to_string());
                    } else if let Some(structured) =
                        val.get("structured_output").filter(|v| !v.is_null())
                    {
                        final_result = Some(structured.to_string());
                    }
                }
                "assistant" => {
                    if let Some(blocks) = val
                        .get("message")
                        .and_then(|m| m.get("content"))
                        .and_then(Value::as_array)
                    {
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str) {
                                Some("text") => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str)
                                        && !t.is_empty()
                                    {
                                        assistant_chunks.push(t.to_string());
                                    }
                                }
                                Some("tool_use") => {
                                    let name = block
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("tool")
                                        .to_string();
                                    let args_summary = block
                                        .get("input")
                                        .map(ToString::to_string)
                                        .unwrap_or_default();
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
                }
                _ => {}
            }
        }

        let text = if let Some(res) = final_result {
            res
        } else if !assistant_chunks.is_empty() {
            assistant_chunks.join("\n")
        } else if parse_hits == 0 {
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
    fn claude_driver_prepare_and_parse_output() {
        let dir = tempfile::tempdir().unwrap();
        let req = ReviewRequest {
            task_kind: TaskKind::Develop,
            output_schema: Some(json!({"type": "object"})),
            system_prompt: "sys".into(),
            user_prompt: "fix".into(),
            ..Default::default()
        };
        let inv = ClaudeDriver
            .prepare(&DriverPrepareCtx {
                binary: "claude".into(),
                req: &req,
                relay_base_url: "http://127.0.0.1:9999",
                relay_token: "tok",
                workspace: dir.path(),
                runtime_dir: dir.path(),
                vendor_session_dir: dir.path(),
                agy_model: None,
                allow_exec: false,
                soft_timeout_secs: 60,
                is_develop: true,
            })
            .unwrap();
        assert!(
            inv.args.contains(&"--bypassPermissions".to_string())
                || inv.args.contains(&"bypassPermissions".to_string())
        );
        assert!(inv.args.contains(&"Read,Edit,Write,Grep,Glob".to_string()));
        assert!(inv.args.contains(&"--json-schema".to_string()));
        assert!(
            inv.env
                .iter()
                .any(|(k, v)| k == "ANTHROPIC_API_KEY" && v == "tok")
        );

        let ndjson = concat!(
            "{\"type\":\"assistant\",\"session_id\":\"s-1\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"part1\"},{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{\"path\":\"a.rs\"}}]}}\n",
            "{\"type\":\"result\",\"subtype\":\"error_max_turns\",\"structured_output\":{\"ok\":true}}\n"
        );
        let parsed = ClaudeDriver.parse_output(ndjson, "", None).unwrap();
        assert_eq!(parsed.vendor_session_id.as_deref(), Some("s-1"));
        assert_eq!(parsed.tool_trace.len(), 1);
        assert!(parsed.budget_exhausted);
        assert!(parsed.text.contains("true"));

        let plain = ClaudeDriver
            .parse_output("raw fallback output", "", None)
            .unwrap();
        assert_eq!(plain.text, "raw fallback output");
    }
}
