//! Window-bounded context packet assembly with failure lesson injection (spec 23).

use std::fmt::Write as _;

use crate::routing::EngineKind;
use crate::sanitize::redact_secrets;
use crate::session::handoff::HandoffState;
use crate::session::identity::WorkerIdentity;
use crate::session::notebook::NotebookEvent;

pub fn build_context_packet(
    current_engine: EngineKind,
    identity: &WorkerIdentity,
    handoff: &HandoffState,
    notebook: &[NotebookEvent],
    budget_tokens: Option<u64>,
) -> String {
    let max_chars = budget_tokens
        .map(|t| (t as usize).saturating_mul(2).clamp(4_000, 48_000))
        .unwrap_or(16_000);

    let mut out = String::new();

    if let Some(fail) = &handoff.last_failure {
        let _ = writeln!(out, "[PREVIOUS RUN STATE & LESSONS LEARNED]");
        let _ = writeln!(
            out,
            "- Prior failed round: {} ({}) via `{}@{}`",
            fail.round,
            fail.kind.as_str(),
            fail.engine,
            fail.provider
        );
        let _ = writeln!(out, "- Failure summary: {}", redact_secrets(&fail.summary));
        if !fail.changed_files.is_empty() {
            let _ = writeln!(
                out,
                "- Files touched before interruption: {}",
                fail.changed_files.join(", ")
            );
        }
        if let Some(patch) = &fail.wip_patch_path {
            let _ = writeln!(
                out,
                "- Preserved WIP patch: `{}` (inspect before redoing work)",
                patch
            );
        }
        if !fail.avoid_repeating.is_empty() {
            let _ = writeln!(out, "- Lessons learned (DO NOT repeat the failed action):");
            for lesson in &fail.avoid_repeating {
                let _ = writeln!(out, "  - {}", redact_secrets(lesson));
            }
        }
        let _ = writeln!(out);
    }

    out.push_str(&identity.render_markdown());
    let _ = writeln!(out);

    let foreign = handoff.foreign_vendor_pointers(current_engine);
    if !foreign.is_empty() {
        let _ = writeln!(
            out,
            "## Prior Engine Artifacts (Read-Only Reference — never pass foreign session_id as CLI resume flag)"
        );
        for w in foreign {
            let _ = writeln!(
                out,
                "- engine={} provider={} round={} status={} vendor_dir={:?} (session_id={:?})",
                w.engine.as_str(),
                w.provider,
                w.last_round,
                w.status,
                w.vendor_session_dir,
                w.vendor_session_id
            );
        }
        let _ = writeln!(out);
    }

    if !handoff.completed_items.is_empty() {
        let _ = writeln!(out, "## Completed Progress");
        for item in &handoff.completed_items {
            let _ = writeln!(out, "- {}", redact_secrets(item));
        }
        let _ = writeln!(out);
    }

    if !notebook.is_empty() {
        let _ = writeln!(out, "## Recent Session Notebook Events");
        let start = notebook.len().saturating_sub(25);
        for ev in &notebook[start..] {
            let line = format!(
                "- [r{}] {:?} (`{}@{}`): {}",
                ev.round, ev.kind, ev.engine, ev.provider, ev.summary
            );
            if out.len().saturating_add(line.len()).saturating_add(2) > max_chars {
                break;
            }
            let _ = writeln!(out, "{line}");
        }
    }

    let redacted = redact_secrets(&out);
    if redacted.len() > max_chars {
        let mut end = max_chars;
        while end > 0 && !redacted.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n...(truncated to context budget)\n", &redacted[..end])
    } else {
        redacted
    }
}
