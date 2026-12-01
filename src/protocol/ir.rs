//! Canonical request, reply, and streaming intermediate representation (spec 21).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::{ChatCall, ChatReply, ConversationItem, ReasoningOptions, ToolCall, Usage};

#[derive(Debug, Clone, Default)]
pub struct CanonicalRequest {
    pub model: String,
    pub system_prompt: String,
    pub messages: Vec<CanonicalMessage>,
    pub tools: Vec<CanonicalToolDef>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u64>,
    pub output_schema: Option<Value>,
    pub reasoning: ReasoningOptions,
    pub stream: bool,
}

#[derive(Debug, Clone)]
pub enum CanonicalMessage {
    User(Vec<CanonicalPart>),
    Assistant(Vec<CanonicalPart>),
    ToolResult(Vec<CanonicalToolResult>),
}

#[derive(Debug, Clone)]
pub enum CanonicalPart {
    Text(String),
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
}

#[derive(Debug, Clone)]
pub struct CanonicalToolResult {
    pub call_id: String,
    pub name: Option<String>,
    pub content: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanonicalToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StopReason {
    #[default]
    EndTurn,
    ToolUse,
    MaxTokens,
    ContentFilter,
    Other(String),
}

impl StopReason {
    pub fn parse_openai(s: &str) -> Self {
        match s {
            "stop" | "completed" => Self::EndTurn,
            "tool_calls" => Self::ToolUse,
            "length" | "max_output_tokens" => Self::MaxTokens,
            "content_filter" => Self::ContentFilter,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn parse_anthropic(s: &str) -> Self {
        match s {
            "end_turn" | "stop_sequence" => Self::EndTurn,
            "tool_use" => Self::ToolUse,
            "max_tokens" => Self::MaxTokens,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn parse_gemini(s: &str) -> Self {
        match s {
            "STOP" => Self::EndTurn,
            "MAX_TOKENS" => Self::MaxTokens,
            "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" => {
                Self::ContentFilter
            }
            other => Self::Other(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanonicalStreamEvent {
    TextDelta(String),
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        index: usize,
        delta: String,
    },
    ToolCallEnd {
        index: usize,
    },
    Usage(Usage),
    Done(StopReason),
}

#[derive(Debug, Clone, Default)]
pub struct CanonicalReply {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub had_reasoning: bool,
    pub stop_reason: StopReason,
}

impl CanonicalReply {
    pub fn into_chat_reply(self) -> ChatReply {
        ChatReply {
            text: self.text,
            tool_calls: self.tool_calls,
            usage: self.usage,
            had_reasoning: self.had_reasoning,
        }
    }

    pub fn to_stream_events(&self) -> Vec<CanonicalStreamEvent> {
        let mut events = Vec::new();
        if !self.text.is_empty() {
            events.push(CanonicalStreamEvent::TextDelta(self.text.clone()));
        }
        for (index, tc) in self.tool_calls.iter().enumerate() {
            events.push(CanonicalStreamEvent::ToolCallStart {
                index,
                id: tc.id.clone(),
                name: tc.name.clone(),
            });
            let args = serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_string());
            if !args.is_empty() {
                events.push(CanonicalStreamEvent::ToolCallArgsDelta { index, delta: args });
            }
            events.push(CanonicalStreamEvent::ToolCallEnd { index });
        }
        if self.usage.input_tokens > 0
            || self.usage.output_tokens > 0
            || self.usage.cached_input_tokens > 0
        {
            events.push(CanonicalStreamEvent::Usage(self.usage));
        }
        let reason = if !self.tool_calls.is_empty() && self.stop_reason == StopReason::EndTurn {
            StopReason::ToolUse
        } else {
            self.stop_reason.clone()
        };
        events.push(CanonicalStreamEvent::Done(reason));
        events
    }
}

#[derive(Debug, Default)]
struct PendingTool {
    id: String,
    name: String,
    args_buf: String,
}

/// Accumulates streaming IR events into a complete [`CanonicalReply`].
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    text: String,
    tools: BTreeMap<usize, PendingTool>,
    usage: Usage,
    had_reasoning: bool,
    stop_reason: StopReason,
}

impl StreamAccumulator {
    pub fn mark_reasoning(&mut self) {
        self.had_reasoning = true;
    }

    pub fn push(&mut self, event: CanonicalStreamEvent) {
        match event {
            CanonicalStreamEvent::TextDelta(delta) => {
                self.text.push_str(&delta);
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                let entry = self.tools.entry(index).or_default();
                if !id.is_empty() {
                    entry.id = id;
                }
                if !name.is_empty() {
                    entry.name = name;
                }
            }
            CanonicalStreamEvent::ToolCallArgsDelta { index, delta } => {
                let entry = self.tools.entry(index).or_default();
                entry.args_buf.push_str(&delta);
            }
            CanonicalStreamEvent::ToolCallEnd { .. } => {}
            CanonicalStreamEvent::Usage(u) => {
                if u.input_tokens > 0 {
                    self.usage.input_tokens = u.input_tokens;
                }
                if u.output_tokens > 0 {
                    self.usage.output_tokens = u.output_tokens;
                }
                if u.cached_input_tokens > 0 {
                    self.usage.cached_input_tokens = u.cached_input_tokens;
                }
            }
            CanonicalStreamEvent::Done(reason) => {
                self.stop_reason = reason;
            }
        }
    }

    pub fn finish(self) -> CanonicalReply {
        let mut tool_calls = Vec::with_capacity(self.tools.len());
        for (idx, pending) in self.tools {
            let id = if pending.id.is_empty() {
                format!("call_{}", idx + 1)
            } else {
                pending.id
            };
            let trimmed = pending.args_buf.trim();
            let arguments = if trimmed.is_empty() {
                Value::Object(Map::new())
            } else if let Ok(val) = serde_json::from_str(trimmed) {
                val
            } else {
                Value::String(pending.args_buf)
            };
            tool_calls.push(ToolCall {
                id,
                name: pending.name,
                arguments,
            });
        }
        CanonicalReply {
            text: self.text,
            tool_calls,
            usage: self.usage,
            had_reasoning: self.had_reasoning,
            stop_reason: self.stop_reason,
        }
    }
}

pub fn from_chat_call(
    call: &ChatCall,
    output_schema: Option<Value>,
    reasoning: ReasoningOptions,
    stream: bool,
) -> CanonicalRequest {
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();
    let mut messages = Vec::with_capacity(call.messages.len());

    for item in &call.messages {
        match item {
            ConversationItem::User { text } => {
                messages.push(CanonicalMessage::User(vec![CanonicalPart::Text(
                    text.clone(),
                )]));
            }
            ConversationItem::Assistant { text, tool_calls } => {
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(CanonicalPart::Text(text.clone()));
                }
                for tc in tool_calls {
                    call_names.insert(tc.id.clone(), tc.name.clone());
                    parts.push(CanonicalPart::ToolCall {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        arguments: tc.arguments.clone(),
                    });
                }
                if parts.is_empty() {
                    parts.push(CanonicalPart::Text(String::new()));
                }
                messages.push(CanonicalMessage::Assistant(parts));
            }
            ConversationItem::ToolResult { call_id, text } => {
                let name = call_names.get(call_id).cloned();
                let res = CanonicalToolResult {
                    call_id: call_id.clone(),
                    name,
                    content: text.clone(),
                    is_error: false,
                };
                if let Some(CanonicalMessage::ToolResult(existing)) = messages.last_mut() {
                    existing.push(res);
                } else {
                    messages.push(CanonicalMessage::ToolResult(vec![res]));
                }
            }
        }
    }

    CanonicalRequest {
        model: call.model.clone(),
        system_prompt: call.system_prompt.clone(),
        messages,
        tools: call
            .tools
            .iter()
            .map(|spec| CanonicalToolDef {
                name: spec.name.to_string(),
                description: spec.description.to_string(),
                parameters: spec.parameters.clone(),
            })
            .collect(),
        temperature: call.temperature,
        max_tokens: Some(call.max_tokens),
        output_schema,
        reasoning,
        stream,
    }
}

/// Lookup map from tool `call_id` to tool `name` across a [`CanonicalRequest`].
pub fn build_call_name_map(req: &CanonicalRequest) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for msg in &req.messages {
        if let CanonicalMessage::Assistant(parts) = msg {
            for part in parts {
                if let CanonicalPart::ToolCall { id, name, .. } = part {
                    map.insert(id.clone(), name.clone());
                }
            }
        }
    }
    map
}

/// Sanitize a JSON Schema for Gemini `functionDeclarations` / `responseSchema`
/// by stripping keywords Gemini rejects (`$schema`, `additionalProperties`, `$id`,
/// `$defs`, `definitions`, `default`) and normalizing nullable `type` arrays.
pub fn sanitize_gemini_schema(schema: &Value) -> Value {
    let defs = schema
        .get("$defs")
        .or_else(|| schema.get("definitions"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    sanitize_schema_inner(schema, &defs, 0)
}

fn sanitize_schema_inner(value: &Value, defs: &Map<String, Value>, depth: usize) -> Value {
    if depth > 16 {
        return Value::Object(Map::new());
    }
    match value {
        Value::Object(obj) => {
            if let Some(reference) = obj.get("$ref").and_then(Value::as_str)
                && let Some(def_name) = reference
                    .strip_prefix("#/$defs/")
                    .or_else(|| reference.strip_prefix("#/definitions/"))
                && let Some(resolved) = defs.get(def_name)
            {
                return sanitize_schema_inner(resolved, defs, depth + 1);
            }

            let mut out = Map::new();
            for (k, v) in obj {
                match k.as_str() {
                    "$schema"
                    | "additionalProperties"
                    | "$id"
                    | "$defs"
                    | "definitions"
                    | "$ref"
                    | "default" => continue,
                    "type" => {
                        if let Value::Array(arr) = v {
                            if let Some(primary) =
                                arr.iter().filter_map(Value::as_str).find(|t| *t != "null")
                            {
                                out.insert("type".to_string(), Value::String(primary.to_string()));
                                if arr.iter().any(|t| t.as_str() == Some("null")) {
                                    out.insert("nullable".to_string(), Value::Bool(true));
                                }
                            }
                        } else {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    "properties" => {
                        if let Some(props) = v.as_object() {
                            let mut cleaned_props = Map::new();
                            for (pk, pv) in props {
                                cleaned_props
                                    .insert(pk.clone(), sanitize_schema_inner(pv, defs, depth + 1));
                            }
                            out.insert("properties".to_string(), Value::Object(cleaned_props));
                        }
                    }
                    "items" => {
                        out.insert(
                            "items".to_string(),
                            sanitize_schema_inner(v, defs, depth + 1),
                        );
                    }
                    _ => {
                        out.insert(k.clone(), sanitize_schema_inner(v, defs, depth + 1));
                    }
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| sanitize_schema_inner(v, defs, depth + 1))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Shared SSE frame extractor for incremental byte chunks.
/// Returns `(event_name, data_payload)` tuples.
pub fn drain_sse_events(buffer: &mut Vec<u8>, chunk: &[u8]) -> Vec<(Option<String>, String)> {
    if !chunk.is_empty() {
        buffer.extend_from_slice(chunk);
    }
    let mut events = Vec::new();
    while let Some(delim) = find_sse_delimiter(buffer) {
        let frame_bytes: Vec<u8> = buffer.drain(..delim.end).collect();
        let raw_len = delim.start;
        let frame = String::from_utf8_lossy(&frame_bytes[..raw_len]);
        if let Some(parsed) = parse_sse_frame(&frame) {
            events.push(parsed);
        }
    }
    events
}

pub fn flush_sse_events(buffer: &mut Vec<u8>) -> Vec<(Option<String>, String)> {
    if buffer.is_empty() {
        return Vec::new();
    }
    let rem = std::mem::take(buffer);
    let frame = String::from_utf8_lossy(&rem);
    parse_sse_frame(&frame).into_iter().collect()
}

struct DelimPos {
    start: usize,
    end: usize,
}

fn find_sse_delimiter(buf: &[u8]) -> Option<DelimPos> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some(DelimPos {
                start: i,
                end: i + 2,
            });
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some(DelimPos {
                start: i,
                end: i + 4,
            });
        }
        i += 1;
    }
    None
}

fn parse_sse_frame(frame: &str) -> Option<(Option<String>, String)> {
    let mut event_name: Option<String> = None;
    let mut data_lines: Vec<&str> = Vec::new();
    for line in frame.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("event:") {
            event_name = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("data:") {
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            data_lines.push(payload);
        }
    }
    if data_lines.is_empty() {
        None
    } else {
        Some((event_name, data_lines.join("\n")))
    }
}

/// Format an SSE frame with optional event name and JSON payload.
pub fn format_sse_json(event: Option<&str>, payload: &Value) -> bytes::Bytes {
    let mut out = String::new();
    if let Some(ev) = event {
        out.push_str("event: ");
        out.push_str(ev);
        out.push('\n');
    }
    out.push_str("data: ");
    out.push_str(&payload.to_string());
    out.push_str("\n\n");
    bytes::Bytes::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::ToolSpec;
    use crate::agent::{ReasoningEffort, ThinkingMode};
    use serde_json::json;

    #[test]
    fn stop_reason_parsers_cover_all_variants() {
        assert_eq!(StopReason::parse_openai("stop"), StopReason::EndTurn);
        assert_eq!(StopReason::parse_openai("completed"), StopReason::EndTurn);
        assert_eq!(StopReason::parse_openai("tool_calls"), StopReason::ToolUse);
        assert_eq!(StopReason::parse_openai("length"), StopReason::MaxTokens);
        assert_eq!(
            StopReason::parse_openai("max_output_tokens"),
            StopReason::MaxTokens
        );
        assert_eq!(
            StopReason::parse_openai("content_filter"),
            StopReason::ContentFilter
        );
        assert_eq!(
            StopReason::parse_openai("custom"),
            StopReason::Other("custom".into())
        );

        assert_eq!(StopReason::parse_anthropic("end_turn"), StopReason::EndTurn);
        assert_eq!(
            StopReason::parse_anthropic("stop_sequence"),
            StopReason::EndTurn
        );
        assert_eq!(StopReason::parse_anthropic("tool_use"), StopReason::ToolUse);
        assert_eq!(
            StopReason::parse_anthropic("max_tokens"),
            StopReason::MaxTokens
        );
        assert_eq!(
            StopReason::parse_anthropic("pause"),
            StopReason::Other("pause".into())
        );

        assert_eq!(StopReason::parse_gemini("STOP"), StopReason::EndTurn);
        assert_eq!(
            StopReason::parse_gemini("MAX_TOKENS"),
            StopReason::MaxTokens
        );
        assert_eq!(
            StopReason::parse_gemini("SAFETY"),
            StopReason::ContentFilter
        );
        assert_eq!(
            StopReason::parse_gemini("RECITATION"),
            StopReason::ContentFilter
        );
        assert_eq!(
            StopReason::parse_gemini("OTHER"),
            StopReason::Other("OTHER".into())
        );
    }

    #[test]
    fn stream_accumulator_and_reply_roundtrip() {
        let mut acc = StreamAccumulator::default();
        acc.mark_reasoning();
        acc.push(CanonicalStreamEvent::TextDelta("hel".into()));
        acc.push(CanonicalStreamEvent::TextDelta("lo".into()));
        acc.push(CanonicalStreamEvent::ToolCallStart {
            index: 0,
            id: "c1".into(),
            name: "read".into(),
        });
        acc.push(CanonicalStreamEvent::ToolCallArgsDelta {
            index: 0,
            delta: "{\"path\":\"a.rs\"}".into(),
        });
        acc.push(CanonicalStreamEvent::ToolCallEnd { index: 0 });
        acc.push(CanonicalStreamEvent::ToolCallStart {
            index: 1,
            id: String::new(),
            name: "bad_json".into(),
        });
        acc.push(CanonicalStreamEvent::ToolCallArgsDelta {
            index: 1,
            delta: "{not-json".into(),
        });
        acc.push(CanonicalStreamEvent::Usage(Usage {
            input_tokens: 10,
            output_tokens: 5,
            cached_input_tokens: 2,
        }));
        acc.push(CanonicalStreamEvent::Done(StopReason::EndTurn));

        let reply = acc.finish();
        assert!(reply.had_reasoning);
        assert_eq!(reply.text, "hello");
        assert_eq!(reply.tool_calls.len(), 2);
        assert_eq!(reply.tool_calls[0].arguments["path"], "a.rs");
        assert_eq!(reply.tool_calls[1].id, "call_2");
        assert!(reply.tool_calls[1].arguments.is_string());

        let events = reply.to_stream_events();
        assert!(matches!(
            events.last(),
            Some(CanonicalStreamEvent::Done(StopReason::ToolUse))
        ));
        let chat = reply.into_chat_reply();
        assert_eq!(chat.usage.cached_input_tokens, 2);
    }

    #[test]
    fn from_chat_call_groups_tool_results_and_sanitizes_schema() {
        let call = ChatCall {
            model: "m1".into(),
            system_prompt: "sys".into(),
            messages: vec![
                ConversationItem::User { text: "hi".into() },
                ConversationItem::Assistant {
                    text: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "tc1".into(),
                            name: "t1".into(),
                            arguments: json!({"k": 1}),
                        },
                        ToolCall {
                            id: "tc2".into(),
                            name: "t2".into(),
                            arguments: json!({}),
                        },
                    ],
                },
                ConversationItem::ToolResult {
                    call_id: "tc1".into(),
                    text: "ok1".into(),
                },
                ConversationItem::ToolResult {
                    call_id: "tc2".into(),
                    text: "ok2".into(),
                },
            ],
            tools: vec![ToolSpec {
                name: "t1",
                description: "d1",
                parameters: json!({"type": "object"}),
            }],
            temperature: Some(0.2),
            max_tokens: 1024,
        };
        let req = from_chat_call(
            &call,
            Some(json!({
                "$schema": "http://json-schema.org/draft-07/schema#",
                "$defs": { "sub": { "type": ["string", "null"], "default": "x" } },
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "field": { "$ref": "#/$defs/sub" },
                    "arr": { "type": "array", "items": [{ "type": "integer" }] }
                }
            })),
            ReasoningOptions {
                thinking: Some(ThinkingMode::Enabled),
                effort: Some(ReasoningEffort::High),
            },
            true,
        );
        assert_eq!(req.messages.len(), 3);
        let map = build_call_name_map(&req);
        assert_eq!(map.get("tc1").map(String::as_str), Some("t1"));
        let clean = sanitize_gemini_schema(req.output_schema.as_ref().unwrap());
        assert!(clean.get("$schema").is_none());
        assert!(clean.get("additionalProperties").is_none());
        assert_eq!(clean["properties"]["field"]["type"], "string");
        assert_eq!(clean["properties"]["field"]["nullable"], true);
    }

    #[test]
    fn sse_framing_handles_lf_crlf_comments_and_flush() {
        let mut buf = Vec::new();
        let ev1 = drain_sse_events(
            &mut buf,
            b": ping\n\nevent: delta\ndata: {\"a\":1}\ndata: 2\r\n\r\ndata: {\"tail\":true}",
        );
        assert_eq!(ev1.len(), 1);
        assert_eq!(ev1[0].0.as_deref(), Some("delta"));
        assert_eq!(ev1[0].1, "{\"a\":1}\n2");
        let flushed = flush_sse_events(&mut buf);
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].1, "{\"tail\":true}");
        let formatted = format_sse_json(Some("done"), &json!({"ok": true}));
        assert!(
            std::str::from_utf8(&formatted)
                .unwrap()
                .contains("event: done")
        );
    }
}
