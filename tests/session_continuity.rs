//! Acceptance tests for unified cross-engine sessions, 7-field Identity, read-only
//! vendors/, failure WIP patch preservation, restart lessons injection, and session
//! export/import archival with path traversal defense (A07, A09, A10, T15-T17).

use std::process::Command;

use serde_json::json;

use hoverstare::git::GitRepo;
use hoverstare::provider::ProtocolKind;
use hoverstare::routing::EngineKind;
use hoverstare::session::{
    FailureKind, FailureRecord, MAX_WIP_PATCH_BYTES, NotebookEvent, NotebookEventKind, SessionHub,
    WorkerIdentity,
};

#[tokio::test]
async fn a07_a09_a10_cross_engine_handoff_failure_lessons_and_export_import() {
    let root = tempfile::tempdir().unwrap();
    let repo_dir = tempfile::tempdir().unwrap();

    // Initialize tiny git repo to test WIP patch export.
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo_dir.path())
        .status()
        .unwrap();
    Command::new("git")
        .args(["config", "user.name", "t"])
        .current_dir(repo_dir.path())
        .status()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "t@e.invalid"])
        .current_dir(repo_dir.path())
        .status()
        .unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(
        repo_dir.path().join("src/foo.rs"),
        "pub fn v() -> i32 { 1 }\n",
    )
    .unwrap();
    Command::new("git")
        .args(["add", "."])
        .current_dir(repo_dir.path())
        .status()
        .unwrap();
    Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(repo_dir.path())
        .status()
        .unwrap();

    // Mutate workspace to create uncommitted WIP changes, including an accidental secret string
    // that must be redacted during WIP patch archival.
    std::fs::write(
        repo_dir.path().join("src/foo.rs"),
        "pub fn v() -> i32 { 2 }\n// debug Bearer sk-secret-in-diff-99999999\n",
    )
    .unwrap();
    let git = GitRepo::open(repo_dir.path()).unwrap();
    let (wip_patch, changed_files) = git.export_wip_patch(MAX_WIP_PATCH_BYTES).await.unwrap();
    assert!(changed_files.contains(&"src/foo.rs".to_string()));
    assert!(!wip_patch.contains("sk-secret-in-diff"));

    // Round 1 starts on `claude@cc-ds`, writes vendor log, then fails with timeout.
    let hub = SessionHub::open(Some(root.path()), "pr-99").unwrap();
    let id1 = WorkerIdentity::new(
        EngineKind::Claude,
        "deepseek/deepseek-v4.1-flash",
        "high",
        Some(1_000_000),
        "owner/repo#99",
        "claude-priv-sid-abc",
        hub.notebook_path().display().to_string(),
        "cc-ds",
        ProtocolKind::OpenaiChat,
        hub.vendor_dir(EngineKind::Claude).display().to_string(),
        repo_dir.path().display().to_string(),
    );
    let r1 = hub
        .register_run_start(EngineKind::Claude, &id1, "develop")
        .unwrap();
    assert_eq!(r1, 1);
    std::fs::write(
        hub.vendor_dir(EngineKind::Claude).join("transcript.log"),
        "claude notes",
    )
    .unwrap();

    let patch_path = hub.write_wip_patch(r1, &wip_patch).unwrap();
    assert!(patch_path.exists());
    let fail = FailureRecord {
        round: r1,
        kind: FailureKind::Timeout,
        engine: EngineKind::Claude,
        provider: "cc-ds".to_string(),
        summary: "timed out while scanning repo (token ghp_1234567890abcdef123456)".to_string(),
        raw_error: "timed out Bearer sk-raw-secret-12345".to_string(),
        changed_files: changed_files.clone(),
        wip_patch_path: Some(patch_path.display().to_string()),
        avoid_repeating: vec!["Avoid full cargo test inside CI develop round".to_string()],
        suggested_restart: "@hoverstare --with builtin@cc-ds 继续".to_string(),
    };
    hub.record_round_failure(&fail).unwrap();

    // Redacted PR/Issue failure comment contains actionable guidance without secrets.
    let comment = fail.format_failure_comment();
    assert!(comment.contains("wip-round-1.patch"), "{comment}");
    assert!(comment.contains("src/foo.rs"), "{comment}");
    assert!(!comment.contains("ghp_1234567890"));

    // Round 2 human restarts with `codex@opencode-ds`.
    let id2 = WorkerIdentity::new(
        EngineKind::Codex,
        "deepseek-v4.1-flash",
        "medium",
        Some(1_000_000),
        "owner/repo#99",
        "codex-r2",
        hub.notebook_path().display().to_string(),
        "opencode-ds",
        ProtocolKind::OpenaiChat,
        hub.vendor_dir(EngineKind::Codex).display().to_string(),
        repo_dir.path().display().to_string(),
    );
    let r2 = hub
        .register_run_start(EngineKind::Codex, &id2, "develop")
        .unwrap();
    assert_eq!(r2, 2);

    let packet = hub
        .build_context_packet(EngineKind::Codex, &id2, Some(1_000_000))
        .unwrap();
    assert!(
        packet.contains("[PREVIOUS RUN STATE & LESSONS LEARNED]"),
        "{packet}"
    );
    assert!(packet.contains("wip-round-1.patch"), "{packet}");
    assert!(packet.contains("Avoid full cargo test"), "{packet}");
    // Verify 7 canonical Identity fields present.
    for field in [
        "- program:",
        "- model:",
        "- reasoning:",
        "- context:",
        "- session:",
        "- session_id:",
        "- session_log:",
    ] {
        assert!(packet.contains(field), "missing {field} in:\n{packet}");
    }
    // Foreign vendor dir exposed read-only without secret leaks.
    assert!(packet.contains("vendors/claude"), "{packet}");
    assert!(!packet.contains("ghp_1234567890"));
    assert!(!packet.contains("sk-raw-secret"));

    // Export -> Import into fresh root succeeds cleanly and preserves files.
    let bundle = root.path().join("export-pr-99.json");
    hub.export_to(&bundle).unwrap();
    let imported_root = tempfile::tempdir().unwrap();
    let imported = SessionHub::import_from(Some(imported_root.path()), "pr-99", &bundle).unwrap();
    assert!(imported.notebook_path().exists());
    assert!(imported.handoff_path().exists());
    assert!(imported.artifacts_dir().join("wip-round-1.patch").exists());
    assert_eq!(
        std::fs::read_to_string(
            imported
                .vendor_dir(EngineKind::Claude)
                .join("transcript.log")
        )
        .unwrap(),
        "claude notes"
    );

    // Path traversal inside archive is rejected.
    let bad_bundle = root.path().join("bad.json");
    std::fs::write(
        &bad_bundle,
        json!({
            "scope": "pr-99",
            "entries": [{ "path": "../escape.txt", "text": "pwn" }]
        })
        .to_string(),
    )
    .unwrap();
    assert!(SessionHub::import_from(Some(imported_root.path()), "pr-99", &bad_bundle).is_err());

    // Recording round 2 success clears `last_failure`.
    hub.record_event(NotebookEvent::new(
        r2,
        NotebookEventKind::FailoverSwitched,
        "codex",
        "opencode-ds",
        "",
        "switched on retry",
        json!({}),
    ))
    .unwrap();
    hub.record_round_success(
        r2,
        EngineKind::Codex,
        "opencode-ds",
        "codex-r2",
        "completed",
    )
    .unwrap();
    let handoff = hub.load_handoff().unwrap();
    assert!(handoff.last_failure.is_none());
}

