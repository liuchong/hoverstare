//! Model text on its way to a human (spec 04 §untrusted output, spec 11).
//!
//! Model output is untrusted, and one of its failure modes is specific and
//! recurring: when the tool menu is empty the model writes a tool call out as
//! text (`<read_file>…</read_file>`) and calls it an answer. The loop refuses
//! that answer now, but a summary that still carries stray markup must never
//! reach a pull request body or a comment, where it would be read by humans and
//! fed back to the next round as context.

/// Marker of the alternate dialect a model uses when it writes a tool call
/// as text: the provider's DSML tags, whose separators are one or more
/// FULLWIDTH VERTICAL LINE (U+FF5C) rather than ASCII. Anything between those
/// pipes and the tag name (`calls`, `invoke`, `parameter`, `tool_calls`, etc.)
/// is markup too.
const DSML_CORE: &str = "\u{ff5c}DSML\u{ff5c}";
const FULLWIDTH_PIPE: char = '\u{ff5c}';
/// The characters that wrap a tag in that dialect, as escaped constants so this
/// source file never contains the raw sequence.
const TAG_OPEN: char = '\u{3c}';
const TAG_CLOSE: char = '\u{3e}';
const TAG_SLASH: char = '\u{2f}';

/// Tool names whose markup must never be published.
const TOOL_TAGS: &[&str] = &[
    "read_file",
    "grep",
    "glob",
    "list_dir",
    "show_base_file",
    "edit_file",
    "write_file",
    "function_call",
    "tool_call",
    "tool_calls",
];

/// Placeholder for a summary that was nothing but markup.
pub const EMPTY_SUMMARY: &str = "(本轮没有可发布的摘要)";

use std::sync::OnceLock;

use regex::Regex;

/// Redact common credential/secret patterns before persisting to session logs,
/// WIP patches, or GitHub comments (spec 23).
pub fn redact_secrets(text: &str) -> String {
    redact_secrets_with_extra(text, &[])
}

/// Redact common credential patterns plus explicit dynamic secrets (such as
/// ephemeral loopback relay tokens).
pub fn redact_secrets_with_extra(text: &str, extra_secrets: &[&str]) -> String {
    static PEM_RE: OnceLock<Regex> = OnceLock::new();
    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    static PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    static ASSIGN_RE: OnceLock<Regex> = OnceLock::new();

    let mut out = text.to_string();
    for secret in extra_secrets {
        let trimmed = secret.trim();
        if trimmed.len() >= 8 {
            out = out.replace(trimmed, "[REDACTED]");
        }
    }

    let pem_re = PEM_RE.get_or_init(|| {
        Regex::new(
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
        )
        .expect("valid pem regex")
    });
    out = pem_re
        .replace_all(&out, "[REDACTED_PRIVATE_KEY]")
        .into_owned();

    let bearer_re = BEARER_RE.get_or_init(|| {
        Regex::new(r"(?i)(authorization\s*[:=]\s*bearer\s+|bearer\s+)[A-Za-z0-9._\-]{12,}")
            .expect("valid bearer regex")
    });
    out = bearer_re.replace_all(&out, "${1}[REDACTED]").into_owned();

    let prefix_re = PREFIX_RE.get_or_init(|| {
        Regex::new(r"\b(?:sk-ant-[A-Za-z0-9_\-]{12,}|sk-[A-Za-z0-9_\-]{16,}|oc_sk_[A-Za-z0-9_\-]{12,}|user_[A-Za-z0-9]{16,}|ghp_[A-Za-z0-9]{16,}|gho_[A-Za-z0-9]{16,}|ghs_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|AIza[0-9A-Za-z_\-]{20,}|hs-relay-[0-9a-fA-F]{16,})\b")
            .expect("valid token prefix regex")
    });
    out = prefix_re.replace_all(&out, "[REDACTED]").into_owned();

    let assign_re = ASSIGN_RE.get_or_init(|| {
        Regex::new(r"(?i)\b([A-Z0-9_]*(?:API_KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL)[A-Z0-9_]*)\s*([:=])\s*([^\s,;'\x22]{8,})")
            .expect("valid assignment regex")
    });
    out = assign_re
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let val = &caps[3];
            if val.starts_with('[')
                || val.eq_ignore_ascii_case("true")
                || val.eq_ignore_ascii_case("false")
            {
                caps[0].to_string()
            } else {
                format!("{}{}[REDACTED]", &caps[1], &caps[2])
            }
        })
        .into_owned();

    out
}

