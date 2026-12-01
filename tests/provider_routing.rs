//! Acceptance tests for multi-provider presets, legacy synthesis, Phase 1 auth gate,
//! 3-layer routing, comment overrides, and CLI stdout/exit contracts (A01, A02, A11, A12).

use std::process::Command;

use hoverstare::agent::ReasoningOptions;
use hoverstare::config::Config;
use hoverstare::devagent::{DevCommand, parse_dev_command_with_override};
use hoverstare::devqueue::{ItemKind, QueueState};
use hoverstare::mention::{MentionCommand, parse_command_with_override};
use hoverstare::provider::{AuthMode, ProtocolKind, ProviderCatalog, ProviderPreset};
use hoverstare::routing::{
    EngineKind, RouteInputs, RouteMarker, RouteStage, parse_use_target, render_providers_table,
    resolve_route,
};

fn write_repo_config(dir: &std::path::Path, toml_body: &str) {
    let gh_dir = dir.join(".github");
    std::fs::create_dir_all(&gh_dir).unwrap();
    std::fs::write(gh_dir.join("hoverstare.toml"), toml_body).unwrap();
}

#[test]
fn a01_preset_auto_assembly_window_clamp_and_subscription_fail_fast() {
    let dir = tempfile::tempdir().unwrap();
    write_repo_config(
        dir.path(),
        r#"
max_diff_kb = 8000

[providers.cc]
preset = "commandcode"
api_key_env = "TEST_A01_CC_KEY"

[providers.oc]
preset = "opencode-go"
api_key_env = "TEST_A01_OC_KEY"

[routing]
default = "cc"
"#,
    );
    unsafe {
        std::env::set_var("TEST_A01_CC_KEY", "secret-cc-value-123456");
    }
    let cfg = Config::load_from_workspace(dir.path(), true).expect("config should load");
    let cc = cfg.providers.get("cc").unwrap();
    assert_eq!(cc.protocol, ProtocolKind::OpenaiChat);
    assert_eq!(cc.base_url, "https://api.commandcode.ai/provider/v1");
    assert_eq!(cc.model, "deepseek/deepseek-v4.1-flash");
    assert!(!cc.set_temperature);
    assert_eq!(cc.context_tokens, Some(1_000_000));

    let oc = cfg.providers.get("oc").unwrap();
    assert_eq!(oc.protocol, ProtocolKind::OpenaiChat);
    assert_eq!(oc.base_url, "https://opencode.ai/inference/go/v1");
    assert_eq!(oc.model, "deepseek-v4.1-flash");

    // 1M tokens * 3 bytes / 4 / 1024 ≈ 732 KB (< 8000 configured KB -> clamped).
    assert!(cfg.max_diff_kb < 8000, "max_diff_kb={}", cfg.max_diff_kb);

    // Every built-in preset populates sensible defaults.
    for preset in [
        ProviderPreset::Openai,
        ProviderPreset::OpenaiChat,
        ProviderPreset::Anthropic,
        ProviderPreset::Gemini,
        ProviderPreset::Deepseek,
        ProviderPreset::Kimi,
        ProviderPreset::Openrouter,
        ProviderPreset::Commandcode,
        ProviderPreset::OpencodeGo,
    ] {
        let d = preset.defaults();
        assert!(!d.base_url.is_empty());
        assert!(!d.api_key_env.is_empty());
        assert!(d.context_tokens >= 4096);
    }

    // Legacy single-key env synthesis works with zero [providers] config.
    let synth = ProviderCatalog::synthesize_from_env(
        |k| match k {
            "GEMINI_API_KEY" => Some("gem-key-xyz".to_string()),
            _ => None,
        },
        "gemini-2.5-pro",
        "gemini-2.5-flash",
        Some(1_000_000),
        true,
        ReasoningOptions::default(),
    )
    .expect("legacy GEMINI_API_KEY should synthesize default profile");
    let def = synth.get("default").unwrap();
    assert_eq!(def.protocol, ProtocolKind::Gemini);
    assert_eq!(def.api_key_env, "GEMINI_API_KEY");
    assert_eq!(def.auth, AuthMode::ApiKey);

    // Phase 1 subscription fail-fast rejection.
    let sub_dir = tempfile::tempdir().unwrap();
    write_repo_config(
        sub_dir.path(),
        r#"
[providers.sub]
preset = "anthropic"
auth = "subscription"
"#,
    );
    let err = Config::load_from_workspace(sub_dir.path(), false).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("subscription"), "{msg}");
    assert!(msg.contains("Phase 2"), "{msg}");

    unsafe {
        std::env::remove_var("TEST_A01_CC_KEY");
    }
}