#[test]
fn a10_cli_session_export_and_import_roundtrip() {
    let src_dir = tempfile::tempdir().unwrap();
    let dst_dir = tempfile::tempdir().unwrap();
    let bundle_dir = tempfile::tempdir().unwrap();
    let bundle_path = bundle_dir.path().join("session-bundle.tar.gz");

    let hub = SessionHub::open(Some(src_dir.path()), "pr-42").unwrap();
    let id1 = WorkerIdentity::new(
        EngineKind::Claude,
        "deepseek/deepseek-v4.1-flash",
        "high",
        Some(1_000_000),
        "owner/repo#42",
        "round-1-cli-sid",
        hub.notebook_path().display().to_string(),
        "cc-ds",
        ProtocolKind::OpenaiChat,
        hub.vendor_dir(EngineKind::Claude).display().to_string(),
        src_dir.path().display().to_string(),
    );
    let r1 = hub
        .register_run_start(EngineKind::Claude, &id1, "review")
        .unwrap();
    hub.record_event(NotebookEvent::new(
        r1,
        NotebookEventKind::FailoverSwitched,
        "claude",
        "cc-ds",
        "",
        "Bearer sk-secret-should-be-redacted round 1 summary",
        json!({}),
    ))
    .unwrap();
    hub.record_round_success(r1, EngineKind::Claude, "cc-ds", "round-1-cli-sid", "ok")
        .unwrap();

    let bin = env!("CARGO_BIN_EXE_hoverstare");
    let exp = Command::new(bin)
        .args(["session", "export", "--scope", "pr-42", "--out"])
        .arg(&bundle_path)
        .arg("--session-dir")
        .arg(src_dir.path())
        .output()
        .unwrap();
    assert!(
        exp.status.success(),
        "export stderr: {}",
        String::from_utf8_lossy(&exp.stderr)
    );
    assert!(bundle_path.exists());

    let imp = Command::new(bin)
        .args(["session", "import", "--scope", "pr-99-imported", "--in"])
        .arg(&bundle_path)
        .arg("--session-dir")
        .arg(dst_dir.path())
        .output()
        .unwrap();
    assert!(
        imp.status.success(),
        "import stderr: {}",
        String::from_utf8_lossy(&imp.stderr)
    );

    let imported = SessionHub::open(Some(dst_dir.path()), "pr-99-imported").unwrap();
    let handoff = imported.load_handoff().unwrap();
    assert_eq!(handoff.current_round, r1);
    assert!(handoff.active_workers.contains_key("claude"));
    let events = imported.load_notebook().unwrap();
    assert!(!events.is_empty());
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains("sk-secret-should-be-redacted"));
    assert!(serialized.contains("[REDACTED]"));
}