/// Strip tool-call markup from model TEXT and tidy the result.
pub fn model_text(text: &str) -> String {
    let mut out = strip_dsml(text);
    for tag in TOOL_TAGS {
        out = strip_tag(&out, tag);
    }
    // Collapse the blank space the removals leave behind.
    let mut tidied = String::with_capacity(out.len());
    let mut blank_run = 0usize;
    for line in out.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        tidied.push_str(line.trim_end());
        tidied.push('\n');
    }
    let tidied = tidied.trim().to_string();
    if tidied.is_empty() {
        return EMPTY_SUMMARY.to_string();
    }
    tidied
}

/// Remove every DSML tag: the opening tag, its parameters and the closing tag.
///
/// The dialect carries its own names, and its closing tag repeats the opening
/// name, so the block is recognisable without knowing the tool's schema. Handles
/// both single-pipe (`\u{ff5c}DSML\u{ff5c}`) and multi-pipe dialects as well as
/// optional horizontal whitespace before the tag name.
fn strip_dsml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(core_pos) = rest.find(DSML_CORE) {
        let mut marker_start = core_pos;
        while rest[..marker_start].ends_with(FULLWIDTH_PIPE) {
            marker_start -= FULLWIDTH_PIPE.len_utf8();
        }
        let mut marker_end = core_pos + DSML_CORE.len();
        while rest[marker_end..].starts_with(FULLWIDTH_PIPE) {
            marker_end += FULLWIDTH_PIPE.len_utf8();
        }
        // A tag's opening angle bracket sits right before the marker; it leaves
        // with the block.
        let cut_start = if rest[..marker_start].ends_with(TAG_OPEN) {
            marker_start - TAG_OPEN.len_utf8()
        } else {
            marker_start
        };
        let after_marker = &rest[marker_end..];
        let trimmed = after_marker.trim_start_matches([' ', '\t']);
        let name_start = marker_end + (after_marker.len() - trimmed.len());
        if !rest[name_start..]
            .chars()
            .next()
            .is_some_and(char::is_alphabetic)
        {
            out.push_str(&rest[..cut_start]);
            rest = after_marker;
            continue;
        }
        let Some(name_end) = rest[name_start..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .map(|offset| name_start + offset)
        else {
            out.push_str(&rest[..cut_start]);
            return out;
        };
        let name = &rest[name_start..name_end];
        out.push_str(&rest[..cut_start]);
        // Everything from the opening tag's `<` up to and including its closing
        // tag is markup. An unclosed block runs to the end of the text.
        let after_open = &rest[cut_start..];
        match find_dsml_close(after_open, name) {
            Some(end) => rest = &after_open[end..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn find_dsml_close(haystack: &str, name: &str) -> Option<usize> {
    let close_prefix = [TAG_OPEN, TAG_SLASH];
    let close_prefix_str: String = close_prefix.iter().collect();
    let mut offset = 0usize;
    while let Some(rel) = haystack[offset..].find(&close_prefix_str) {
        let start = offset + rel;
        let mut cursor = &haystack[start + close_prefix_str.len()..];
        let mut leading_pipes = 0usize;
        while let Some(next) = cursor.strip_prefix(FULLWIDTH_PIPE) {
            leading_pipes += 1;
            cursor = next;
        }
        if leading_pipes == 0 {
            offset = start + close_prefix_str.len();
            continue;
        }
        let Some(after_dsml) = cursor.strip_prefix("DSML") else {
            offset = start + close_prefix_str.len();
            continue;
        };
        cursor = after_dsml;
        let mut trailing_pipes = 0usize;
        while let Some(next) = cursor.strip_prefix(FULLWIDTH_PIPE) {
            trailing_pipes += 1;
            cursor = next;
        }
        if trailing_pipes == 0 {
            offset = start + close_prefix_str.len();
            continue;
        }
        cursor = cursor.trim_start_matches([' ', '\t']);
        let Some(after_name) = cursor.strip_prefix(name) else {
            offset = start + close_prefix_str.len();
            continue;
        };
        cursor = after_name.trim_start_matches([' ', '\t']);
        if let Some(after_close) = cursor.strip_prefix(TAG_CLOSE) {
            return Some(haystack.len() - after_close.len());
        }
        offset = start + close_prefix_str.len();
    }
    None
}

/// Remove every plain-XML tool block, and an unclosed opening tag's tail.
fn strip_tag(text: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        // A tag name must not be a prefix of a longer one (`<grep` vs `<grepper`).
        let after = &rest[start + open.len()..];
        let boundary = after
            .chars()
            .next()
            .is_none_or(|c| c == '>' || c == ' ' || c == '\n' || c == '\t' || c == '/');
        if !boundary {
            out.push_str(&rest[..start + open.len()]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..start]);
        match after.find(&close) {
            Some(end) => rest = &after[end + close.len()..],
            // Unclosed markup runs to the end of the text: everything after it
            // is the failed tool call, not prose.
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_markup_is_removed_and_prose_is_kept() {
        let raw = "本轮修好了两个测试。\n\n<grep>\n<path>src/event.rs</path>\n<pattern>mod tests</pattern>\n</grep>\n\n另外补了单测。";
        let clean = model_text(raw);
        assert!(clean.contains("本轮修好了两个测试。"));
        assert!(clean.contains("另外补了单测。"));
        assert!(!clean.contains("<grep"));
        assert!(!clean.contains("src/event.rs"));
    }

    #[test]
    fn fenced_markup_is_removed_too() {
        let raw =
            "看这里：\n\n```\n<read_file>\n<path>a.rs</path>\n</read_file>\n```\n\n结论如上。";
        let clean = model_text(raw);
        assert!(clean.contains("结论如上。"));
        assert!(!clean.contains("read_file"));
    }

    #[test]
    fn an_unclosed_tag_does_not_swallow_real_prose_before_it() {
        let raw = "前一句是真话。\n<tool_call>\n{\"name\": \"grep\"}";
        let clean = model_text(raw);
        assert!(clean.contains("前一句是真话。"));
        assert!(!clean.contains("tool_call"));
    }

    #[test]
    fn a_longer_tag_name_is_not_mistaken_for_a_tool() {
        let clean = model_text("<grepper>not a tool</grepper>");
        assert!(clean.contains("<grepper>not a tool</grepper>"));
    }

    #[test]
    fn the_provider_specific_dsml_dialect_is_removed_too() {
        let lt = '\u{3c}';
        let gt = '\u{3e}';
        let slash = '\u{2f}';
        let pipes = "\u{ff5c}\u{ff5c}DSML\u{ff5c}\u{ff5c}";
        let raw = format!(
            "本轮无代码改动。\n\n{lt}{pipes}tool_calls{gt}\n{lt}{pipes}invoke name=\"grep\"{gt}\n\
             {lt}{pipes}parameter name=\"path\"{gt}src{lt}{slash}{pipes}parameter{gt}\n\
             {lt}{slash}{pipes}invoke{gt}\n{lt}{slash}{pipes}tool_calls{gt}\n"
        );
        let clean = model_text(&raw);
        assert_eq!(clean, "本轮无代码改动。");
        assert!(!clean.contains("DSML"));
    }

    #[test]
    fn an_unclosed_dsml_block_keeps_the_prose_before_it() {
        let lt = '\u{3c}';
        let gt = '\u{3e}';
        let pipes = "\u{ff5c}\u{ff5c}DSML\u{ff5c}\u{ff5c}";
        let raw = format!(
            "真话在前。\n{lt}{pipes}invoke name=\"read_file\"{gt}\n{lt}{pipes}parameter name=\"path\"{gt}a.rs"
        );
        let clean = model_text(&raw);
        assert!(clean.starts_with("真话在前。"));
        assert!(!clean.contains("DSML"));
    }

    #[test]
    fn single_pipe_dsml_with_space_before_tag_name_is_removed() {
        let lt = '\u{3c}';
        let gt = '\u{3e}';
        let slash = '\u{2f}';
        let pipe = "\u{ff5c}DSML\u{ff5c}";
        let pure = format!(
            "{lt}{pipe} calls{gt}\n{lt}{pipe} invoke name=\"grep\"{gt}\n\
             {lt}{pipe} parameter name=\"pattern\"{gt}foo{lt}{slash}{pipe} parameter{gt}\n\
             {lt}{slash}{pipe} invoke{gt}\n{lt}{slash}{pipe} calls{gt}\n"
        );
        assert_eq!(model_text(&pure), EMPTY_SUMMARY);

        let mixed = format!("说明在前面。\n\n{pure}\n说明在后面。");
        let clean = model_text(&mixed);
        assert!(clean.contains("说明在前面。"));
        assert!(clean.contains("说明在后面。"));
        assert!(!clean.contains("DSML"));
        assert!(!clean.contains("grep"));

        let unclosed =
            format!("保留这段话。\n{lt}{pipe} calls{gt}\n{lt}{pipe} invoke name=\"glob\"");
        let clean_unclosed = model_text(&unclosed);
        assert_eq!(clean_unclosed, "保留这段话。");
    }

    #[test]
    fn plain_text_and_json_are_untouched() {
        let json = "{\"findings\": [{\"title\": \"x\", \"path\": \"a.rs\"}]}";
        assert_eq!(model_text(json), json);
        assert_eq!(model_text("  正常的一句话  "), "正常的一句话");
        assert_eq!(
            model_text("\n\n<glob><pattern>x</pattern></glob>\n\n"),
            EMPTY_SUMMARY
        );
    }
}
