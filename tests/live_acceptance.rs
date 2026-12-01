//! Live API acceptance tests (`#[ignore]`):
//! - `A13`: Command Code (`preset = "commandcode"`, `deepseek/deepseek-v4.1-flash`) as primary
//! - `A14`: OpenCode Go (`preset = "opencode-go"`, `deepseek-v4.1-flash`) ONLY for switch & failover
//!
//! Run with:
//! `bash -c 'set -a; source ~/.local/state/hoverstare/acceptance.env; set +a; cargo test --test live_acceptance -- --ignored --nocapture'`

use std::time::Duration;

use httpmock::prelude::*;
use serde_json::{Value, json};

use hoverstare::agent::cli_backend::CliBackend;
use hoverstare::agent::native_client::BuiltinBackend;
use hoverstare::agent::tools::ToolShared;
use hoverstare::agent::{AgentBackend, Budget, ReviewRequest, TaskKind, ToolRegistry};
use hoverstare::config::Config;
use hoverstare::provider::{AuthMode, ProtocolKind, ProviderProfile};
use hoverstare::relay::{RelayConfig, RelayHandle};
use hoverstare::routing::{EngineKind, RouteInputs, RouteMarker, RouteStage, resolve_route};

fn has_command(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

#[tokio::test]
#[ignore]
async fn live_a13_commandcode_primary_builtin_relay_and_cli() {
    let key = std::env::var("HOVERSTARE_COMMANDCODE_API_KEY")
        .expect("HOVERSTARE_COMMANDCODE_API_KEY must be sourced for live A13");
    assert!(!key.trim().is_empty());

    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("hello.txt"), "commandcode-live-token-42\n").unwrap();
    let gh_dir = ws.path().join(".github");
    std::fs::create_dir_all(&gh_dir).unwrap();
    std::fs::write(
        gh_dir.join("hoverstare.toml"),
        r#"
[providers.cc_ds]
preset = "commandcode"
api_key_env = "HOVERSTARE_COMMANDCODE_API_KEY"

[routing]
default = "builtin@cc_ds"
"#,
    )
    .unwrap();
    let cfg = Config::load_from_workspace(ws.path(), true).unwrap();
    let cc_profile = cfg.providers.get("cc_ds").unwrap().clone();

    // 1. BuiltinBackend against real Command Code (`deepseek/deepseek-v4.1-flash`)
    let backend =
        BuiltinBackend::from_profiles(&cfg, vec![cc_profile.clone()], None, 0, false).unwrap();
    let shared = ToolShared::new(ws.path().to_path_buf(), "HEAD", 6);
    let run = backend
        .review(ReviewRequest {
            system_prompt:
                "You are concise. Use read_file on hello.txt and reply with its exact token string."
                    .into(),
            user_prompt: "Read hello.txt now.".into(),
            tools: ToolRegistry {
                shared: Some(shared),
                ..Default::default()
            },
            budget: Budget {
                max_tool_calls: 6,
                timeout: Duration::from_secs(90),
            },
            model: cc_profile.model.clone(),
            task_kind: TaskKind::Review,
            workspace: Some(ws.path().to_path_buf()),
            ..Default::default()
        })
        .await
        .expect("A13 BuiltinBackend call to Command Code failed");
    assert!(
        run.raw_output.contains("commandcode-live-token-42") || !run.raw_output.trim().is_empty(),
        "unexpected empty output: {}",
        run.raw_output
    );
    assert!(
        run.usage.output_tokens > 0,
        "expected usage tokens from Command Code"
    );
    assert_eq!(run.active_provider, "cc_ds");

    // 2. LoopbackRelay cross-protocol endpoints (Anthropic + Gemini + Responses -> Command Code OpenAI-Chat)
    let mut relay = RelayHandle::start(RelayConfig {
        profiles: vec![cc_profile.clone()],
        timeout: Duration::from_secs(90),
        max_api_calls: Some(6),
    })
    .await
    .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Anthropic -> Command Code
    let ant_resp = client
        .post(format!("{}/v1/messages", relay.base_url()))
        .header("x-api-key", relay.auth_token())
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "Reply with exactly: PONG_ANT"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ant_resp.status().as_u16(), 200);
    let ant_json: Value = ant_resp.json().await.unwrap();
    assert!(
        !ant_json["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .is_empty(),
        "{ant_json}"
    );

    // Gemini -> Command Code
    let gem_resp = client
        .post(format!(
            "{}/v1beta/models/gemini-2.5-pro:generateContent",
            relay.base_url()
        ))
        .header("x-goog-api-key", relay.auth_token())
        .json(&json!({
            "contents": [{"role": "user", "parts": [{"text": "Reply with exactly: PONG_GEM"}]}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(gem_resp.status().as_u16(), 200);
    let gem_json: Value = gem_resp.json().await.unwrap();
    assert!(
        !gem_json["candidates"][0]["content"]["parts"][0]["text"]
            .as_str()
            .unwrap_or("")
            .is_empty(),
        "{gem_json}"
    );
    relay.shutdown();

    // 3. Real installed CLI end-to-end through LoopbackRelay -> Command Code
    if has_command("claude") {
        let claude_be = CliBackend::new(
            EngineKind::Claude,
            "claude".to_string(),
            vec![cc_profile.clone()],
            None,
            false,
        )
        .unwrap();
        let cli_run = claude_be
            .review(ReviewRequest {
                system_prompt: "Reply briefly without unnecessary explanation.".into(),
                user_prompt: "Reply with the single word LIVE_CLAUDE_OK.".into(),
                budget: Budget {
                    max_tool_calls: 4,
                    timeout: Duration::from_secs(90),
                },
                task_kind: TaskKind::Review,
                workspace: Some(ws.path().to_path_buf()),
                ..Default::default()
            })
            .await
            .expect("A13 real claude CLI via LoopbackRelay -> Command Code failed");
        assert!(!cli_run.raw_output.trim().is_empty());
        assert_eq!(cli_run.active_engine, "claude");
        assert_eq!(cli_run.active_provider, "cc_ds");
    }

    if has_command("codex") {
        let codex_be = CliBackend::new(
            EngineKind::Codex,
            "codex".to_string(),
            vec![cc_profile.clone()],
            None,
            false,
        )
        .unwrap();
        let codex_run = codex_be
            .review(ReviewRequest {
                system_prompt: "Reply concisely with no tool calls.".into(),
                user_prompt: "Reply with the single word LIVE_CODEX_OK.".into(),
                budget: Budget {
                    max_tool_calls: 4,
                    timeout: Duration::from_secs(90),
                },
                task_kind: TaskKind::Review,
                workspace: Some(ws.path().to_path_buf()),
                ..Default::default()
            })
            .await
            .expect("A13 real codex CLI via LoopbackRelay -> Command Code failed");
        assert!(!codex_run.raw_output.trim().is_empty());
        assert_eq!(codex_run.active_engine, "codex");
        assert_eq!(codex_run.active_provider, "cc_ds");
    }

    let find_bin = |name: &str, fallbacks: &[&str]| -> Option<String> {
        if has_command(name) {
            return Some(name.to_string());
        }
        if let Ok(home) = std::env::var("HOME") {
            for rel in fallbacks {
                let candidate = std::path::PathBuf::from(&home).join(rel);
                if candidate.is_file() {
                    return Some(candidate.display().to_string());
                }
            }
        }
        None
    };

    if let Some(agy_bin) = find_bin("agy", &[".local/bin/agy"]) {
        let agy_be = CliBackend::new(
            EngineKind::Agy,
            agy_bin,
            vec![cc_profile.clone()],
            None,
            false,
        )
        .unwrap();
        let agy_run = agy_be
            .review(ReviewRequest {
                system_prompt: "Reply concisely with no file edits.".into(),
                user_prompt: "Reply with the single word LIVE_AGY_OK.".into(),
                budget: Budget {
                    max_tool_calls: 4,
                    timeout: Duration::from_secs(90),
                },
                task_kind: TaskKind::Review,
                workspace: Some(ws.path().to_path_buf()),
                ..Default::default()
            })
            .await
            .expect("A13 real agy CLI via LoopbackRelay -> Command Code failed");
        assert!(!agy_run.raw_output.trim().is_empty());
        assert_eq!(agy_run.active_engine, "agy");
        assert_eq!(agy_run.active_provider, "cc_ds");
    }

    if let Some(opencode_bin) = find_bin("opencode", &[".opencode/bin/opencode"]) {
        let opencode_be = CliBackend::new(
            EngineKind::Opencode,
            opencode_bin,
            vec![cc_profile.clone()],
            None,
            false,
        )
        .unwrap();
        let opencode_run = opencode_be
            .review(ReviewRequest {
                system_prompt: "Reply concisely with no file edits.".into(),
                user_prompt: "Reply with the single word LIVE_OPENCODE_OK.".into(),
                budget: Budget {
                    max_tool_calls: 4,
                    timeout: Duration::from_secs(90),
                },
                task_kind: TaskKind::Review,
                workspace: Some(ws.path().to_path_buf()),
                ..Default::default()
            })
            .await
            .expect("A13 real opencode CLI via LoopbackRelay -> Command Code failed");
        assert!(!opencode_run.raw_output.trim().is_empty());
        assert_eq!(opencode_run.active_engine, "opencode");
        assert_eq!(opencode_run.active_provider, "cc_ds");
    }

    if let Some(pi_bin) = find_bin("pi", &[".local/bin/pi"]) {
        let pi_be = CliBackend::new(
            EngineKind::Pi,
            pi_bin,
            vec![cc_profile.clone()],
            None,
            false,
        )
        .unwrap();
        let pi_run = pi_be
            .review(ReviewRequest {
                system_prompt: "Reply concisely with no file edits.".into(),
                user_prompt: "Reply with the single word LIVE_PI_OK.".into(),
                budget: Budget {
                    max_tool_calls: 4,
                    timeout: Duration::from_secs(90),
                },
                task_kind: TaskKind::Review,
                workspace: Some(ws.path().to_path_buf()),
                ..Default::default()
            })
            .await
            .expect("A13 real pi CLI via LoopbackRelay -> Command Code failed");
        assert!(!pi_run.raw_output.trim().is_empty());
        assert_eq!(pi_run.active_engine, "pi");
        assert_eq!(pi_run.active_provider, "cc_ds");
    }
}

#[tokio::test]
#[ignore]
async fn live_a14_opencode_go_switch_and_failover() {
    let _cc_key = std::env::var("HOVERSTARE_COMMANDCODE_API_KEY")
        .expect("HOVERSTARE_COMMANDCODE_API_KEY must be set");
    let _oc_key = std::env::var("HOVERSTARE_OPENCODE_GO_API_KEY")
        .expect("HOVERSTARE_OPENCODE_GO_API_KEY must be set");

    let ws = tempfile::tempdir().unwrap();
    let gh_dir = ws.path().join(".github");
    std::fs::create_dir_all(&gh_dir).unwrap();
    std::fs::write(
        gh_dir.join("hoverstare.toml"),
        r#"
[providers.cc_ds]
preset = "commandcode"
api_key_env = "HOVERSTARE_COMMANDCODE_API_KEY"

[providers.opencode_ds]
preset = "opencode-go"
api_key_env = "HOVERSTARE_OPENCODE_GO_API_KEY"

[routing]
default = "builtin@cc_ds"
fallback = ["opencode_ds"]
"#,
    )
    .unwrap();
    let cfg = Config::load_from_workspace(ws.path(), true).unwrap();

    // 1. Dynamic switch from Command Code -> OpenCode Go
    let marker = RouteMarker {
        engine: Some(EngineKind::Builtin),
        provider: Some("opencode_ds".into()),
        reset: false,
    };
    let switched = resolve_route(
        &cfg,
        RouteStage::Review,
        &RouteInputs {
            thread_marker: Some(&marker),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(switched.primary.profile.name, "opencode_ds");
    assert_eq!(switched.effective_model, "deepseek-v4.1-flash");

    let switched_be =
        BuiltinBackend::from_profiles(&cfg, vec![switched.primary.profile.clone()], None, 0, false)
            .unwrap();
    let sw_run = switched_be
        .review(ReviewRequest {
            system_prompt: "Reply briefly.".into(),
            user_prompt: "Reply with exactly: SWITCHED_OK".into(),
            budget: Budget {
                max_tool_calls: 0,
                timeout: Duration::from_secs(90),
            },
            model: switched.effective_model,
            workspace: Some(ws.path().to_path_buf()),
            ..Default::default()
        })
        .await
        .expect("A14 switched OpenCode Go request failed");
    assert!(!sw_run.raw_output.trim().is_empty());
    assert_eq!(sw_run.active_provider, "opencode_ds");
    assert!(sw_run.usage.output_tokens > 0);

    // 2. Pre-first-byte failover from a failing primary mock -> live OpenCode Go
    let bad_primary_server = MockServer::start();
    bad_primary_server.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(503)
            .json_body(json!({"error": {"message": "simulated primary outage"}}));
    });
    let broken_primary = ProviderProfile {
        name: "broken-primary".into(),
        preset: None,
        protocol: ProtocolKind::OpenaiChat,
        base_url: bad_primary_server.base_url(),
        api_key_env: "HOVERSTARE_COMMANDCODE_API_KEY".into(),
        auth: AuthMode::ApiKey,
        auth_header: ProtocolKind::OpenaiChat.default_auth_header(),
        model: "broken-model".into(),
        reformat_model: None,
        context_tokens: Some(128_000),
        set_temperature: false,
        reasoning: Default::default(),
    };
    let oc_profile = cfg.providers.get("opencode_ds").unwrap().clone();

    let mut relay = RelayHandle::start(RelayConfig {
        profiles: vec![broken_primary, oc_profile],
        timeout: Duration::from_secs(90),
        max_api_calls: Some(4),
    })
    .await
    .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .post(format!("{}/v1/messages", relay.base_url()))
        .header("x-api-key", relay.auth_token())
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "Reply with exactly: FAILOVER_OK"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let snap = relay.snapshot();
    assert_eq!(snap.active_provider, "opencode_ds");
    assert_eq!(snap.failover_events.len(), 1);
    assert_eq!(snap.failover_events[0].from_provider, "broken-primary");
    assert_eq!(snap.failover_events[0].to_provider, "opencode_ds");
    relay.shutdown();
}