#[test]
fn session_binary_blob_roundtrip_and_dev_commands() {
    use hoverstare::devagent::{DevCommand, parse_dev_command_with_override};

    let src_dir = tempfile::tempdir().unwrap();
    let dst_dir = tempfile::tempdir().unwrap();
    let bundle_dir = tempfile::tempdir().unwrap();
    let bundle_path = bundle_dir.path().join("bin-bundle.json");

    let hub = SessionHub::open(Some(src_dir.path()), "pr-88").unwrap();
    let blob_path = hub.artifacts_dir().join("blob.bin");
    std::fs::write(&blob_path, [0xffu8, 0x00, 0xfe, 0xab]).unwrap();
    hub.export_to(&bundle_path).unwrap();

    let restored = SessionHub::import_from(Some(dst_dir.path()), "pr-88", &bundle_path).unwrap();
    let got_bytes = std::fs::read(restored.artifacts_dir().join("blob.bin")).unwrap();
    assert_eq!(got_bytes, vec![0xffu8, 0x00, 0xfe, 0xab]);

    assert_eq!(
        parse_dev_command_with_override("@hoverstare --with codex@cc-ds providers")
            .unwrap()
            .0,
        DevCommand::Providers
    );
    assert_eq!(
        parse_dev_command_with_override("@hoverstare use claude@oc")
            .unwrap()
            .0,
        DevCommand::Use("claude@oc".into())
    );
    assert_eq!(
        parse_dev_command_with_override("@hoverstare queue")
            .unwrap()
            .0,
        DevCommand::Queue
    );
    assert_eq!(
        parse_dev_command_with_override("@hoverstare help")
            .unwrap()
            .0,
        DevCommand::Help
    );
    assert_eq!(
        parse_dev_command_with_override("@hoverstare go").unwrap().0,
        DevCommand::Go
    );
    assert_eq!(
        parse_dev_command_with_override("@hoverstare merge force")
            .unwrap()
            .0,
        DevCommand::Merge { force: true }
    );
}
