//! OpenCode external CLI driver (`openai-chat` protocol via LoopbackRelay) (spec 22).

use std::process::{Command, Stdio};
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

pub struct OpencodeDriver;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct OpencodeRunFlags {
    standalone: bool,
    archived: bool,
    pure: bool,
}

impl OpencodeRunFlags {
    fn from_help(help_text: &str) -> Self {
        Self {
            standalone: help_text.contains("--standalone"),
            archived: help_text.contains("--archived"),
            pure: help_text.contains("--pure"),
        }
    }
}

fn probe_opencode_run_flags(binary: &str, runtime_dir: &std::path::Path) -> OpencodeRunFlags {
    let mut cmd = Command::new(binary);
    cmd.args(["run", "--help"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .env(
            "PATH",
            std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string()),
        )
        .env("HOME", runtime_dir)
        .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
        .env("OPENCODE_DISABLE_MODELS_FETCH", "1");
    let Ok(out) = cmd.output() else {
        return OpencodeRunFlags::default();
    };
    if !out.status.success() {
        return OpencodeRunFlags::default();
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    OpencodeRunFlags::from_help(&combined)
}

impl CliDriver for OpencodeDriver {
    fn engine(&self) -> EngineKind {
        EngineKind::Opencode
    }

    fn native_protocol(&self) -> ProtocolKind {
        ProtocolKind::OpenaiChat
    }

    fn prepare(&self, ctx: &DriverPrepareCtx<'_>) -> Result<DriverInvocation, AgentError> {
        let opencode_state = ctx.vendor_session_dir.join("opencode-state");
        let data_dir = opencode_state.join("data");
        let state_dir = opencode_state.join("state");
        let config_dir = ctx.runtime_dir.join("opencode-config");
        let cache_dir = ctx.runtime_dir.join("opencode-cache");
        for dir in [&data_dir, &state_dir, &config_dir, &cache_dir] {
            std::fs::create_dir_all(dir).map_err(|e| {
                AgentError::Backend(format!("failed to create isolated opencode dir: {e}"))
            })?;
        }

        let is_read_only = matches!(
            ctx.req.task_kind,
            TaskKind::Review | TaskKind::Discuss | TaskKind::Reformat
        );

        let permission = if is_read_only {
            json!({
                "read": "allow",
                "grep": "allow",
                "glob": "allow",
                "list": "allow",
                "webfetch": "deny",
                "websearch": "deny",
                "external_directory": "deny",
                "edit": "deny",
                "bash": "deny"
            })
        } else if ctx.allow_exec {
            json!({
                "read": "allow",
                "grep": "allow",
                "glob": "allow",
                "list": "allow",
                "webfetch": "deny",
                "websearch": "deny",
                "external_directory": "deny",
                "edit": "allow",
                "bash": {
                    "*": "allow",
                    "git commit*": "deny",
                    "git push*": "deny",
                    "git reset*": "deny",
                    "git rebase*": "deny",
                    "git checkout*": "deny"
                }
            })
        } else {
            json!({
                "read": "allow",
                "grep": "allow",
                "glob": "allow",
                "list": "allow",
                "webfetch": "deny",
                "websearch": "deny",
                "external_directory": "deny",
                "edit": "allow",
                "bash": "deny"
            })
        };

        let relay_v1 = format!("{}/v1", ctx.relay_base_url.trim_end_matches('/'));
        let opencode_cfg = json!({
            "$schema": "https://opencode.ai/config.json",
            "provider": {
                "hoverstare": {
                    "npm": "@ai-sdk/openai-compatible",
                    "name": "HoverStare Relay",
                    "options": {
                        "baseURL": relay_v1,
                        "apiKey": "{env:HOVERSTARE_RELAY_TOKEN}"
                    },
                    "models": {
                        "hoverstare-model": {
                            "name": "HoverStare Active Model"
                        }
                    }
                }
            },
            "model": "hoverstare/hoverstare-model",
            "permission": permission
        });
        let cfg_path = config_dir.join("opencode.json");
        std::fs::write(&cfg_path, opencode_cfg.to_string()).map_err(|e| {
            AgentError::Backend(format!("failed to write isolated opencode.json: {e}"))
        })?;

        let flags = probe_opencode_run_flags(&ctx.binary, ctx.runtime_dir);
        let mut args = vec![
            "run".to_string(),
            "--format".to_string(),
            "json".to_string(),
            "-m".to_string(),
            "hoverstare/hoverstare-model".to_string(),
        ];
        if flags.standalone {
            args.push("--standalone".to_string());
        }
        if flags.archived {
            args.push("--archived".to_string());
        }
        if flags.pure {
            args.push("--pure".to_string());
        }
        if !is_read_only {
            args.push("--auto".to_string());
        }

        let mut prompt = compose_driver_prompt(ctx.req);
        if !is_read_only {
            prompt.push_str("\n\n[GIT GUARDRAIL]\nDo NOT run git commit, git push, git reset, git rebase, or git checkout. Leave edits uncommitted in the working tree.");
        }
        if let Some(schema) = &ctx.req.output_schema {
            prompt.push_str("\n\n[OUTPUT SCHEMA]\nRespond ONLY with valid JSON conforming to this JSON Schema:\n");
            prompt.push_str(&schema.to_string());
        }

        let env = vec![
            (
                "OPENCODE_CONFIG".to_string(),
                cfg_path.display().to_string(),
            ),
            (
                "OPENCODE_CONFIG_DIR".to_string(),
                config_dir.display().to_string(),
            ),
            (
                "XDG_CONFIG_HOME".to_string(),
                config_dir.display().to_string(),
            ),
            ("XDG_DATA_HOME".to_string(), data_dir.display().to_string()),
            (
                "XDG_STATE_HOME".to_string(),
                state_dir.display().to_string(),
            ),
            (
                "XDG_CACHE_HOME".to_string(),
                cache_dir.display().to_string(),
            ),
            (
                "OPENCODE_CONFIG_PROJECT_DISABLE".to_string(),
                "1".to_string(),
            ),
            (
                "OPENCODE_DISABLE_PROJECT_CONFIG".to_string(),
                "1".to_string(),
            ),
            (
                "OPENCODE_DISABLE_CLAUDE_CODE_SKILLS".to_string(),
                "1".to_string(),
            ),
            ("OPENCODE_DISABLE_AUTOUPDATE".to_string(), "1".to_string()),
            ("OPENCODE_DISABLE_MODELS_FETCH".to_string(), "1".to_string()),
            ("OPENCODE_DISABLE_FREE_MODELS".to_string(), "1".to_string()),
            ("OPENCODE_FILEWATCHER_DISABLE".to_string(), "1".to_string()),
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
            vendor_session_dir: opencode_state,
        })
    }

    fn parse_output(
        &self,
        stdout: &str,
        stderr: &str,
        _output_file_text: Option<&str>,
    ) -> Result<DriverOutput, AgentError> {
        let mut text_chunks = Vec::new();
        let mut vendor_session_id = None;
        let mut tool_trace = Vec::new();
        let mut error_msg: Option<String> = None;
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
                && let Some(sid) = val
                    .get("sessionID")
                    .or_else(|| val.get("session_id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            {
                vendor_session_id = Some(sid.to_string());
            }

            let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "text" => {
                    if let Some(t) = val
                        .get("part")
                        .and_then(|p| p.get("text"))
                        .or_else(|| val.get("text"))
                        .and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        text_chunks.push(t.to_string());
                    }
                }
                "tool_use" => {
                    let part = val.get("part").unwrap_or(&val);
                    let name = part
                        .get("tool")
                        .or_else(|| part.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let args_summary = part
                        .get("state")
                        .and_then(|s| s.get("input"))
                        .or_else(|| part.get("input"))
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    tool_trace.push(ToolCallRecord {
                        name,
                        args_summary,
                        duration: Duration::default(),
                        result_bytes: 0,
                    });
                }
                "step_finish" => {
                    if let Some(reason) = val
                        .get("part")
                        .and_then(|p| p.get("reason"))
                        .and_then(Value::as_str)
                        && extract_budget_exhausted(reason)
                    {
                        budget_exhausted = true;
                    }
                }
                "error" => {
                    let msg = val
                        .get("error")
                        .and_then(|e| {
                            e.get("data")
                                .and_then(|d| d.get("message"))
                                .and_then(Value::as_str)
                                .or_else(|| e.get("message").and_then(Value::as_str))
                                .or_else(|| e.as_str())
                        })
                        .or_else(|| val.get("message").and_then(Value::as_str))
                        .unwrap_or("opencode returned an error event");
                    if extract_budget_exhausted(msg) {
                        budget_exhausted = true;
                    }
                    error_msg = Some(msg.to_string());
                }
                _ => {}
            }
        }

        let text = if !text_chunks.is_empty() {
            text_chunks.join("\n")
        } else if let Some(err) = error_msg {
            return Err(AgentError::Backend(format!(
                "opencode error: {}",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ReviewRequest;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn opencode_driver_prepare_and_parse_output() {
        let dir = tempfile::tempdir().unwrap();
        let req = ReviewRequest {
            task_kind: TaskKind::Review,
            system_prompt: "sys".into(),
            user_prompt: "inspect diff".into(),
            output_schema: Some(json!({"type": "object"})),
            ..Default::default()
        };
        let inv = OpencodeDriver
            .prepare(&DriverPrepareCtx {
                binary: "/nonexistent/opencode-stub".into(),
                req: &req,
                relay_base_url: "http://127.0.0.1:9191",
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
        assert!(inv.args.contains(&"run".to_string()));
        assert!(inv.args.contains(&"--format".to_string()));
        assert!(inv.args.contains(&"json".to_string()));
        assert!(!inv.args.contains(&"--standalone".to_string()));
        assert!(!inv.args.contains(&"--auto".to_string()));
        assert!(
            inv.env
                .iter()
                .any(|(k, v)| k == "OPENCODE_DISABLE_PROJECT_CONFIG" && v == "1")
        );
        let cfg =
            std::fs::read_to_string(dir.path().join("opencode-config/opencode.json")).unwrap();
        assert!(cfg.contains("@ai-sdk/openai-compatible"));
        assert!(cfg.contains("{env:HOVERSTARE_RELAY_TOKEN}"));
        assert!(cfg.contains("\"permission\":"));
        assert!(cfg.contains("\"edit\":\"deny\""));
        assert!(cfg.contains("\"bash\":\"deny\""));

        let ndjson = concat!(
            "{\"type\":\"step_start\",\"sessionID\":\"ses_123\"}\n",
            "{\"type\":\"tool_use\",\"sessionID\":\"ses_123\",\"part\":{\"tool\":\"read\",\"state\":{\"input\":{\"filePath\":\"src/lib.rs\"}}}}\n",
            "{\"type\":\"text\",\"sessionID\":\"ses_123\",\"part\":{\"text\":\"{\\\"findings\\\":[]}\"}}\n",
            "{\"type\":\"step_finish\",\"sessionID\":\"ses_123\",\"part\":{\"reason\":\"stop\"}}\n"
        );
        let parsed = OpencodeDriver.parse_output(ndjson, "", None).unwrap();
        assert_eq!(parsed.vendor_session_id.as_deref(), Some("ses_123"));
        assert_eq!(parsed.tool_trace.len(), 1);
        assert_eq!(parsed.tool_trace[0].name, "read");
        assert_eq!(parsed.text, "{\"findings\":[]}");

        let err = OpencodeDriver
            .parse_output(
                "{\"type\":\"error\",\"error\":{\"message\":\"unauthorized token\"}}",
                "",
                None,
            )
            .unwrap_err();
        assert!(err.to_string().contains("unauthorized"));
    }

    #[cfg(unix)]
    #[test]
    fn opencode_driver_probes_version_flags_and_develop_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let bin_1x = dir.path().join("opencode-1x");
        std::fs::write(&bin_1x, "#!/bin/sh\necho '--format --pure --auto'\n").unwrap();
        std::fs::set_permissions(&bin_1x, std::fs::Permissions::from_mode(0o755)).unwrap();

        let bin_2x = dir.path().join("opencode-2x");
        std::fs::write(
            &bin_2x,
            "#!/bin/sh\necho '--standalone --archived --format --auto'\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin_2x, std::fs::Permissions::from_mode(0o755)).unwrap();

        let req = ReviewRequest {
            task_kind: TaskKind::Develop,
            system_prompt: "sys".into(),
            user_prompt: "fix bug".into(),
            ..Default::default()
        };
        let inv1 = OpencodeDriver
            .prepare(&DriverPrepareCtx {
                binary: bin_1x.display().to_string(),
                req: &req,
                relay_base_url: "http://127.0.0.1:9191",
                relay_token: "rtok",
                workspace: dir.path(),
                runtime_dir: dir.path(),
                vendor_session_dir: dir.path(),
                agy_model: None,
                allow_exec: true,
                soft_timeout_secs: 60,
                is_develop: true,
            })
            .unwrap();
        assert!(inv1.args.contains(&"--pure".to_string()));
        assert!(inv1.args.contains(&"--auto".to_string()));
        assert!(!inv1.args.contains(&"--standalone".to_string()));
        assert!(!inv1.args.contains(&"--archived".to_string()));

        let inv2 = OpencodeDriver
            .prepare(&DriverPrepareCtx {
                binary: bin_2x.display().to_string(),
                req: &req,
                relay_base_url: "http://127.0.0.1:9191",
                relay_token: "rtok",
                workspace: dir.path(),
                runtime_dir: dir.path(),
                vendor_session_dir: dir.path(),
                agy_model: None,
                allow_exec: true,
                soft_timeout_secs: 60,
                is_develop: true,
            })
            .unwrap();
        assert!(inv2.args.contains(&"--standalone".to_string()));
        assert!(inv2.args.contains(&"--archived".to_string()));
        assert!(!inv2.args.contains(&"--pure".to_string()));

        let cfg =
            std::fs::read_to_string(dir.path().join("opencode-config/opencode.json")).unwrap();
        assert!(cfg.contains("git commit*"));
    }
}
