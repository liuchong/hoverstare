//! Pi coding-agent external CLI driver (`openai-chat` protocol via LoopbackRelay) (spec 22).

use std::time::Duration;

use serde_json::{Value, json};

use crate::agent::drivers::{
    CliDriver, DriverInvocation, DriverOutput, DriverPrepareCtx, compose_driver_prompt,
    extract_budget_exhausted,
};
use crate::agent::{AgentError, TaskKind, ToolCallRecord};
use crate::provider::ProtocolKind;
use crate::routing::EngineKind;
use crate::sanitize::redact_secrets;

pub struct PiDriver;

impl CliDriver for PiDriver {
    fn engine(&self) -> EngineKind {
        EngineKind::Pi
    }

    fn native_protocol(&self) -> ProtocolKind {
        ProtocolKind::OpenaiChat
    }

    fn prepare(&self, ctx: &DriverPrepareCtx<'_>) -> Result<DriverInvocation, AgentError> {
        let agent_dir = ctx.runtime_dir.join("pi-agent");
        let vendor_dir = ctx.vendor_session_dir.join("pi-state");
        std::fs::create_dir_all(&agent_dir).map_err(|e| {
            AgentError::Backend(format!(
                "failed to create isolated PI_CODING_AGENT_DIR: {e}"
            ))
        })?;
        std::fs::create_dir_all(&vendor_dir)
            .map_err(|e| AgentError::Backend(format!("failed to create isolated pi dir: {e}")))?;

        let relay_v1 = format!("{}/v1", ctx.relay_base_url.trim_end_matches('/'));
        let models_json = json!({
            "providers": {
                "hoverstare": {
                    "baseUrl": relay_v1,
                    "api": "openai-completions",
                    "apiKey": ctx.relay_token,
                    "models": [
                        {
                            "id": "hoverstare-model",
                            "name": "HoverStare Active Model"
                        }
                    ]
                }
            }
        });
        let models_path = agent_dir.join("models.json");
        std::fs::write(&models_path, models_json.to_string()).map_err(|e| {
            AgentError::Backend(format!("failed to write isolated pi models.json: {e}"))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&models_path, std::fs::Permissions::from_mode(0o600));
        }

        let tools = match ctx.req.task_kind {
            TaskKind::Review | TaskKind::Discuss | TaskKind::Reformat => "read,grep,find,ls",
            TaskKind::Develop => {
                if ctx.allow_exec {
                    "read,edit,write,grep,find,ls,bash"
                } else {
                    "read,edit,write,grep,find,ls"
                }
            }
        };

        let args = vec![
            "-p".to_string(),
            "--mode".to_string(),
            "json".to_string(),
            "--no-session".to_string(),
            "--no-extensions".to_string(),
            "--no-skills".to_string(),
            "--no-prompt-templates".to_string(),
            "--no-themes".to_string(),
            "--no-context-files".to_string(),
            "--no-approve".to_string(),
            "--offline".to_string(),
            "--provider".to_string(),
            "hoverstare".to_string(),
            "--model".to_string(),
            "hoverstare-model".to_string(),
            "--tools".to_string(),
            tools.to_string(),
        ];

        let mut prompt = compose_driver_prompt(ctx.req);
        if ctx.req.task_kind == TaskKind::Develop {
            prompt.push_str("\n\n[GIT GUARDRAIL]\nDo NOT run git commit, git push, git reset, git rebase, or git checkout. Leave edits uncommitted in the working tree.");
        }
        if let Some(schema) = &ctx.req.output_schema {
            prompt.push_str("\n\n[OUTPUT SCHEMA]\nRespond ONLY with valid JSON conforming to this JSON Schema:\n");
            prompt.push_str(&schema.to_string());
        }

        let env = vec![
            (
                "PI_CODING_AGENT_DIR".to_string(),
                agent_dir.display().to_string(),
            ),
            ("PI_OFFLINE".to_string(), "1".to_string()),
            ("PI_TELEMETRY".to_string(), "0".to_string()),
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
            output_file: None,
            vendor_session_dir: vendor_dir,
        })
    }

    fn parse_output(
        &self,
        stdout: &str,
        stderr: &str,
        _output_file_text: Option<&str>,
    ) -> Result<DriverOutput, AgentError> {
        let mut last_assistant_text: Option<String> = None;
        let mut last_error_msg: Option<String> = None;
        let mut vendor_session_id = None;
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

            let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "session" => {
                    if vendor_session_id.is_none()
                        && let Some(sid) = val.get("id").and_then(Value::as_str)
                        && !sid.is_empty()
                    {
                        vendor_session_id = Some(sid.to_string());
                    }
                }
                "message_end" | "turn_end" => {
                    if let Some(msg) = val.get("message") {
                        collect_pi_message(
                            msg,
                            &mut last_assistant_text,
                            &mut last_error_msg,
                            &mut tool_trace,
                            &mut budget_exhausted,
                        );
                    }
                }
                "agent_end" => {
                    if let Some(messages) = val.get("messages").and_then(Value::as_array) {
                        for msg in messages {
                            collect_pi_message(
                                msg,
                                &mut last_assistant_text,
                                &mut last_error_msg,
                                &mut tool_trace,
                                &mut budget_exhausted,
                            );
                        }
                    }
                }
                _ => {}
            }
        }

        let text = if let Some(t) = last_assistant_text {
            t
        } else if let Some(err) = last_error_msg {
            return Err(AgentError::Backend(format!(
                "pi agent error: {}",
                redact_secrets(&err)
            )));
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

fn collect_pi_message(
    msg: &Value,
    last_assistant_text: &mut Option<String>,
    last_error_msg: &mut Option<String>,
    tool_trace: &mut Vec<ToolCallRecord>,
    budget_exhausted: &mut bool,
) {
    if msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return;
    }

    if let Some(reason) = msg.get("stopReason").and_then(Value::as_str) {
        if extract_budget_exhausted(reason) {
            *budget_exhausted = true;
        }
        if reason.eq_ignore_ascii_case("error") {
            let err = msg
                .get("errorMessage")
                .and_then(Value::as_str)
                .unwrap_or("pi returned stopReason=error");
            if extract_budget_exhausted(err) {
                *budget_exhausted = true;
            }
            *last_error_msg = Some(err.to_string());
        }
    }

    if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
        let mut msg_texts = Vec::new();
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str)
                        && !t.trim().is_empty()
                    {
                        msg_texts.push(t.to_string());
                    }
                }
                Some("toolCall") => {
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let args_summary = block
                        .get("arguments")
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
        if !msg_texts.is_empty() {
            *last_assistant_text = Some(msg_texts.join("\n"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ReviewRequest;

    #[test]
    fn pi_driver_prepare_and_parse_output() {
        let dir = tempfile::tempdir().unwrap();
        let req = ReviewRequest {
            task_kind: TaskKind::Review,
            system_prompt: "sys".into(),
            user_prompt: "inspect diff".into(),
            ..Default::default()
        };
        let inv = PiDriver
            .prepare(&DriverPrepareCtx {
                binary: "pi".into(),
                req: &req,
                relay_base_url: "http://127.0.0.1:9292",
                relay_token: "ptok",
                workspace: dir.path(),
                runtime_dir: dir.path(),
                vendor_session_dir: dir.path(),
                agy_model: None,
                allow_exec: false,
                soft_timeout_secs: 60,
                is_develop: false,
            })
            .unwrap();
        assert!(inv.args.contains(&"--no-context-files".to_string()));
        assert!(inv.args.contains(&"--offline".to_string()));
        assert!(inv.args.contains(&"read,grep,find,ls".to_string()));
        let models_cfg = std::fs::read_to_string(dir.path().join("pi-agent/models.json")).unwrap();
        assert!(models_cfg.contains("openai-completions"));
        assert!(models_cfg.contains("ptok"));

        let ndjson = concat!(
            "{\"type\":\"session\",\"id\":\"pi-ses-1\"}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"toolUse\",\"content\":[{\"type\":\"toolCall\",\"name\":\"read\",\"arguments\":{\"path\":\"src/lib.rs\"}}]}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"stop\",\"content\":[{\"type\":\"text\",\"text\":\"{\\\"findings\\\":[]}\"}]}}\n"
        );
        let parsed = PiDriver.parse_output(ndjson, "", None).unwrap();
        assert_eq!(parsed.vendor_session_id.as_deref(), Some("pi-ses-1"));
        assert_eq!(parsed.tool_trace.len(), 1);
        assert_eq!(parsed.tool_trace[0].name, "read");
        assert_eq!(parsed.text, "{\"findings\":[]}");

        let err = PiDriver
            .parse_output(
                "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"error\",\"errorMessage\":\"401 unauthorized\",\"content\":[]}}",
                "",
                None,
            )
            .unwrap_err();
        assert!(err.to_string().contains("401 unauthorized"));
    }
}