#[test]
fn a02_a11_three_layer_routing_stage_isolation_and_redacted_providers_table() {
    let dir = tempfile::tempdir().unwrap();
    write_repo_config(
        dir.path(),
        r#"
[providers.cc_ds]
preset = "commandcode"
api_key_env = "TEST_A02_CC_KEY"

[providers.opencode_ds]
preset = "opencode-go"
api_key_env = "TEST_A02_OC_KEY"

[providers.missing_prof]
preset = "anthropic"
api_key_env = "TEST_A02_UNSET_VAR"

[routing]
default = "builtin@cc_ds"
fallback = ["opencode_ds"]
review = "builtin@cc_ds"
develop = "claude@opencode_ds"
explain = "codex@cc_ds"
reformat = "builtin@opencode_ds"
"#,
    );
    unsafe {
        std::env::set_var("TEST_A02_CC_KEY", "sk-secret-cc-DO-NOT-PRINT-ME");
        std::env::set_var("TEST_A02_OC_KEY", "sk-secret-oc-DO-NOT-PRINT-ME");
        std::env::remove_var("TEST_A02_MISSING_KEY");
    }
    let cfg = Config::load_from_workspace(dir.path(), true).unwrap();

    // Free mixing per stage without crosstalk (A11).
    let rev = resolve_route(&cfg, RouteStage::Review, &RouteInputs::default()).unwrap();
    let dev = resolve_route(&cfg, RouteStage::Develop, &RouteInputs::default()).unwrap();
    let exp = resolve_route(&cfg, RouteStage::Explain, &RouteInputs::default()).unwrap();
    let refmt = resolve_route(&cfg, RouteStage::Reformat, &RouteInputs::default()).unwrap();
    assert_eq!(rev.engine, EngineKind::Builtin);
    assert_eq!(rev.primary.profile.name, "cc_ds");
    assert_eq!(dev.engine, EngineKind::Claude);
    assert_eq!(dev.primary.profile.name, "opencode_ds");
    assert_eq!(exp.engine, EngineKind::Codex);
    assert_eq!(exp.primary.profile.name, "cc_ds");
    assert_eq!(refmt.engine, EngineKind::Builtin);
    assert_eq!(refmt.primary.profile.name, "opencode_ds");

    // Layer priority: CLI > one_shot > thread_marker > env > toml (A02).
    let marker = RouteMarker {
        engine: Some(EngineKind::Claude),
        provider: Some("opencode_ds".into()),
        reset: false,
    };
    let inputs = RouteInputs {
        env_route: Some("agy@cc_ds"),
        thread_marker: Some(&marker),
        one_shot_route: Some("codex@cc_ds"),
        cli_route: Some("builtin@opencode_ds"),
        ..Default::default()
    };
    let won_cli = resolve_route(&cfg, RouteStage::Develop, &inputs).unwrap();
    assert_eq!(won_cli.engine, EngineKind::Builtin);
    assert_eq!(won_cli.primary.profile.name, "opencode_ds");

    let won_oneshot = resolve_route(
        &cfg,
        RouteStage::Develop,
        &RouteInputs {
            env_route: Some("agy@cc_ds"),
            thread_marker: Some(&marker),
            one_shot_route: Some("codex@cc_ds"),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(won_oneshot.engine, EngineKind::Codex);
    assert_eq!(won_oneshot.primary.profile.name, "cc_ds");

    let won_marker = resolve_route(
        &cfg,
        RouteStage::Develop,
        &RouteInputs {
            env_route: Some("agy@cc_ds"),
            thread_marker: Some(&marker),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(won_marker.engine, EngineKind::Claude);
    assert_eq!(won_marker.primary.profile.name, "opencode_ds");

    // `use` validation & queue item single-shot route retention (T04).
    let parsed_use =
        parse_use_target("claude@opencode_ds", &cfg.providers, &cfg.routing.default).unwrap();
    assert_eq!(parsed_use.engine, Some(EngineKind::Claude));
    assert_eq!(parsed_use.provider.as_deref(), Some("opencode_ds"));
    assert!(!parsed_use.reset);
    let rendered_marker = parsed_use.render();
    assert_eq!(
        RouteMarker::latest_from_bodies([rendered_marker.as_str()].into_iter()),
        Some(parsed_use.clone())
    );

    let (cmd1, over1) =
        parse_dev_command_with_override("@hoverstare --with codex@cc_ds fix bug X").unwrap();
    assert_eq!(cmd1, DevCommand::Task("fix bug X".into()));
    assert_eq!(over1.route.as_deref(), Some("codex@cc_ds"));
    let (cmd2, _) = parse_dev_command_with_override("@hoverstare providers").unwrap();
    assert_eq!(cmd2, DevCommand::Providers);
    let (cmd3, over3) =
        parse_command_with_override("@hoverstare --with claude@cc_ds review").unwrap();
    assert_eq!(cmd3, MentionCommand::Review);
    assert_eq!(over3.route.as_deref(), Some("claude@cc_ds"));

    let mut q = QueueState::new();
    q.enqueue_with_route(10, ItemKind::Human, "fix bug X", over1.route.clone())
        .unwrap();
    q.enqueue_with_route(11, ItemKind::Human, "next task", None)
        .unwrap();
    let roundtrip: QueueState = QueueState::parse(&q.render()).unwrap();
    assert_eq!(roundtrip.items[0].route.as_deref(), Some("codex@cc_ds"));
    assert_eq!(roundtrip.items[1].route, None);

    // `@hoverstare providers` redaction (T05).
    let table = render_providers_table(&cfg, Some(&marker));
    assert!(table.contains("cc_ds"));
    assert!(table.contains("opencode_ds"));
    assert!(table.contains("ready"));
    assert!(table.contains("missing:TEST_A02_UNSET_VAR"));
    assert!(!table.contains("sk-secret-cc"));
    assert!(!table.contains("sk-secret-oc"));
    assert!(!table.contains("DO-NOT-PRINT-ME"));

    unsafe {
        std::env::remove_var("TEST_A02_CC_KEY");
        std::env::remove_var("TEST_A02_OC_KEY");
    }
}

#[test]
fn a12_binary_config_exit_1_and_providers_stdout_no_secret_leak() {
    let bin = env!("CARGO_BIN_EXE_hoverstare");

    // Missing credentials for review exits 1 without leaking any secret value.
    let dir = tempfile::tempdir().unwrap();
    write_repo_config(
        dir.path(),
        r#"
[providers.bad]
preset = "commandcode"
api_key_env = "NON_EXISTENT_ENV_VAR_XYZ"
"#,
    );
    let out = Command::new(bin)
        .arg("review")
        .env_clear()
        .env("GITHUB_WORKSPACE", dir.path())
        .env("UNRELATED_SECRET", "super-secret-value-never-echo")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!combined.contains("super-secret-value-never-echo"));

    // `hoverstare providers` reads config without requiring key and prints table on stdout.
    let out_p = Command::new(bin)
        .arg("providers")
        .env_clear()
        .env("GITHUB_WORKSPACE", dir.path())
        .env("GITHUB_ACTIONS", "true")
        .output()
        .unwrap();
    assert_eq!(out_p.status.code(), Some(0));
    let stdout_p = String::from_utf8_lossy(&out_p.stdout);
    assert!(stdout_p.contains("bad"));
    assert!(stdout_p.contains("missing:NON_EXISTENT_ENV_VAR_XYZ"));
}

#[test]
fn a02_action_and_workflow_strip_route_flags_route_correctly() {
    use std::path::Path;
    use std::process::Command;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let action_yml = std::fs::read_to_string(root.join("action.yml")).unwrap();
    let workflow_yml =
        std::fs::read_to_string(root.join(".github/workflows/hoverstare.yml")).unwrap();

    for (name, content) in [
        ("action.yml", &action_yml),
        ("hoverstare.yml", &workflow_yml),
    ] {
        let start = content
            .find("strip_route_flags() {")
            .unwrap_or_else(|| panic!("{name} missing strip_route_flags()"));
        let rest = &content[start..];
        let end = rest
            .find("\n        }\n")
            .or_else(|| rest.find("\n          }\n"))
            .unwrap_or_else(|| panic!("{name} strip_route_flags closing brace not found"));
        let fn_def = &rest[..end + "\n          }\n".len()];
        // Normalize indentation so bash parses cleanly.
        let normalized = fn_def
            .replace("\n          ", "\n")
            .replace("\n        ", "\n");

        let script = format!(
            r#"
{normalized}
route_pr_comment() {{
  local body="$1"
  local after word
  after=$(printf '%s\n' "$body" | {{ grep -oE '@hoverstare.*' || true; }} | head -1)
  after="${{after#@hoverstare}}"
  word=$(strip_route_flags "$after" | tr '[:upper:]' '[:lower:]')
  if [ -z "$word" ] || [ "$word" = "review" ] || [ "$word" = "explain" ] || [ "$word" = "help" ] || [ "$word" = "/help" ] || [ "$word" = "providers" ] || [ "$word" = "use" ]; then
    printf 'mention'
  else
    printf 'develop'
  fi
}}
for line in \
  "@hoverstare --with claude@cc-ds review" \
  "@hoverstare --with codex@cc-ds fix auth bug" \
  "@hoverstare --provider=opencode-ds providers" \
  "@hoverstare --agent claude --provider cc-ds use opencode-ds" \
  "@hoverstare --with=builtin explain" \
  "@hoverstare --with claude@cc-ds"
do
  printf '%s => %s\n' "$line" "$(route_pr_comment "$line")"
done
"#
        );

        let out = Command::new("bash")
            .args(["-euo", "pipefail", "-c", &script])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name} bash check failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("@hoverstare --with claude@cc-ds review => mention"),
            "{stdout}"
        );
        assert!(
            stdout.contains("@hoverstare --with codex@cc-ds fix auth bug => develop"),
            "{stdout}"
        );
        assert!(
            stdout.contains("@hoverstare --provider=opencode-ds providers => mention"),
            "{stdout}"
        );
        assert!(
            stdout
                .contains("@hoverstare --agent claude --provider cc-ds use opencode-ds => mention"),
            "{stdout}"
        );
        assert!(
            stdout.contains("@hoverstare --with=builtin explain => mention"),
            "{stdout}"
        );
        assert!(
            stdout.contains("@hoverstare --with claude@cc-ds => mention"),
            "{stdout}"
        );
    }
}

#[tokio::test]
async fn mention_providers_use_and_help_commands_via_httpmock() {
    use hoverstare::event::MentionEvent;
    use hoverstare::mention::run_mention_event;
    use httpmock::prelude::*;

    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".github")).unwrap();
    std::fs::write(
        dir.path().join(".github/hoverstare.toml"),
        r#"
[providers.cc-ds]
preset = "commandcode"
api_key_env = "TEST_MENTION_CC_KEY"

[providers.opencode-ds]
preset = "opencode-go"
api_key_env = "TEST_MENTION_OC_KEY"

[routing]
default = "cc-ds"
fallback = ["opencode-ds"]
"#,
    )
    .unwrap();

    unsafe {
        std::env::set_var("TEST_MENTION_CC_KEY", "dummy-mention-value");
        std::env::set_var("GITHUB_TOKEN", "ghs_test_token_12345678");
        std::env::set_var("GITHUB_API_URL", server.base_url());
    }

    let react_mock = server.mock(|when, then| {
        when.method(POST)
            .path_matches(regex::Regex::new(r"/repos/o/r/issues/comments/\d+/reactions").unwrap());
        then.status(201).json_body(serde_json::json!({"id": 1}));
    });
    let comments_get = server.mock(|when, then| {
        when.method(GET).path("/repos/o/r/issues/7/comments");
        then.status(200).json_body(serde_json::json!([]));
    });
    let comments_post = server.mock(|when, then| {
        when.method(POST).path("/repos/o/r/issues/7/comments");
        then.status(201)
            .json_body(serde_json::json!({"id": 99, "body": "ok"}));
    });

    let cfg = Config::load_from_workspace(dir.path(), false).unwrap();

    for body in [
        "@hoverstare help",
        "@hoverstare providers",
        "@hoverstare use codex@opencode-ds",
        "@hoverstare use default",
    ] {
        let ev = MentionEvent {
            repo: "o/r".into(),
            pr_number: 7,
            comment_id: 101,
            body: body.into(),
            author_association: "OWNER".into(),
            author: "alice".into(),
            user_type: "User".into(),
            in_reply_to: None,
        };
        let out = run_mention_event(&cfg, &ev).await.unwrap();
        assert!(matches!(
            out,
            hoverstare::orchestrator::Outcome::Published { .. }
        ));
    }

    // Invalid target posts error comment and returns Err.
    let bad_ev = MentionEvent {
        repo: "o/r".into(),
        pr_number: 7,
        comment_id: 102,
        body: "@hoverstare use missing-profile".into(),
        author_association: "OWNER".into(),
        author: "alice".into(),
        user_type: "User".into(),
        in_reply_to: None,
    };
    assert!(run_mention_event(&cfg, &bad_ev).await.is_err());

    assert!(react_mock.calls() >= 4);
    assert!(comments_get.calls() >= 1);
    assert!(comments_post.calls() >= 5);

    // Also exercise CLI subcommands: `--help`, `rules list`, `session export/import` errors.
    let bin = env!("CARGO_BIN_EXE_hoverstare");
    assert_eq!(
        std::process::Command::new(bin)
            .arg("--help")
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        std::process::Command::new(bin)
            .args(["help"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        std::process::Command::new(bin)
            .args(["rules", "list"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        std::process::Command::new(bin)
            .args(["rules", "check", "src/main.rs"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        std::process::Command::new(bin)
            .args(["review", "--preview", "--agent", "bogus-agent"])
            .env("GITHUB_WORKSPACE", dir.path())
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        std::process::Command::new(bin)
            .args([
                "session",
                "import",
                "--scope",
                "pr-1",
                "--in",
                "/nonexistent/bundle.tar.gz"
            ])
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );

    // Phase 1.5: opencode & pi route parsing & command parsing.
    let opencode_cmd =
        parse_command_with_override("@hoverstare --with opencode@cc review").unwrap();
    assert_eq!(opencode_cmd.0, MentionCommand::Review);
    assert_eq!(opencode_cmd.1.route.as_deref(), Some("opencode@cc"));
    assert_eq!(
        parse_use_target("pi@opencode-ds", &cfg.providers, "cc-ds").unwrap(),
        RouteMarker {
            engine: Some(EngineKind::Pi),
            provider: Some("opencode-ds".to_string()),
            reset: false,
        }
    );

    unsafe {
        std::env::remove_var("TEST_MENTION_CC_KEY");
        std::env::remove_var("GITHUB_TOKEN");
        std::env::remove_var("GITHUB_API_URL");
    }
}
