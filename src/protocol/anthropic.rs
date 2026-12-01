//! Anthropic Messages (`/v1/messages`) codec (spec 21).

use std::collections::BTreeMap;

use anyhow::anyhow;
use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::agent::{ReasoningOptions, ToolCall, Usage};
use crate::protocol::ir::{
    CanonicalMessage, CanonicalPart, CanonicalReply, CanonicalRequest, CanonicalStreamEvent,
    CanonicalToolDef, CanonicalToolResult, StopReason, drain_sse_events, flush_sse_events,
    format_sse_json,
};
use crate::protocol::openai_chat::parse_arguments_value;

pub fn encode_request(req: &CanonicalRequest, set_temperature: bool) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    for msg in &req.messages {
        match msg {
            CanonicalMessage::User(parts) => {
                let blocks: Vec<Value> = parts
                    .iter()
                    .filter_map(|p| match p {
                        CanonicalPart::Text(t) => Some(json!({ "type": "text", "text": t })),
                        CanonicalPart::ToolCall { .. } => None,
                    })
                    .collect();
                push_anthropic_message(&mut messages, "user", blocks);
            }
            CanonicalMessage::Assistant(parts) => {
                let mut blocks = Vec::new();
                for p in parts {
                    match p {
                        CanonicalPart::Text(t) if !t.is_empty() => {
                            blocks.push(json!({ "type": "text", "text": t }));
                        }
                        CanonicalPart::ToolCall {
                            id,
                            name,
                            arguments,
                        } => {
                            let input = if arguments.is_object() {
                                arguments.clone()
                            } else {
                                json!({ "value": arguments })
                            };
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": id,
                                "name": name,
                                "input": input,
                            }));
                        }
                        CanonicalPart::Text(_) => {}
                    }
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                push_anthropic_message(&mut messages, "assistant", blocks);
            }
            CanonicalMessage::ToolResult(results) => {
                let blocks: Vec<Value> = results
                    .iter()
                    .map(|r| {
                        let mut obj = Map::new();
                        obj.insert("type".to_string(), json!("tool_result"));
                        obj.insert("tool_use_id".to_string(), json!(r.call_id));
                        obj.insert("content".to_string(), json!(r.content));
                        if r.is_error {
                            obj.insert("is_error".to_string(), json!(true));
                        }
                        Value::Object(obj)
                    })
                    .collect();
                push_anthropic_message(&mut messages, "user", blocks);
            }
        }
    }

    let mut body = Map::new();
    body.insert("model".to_string(), json!(req.model));
    body.insert(
        "max_tokens".to_string(),
        json!(req.max_tokens.unwrap_or(8192)),
    );
    if !req.system_prompt.is_empty() {
        body.insert("system".to_string(), json!(req.system_prompt));
    }
    body.insert("messages".to_string(), Value::Array(messages));
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();
        body.insert("tools".to_string(), Value::Array(tools));
    }
    if set_temperature && let Some(temp) = req.temperature {
        body.insert("temperature".to_string(), json!(temp));
    }
    if req.stream {
        body.insert("stream".to_string(), json!(true));
    }
    Value::Object(body)
}

fn push_anthropic_message(messages: &mut Vec<Value>, role: &str, mut blocks: Vec<Value>) {
    if let Some(last) = messages.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut)
    {
        arr.append(&mut blocks);
        return;
    }
    messages.push(json!({
        "role": role,
        "content": blocks,
    }));
}

pub fn decode_request(body: &Value) -> anyhow::Result<CanonicalRequest> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let temperature = body.get("temperature").and_then(Value::as_f64);
    let max_tokens = body.get("max_tokens").and_then(Value::as_u64);
    let system_prompt = extract_anthropic_system(body.get("system"));

    let mut messages = Vec::new();
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();

    if let Some(raw_msgs) = body.get("messages").and_then(Value::as_array) {
        for msg in raw_msgs {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
            match msg.get("content") {
                Some(Value::String(s)) => {
                    let part = CanonicalPart::Text(s.clone());
                    if role == "assistant" {
                        messages.push(CanonicalMessage::Assistant(vec![part]));
                    } else {
                        messages.push(CanonicalMessage::User(vec![part]));
                    }
                }
                Some(Value::Array(blocks)) => {
                    if role == "assistant" {
                        let mut parts = Vec::new();
                        for block in blocks {
                            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                            match btype {
                                // Strip proprietary thinking signature blocks when bridging (spec 21).
                                "thinking" | "redacted_thinking" => continue,
                                "text" => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                                        parts.push(CanonicalPart::Text(t.to_string()));
                                    }
                                }
                                "tool_use" => {
                                    let id = block
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("call_1")
                                        .to_string();
                                    let name = block
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string();
                                    let arguments = parse_arguments_value(block.get("input"));
                                    call_names.insert(id.clone(), name.clone());
                                    parts.push(CanonicalPart::ToolCall {
                                        id,
                                        name,
                                        arguments,
                                    });
                                }
                                _ => {}
                            }
                        }
                        if !parts.is_empty() {
                            messages.push(CanonicalMessage::Assistant(parts));
                        }
                    } else {
                        let mut text_parts = Vec::new();
                        let mut tool_results = Vec::new();
                        for block in blocks {
                            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                            match btype {
                                "tool_result" => {
                                    let call_id = block
                                        .get("tool_use_id")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string();
                                    let content = extract_tool_result_text(block.get("content"));
                                    let is_error = block
                                        .get("is_error")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    let name = call_names.get(&call_id).cloned();
                                    tool_results.push(CanonicalToolResult {
                                        call_id,
                                        name,
                                        content,
                                        is_error,
                                    });
                                }
                                "text" => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                                        text_parts.push(CanonicalPart::Text(t.to_string()));
                                    }
                                }
                                _ => {}
                            }
                        }
                        if !tool_results.is_empty() {
                            messages.push(CanonicalMessage::ToolResult(tool_results));
                        }
                        if !text_parts.is_empty() {
                            messages.push(CanonicalMessage::User(text_parts));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut tools = Vec::new();
    if let Some(raw_tools) = body.get("tools").and_then(Value::as_array) {
        for t in raw_tools {
            let name = t
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if name.is_empty() {
                continue;
            }
            let description = t
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let parameters = t
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            tools.push(CanonicalToolDef {
                name,
                description,
                parameters,
            });
        }
    }

    Ok(CanonicalRequest {
        model,
        system_prompt,
        messages,
        tools,
        temperature,
        max_tokens,
        output_schema: None,
        reasoning: ReasoningOptions::default(),
        stream,
    })
}

pub fn decode_response(body: &Value) -> anyhow::Result<CanonicalReply> {
    if body.get("type").and_then(Value::as_str) == Some("error")
        || body.get("error").is_some_and(|e| !e.is_null())
    {
        let err = body.get("error").unwrap_or(body);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(anyhow!("anthropic error: {msg}"));
    }

    let mut text = String::new();
    let mut tool_calls = Vec::new();
    let mut had_reasoning = false;

    if let Some(blocks) = body.get("content").and_then(Value::as_array) {
        for (idx, block) in blocks.iter().enumerate() {
            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
            match btype {
                "thinking" | "redacted_thinking" => {
                    had_reasoning = true;
                }
                "text" => {
                    if let Some(t) = block.get("text").and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(t);
                    }
                }
                "tool_use" => {
                    let id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("toolu_{}", idx + 1));
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let arguments = parse_arguments_value(block.get("input"));
                    tool_calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                    });
                }
                _ => {}
            }
        }
    }

    let stop_reason = body
        .get("stop_reason")
        .and_then(Value::as_str)
        .map(StopReason::parse_anthropic)
        .unwrap_or_else(|| {
            if tool_calls.is_empty() {
                StopReason::EndTurn
            } else {
                StopReason::ToolUse
            }
        });

    let usage = parse_usage(body.get("usage"));
    Ok(CanonicalReply {
        text,
        tool_calls,
        usage,
        had_reasoning,
        stop_reason,
    })
}

pub fn encode_response(reply: &CanonicalReply, model: &str) -> Value {
    let mut content = Vec::new();
    if !reply.text.is_empty() {
        content.push(json!({ "type": "text", "text": reply.text }));
    }
    for tc in &reply.tool_calls {
        content.push(json!({
            "type": "tool_use",
            "id": tc.id,
            "name": tc.name,
            "input": tc.arguments,
        }));
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    let stop_reason = encode_stop_reason(&reply.stop_reason, !reply.tool_calls.is_empty());

    json!({
        "id": "msg_hoverstare",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": encode_usage(reply.usage),
    })
}

#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    block_to_tool_idx: BTreeMap<usize, usize>,
    next_tool_idx: usize,
    accumulated_usage: Usage,
    pub had_reasoning: bool,
    done_emitted: bool,
}

impl SseDecoder {
    pub fn feed(&mut self, chunk: &[u8]) -> anyhow::Result<Vec<CanonicalStreamEvent>> {
        let frames = drain_sse_events(&mut self.buf, chunk);
        self.decode_frames(frames)
    }

    pub fn finish(&mut self) -> anyhow::Result<Vec<CanonicalStreamEvent>> {
        let frames = flush_sse_events(&mut self.buf);
        let mut events = self.decode_frames(frames)?;
        if !self.done_emitted {
            events.push(CanonicalStreamEvent::Done(StopReason::EndTurn));
            self.done_emitted = true;
        }
        Ok(events)
    }

    fn decode_frames(
        &mut self,
        frames: Vec<(Option<String>, String)>,
    ) -> anyhow::Result<Vec<CanonicalStreamEvent>> {
        let mut out = Vec::new();
        for (ev, data) in frames {
            let trimmed = data.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let kind = val
                .get("type")
                .and_then(Value::as_str)
                .or(ev.as_deref())
                .unwrap_or("");
            match kind {
                "message_start" => {
                    if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                        let parsed = parse_usage(Some(u));
                        self.accumulated_usage = parsed;
                        out.push(CanonicalStreamEvent::Usage(self.accumulated_usage));
                    }
                }
                "content_block_start" => {
                    let block_idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(cb) = val.get("content_block") {
                        let btype = cb.get("type").and_then(Value::as_str).unwrap_or("");
                        match btype {
                            "thinking" | "redacted_thinking" => {
                                self.had_reasoning = true;
                            }
                            "tool_use" => {
                                let tool_idx = self.next_tool_idx;
                                self.next_tool_idx += 1;
                                self.block_to_tool_idx.insert(block_idx, tool_idx);
                                let id = cb
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                                    .unwrap_or_else(|| format!("toolu_{}", tool_idx + 1));
                                let name = cb
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                out.push(CanonicalStreamEvent::ToolCallStart {
                                    index: tool_idx,
                                    id,
                                    name,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                "content_block_delta" => {
                    let block_idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(delta) = val.get("delta") {
                        let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                        match dtype {
                            "thinking_delta" => {
                                self.had_reasoning = true;
                            }
                            "text_delta" => {
                                if let Some(text) = delta.get("text").and_then(Value::as_str)
                                    && !text.is_empty()
                                {
                                    out.push(CanonicalStreamEvent::TextDelta(text.to_string()));
                                }
                            }
                            "input_json_delta" => {
                                if let Some(partial) =
                                    delta.get("partial_json").and_then(Value::as_str)
                                    && !partial.is_empty()
                                    && let Some(&tool_idx) = self.block_to_tool_idx.get(&block_idx)
                                {
                                    out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                                        index: tool_idx,
                                        delta: partial.to_string(),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "content_block_stop" => {
                    let block_idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(tool_idx) = self.block_to_tool_idx.remove(&block_idx) {
                        out.push(CanonicalStreamEvent::ToolCallEnd { index: tool_idx });
                    }
                }
                "message_delta" => {
                    if let Some(u) = val.get("usage") {
                        let parsed = parse_usage(Some(u));
                        if parsed.input_tokens > 0 {
                            self.accumulated_usage.input_tokens = parsed.input_tokens;
                        }
                        if parsed.output_tokens > 0 {
                            self.accumulated_usage.output_tokens = parsed.output_tokens;
                        }
                        if parsed.cached_input_tokens > 0 {
                            self.accumulated_usage.cached_input_tokens = parsed.cached_input_tokens;
                        }
                        out.push(CanonicalStreamEvent::Usage(self.accumulated_usage));
                    }
                    if let Some(sr) = val
                        .get("delta")
                        .and_then(|d| d.get("stop_reason"))
                        .and_then(Value::as_str)
                    {
                        out.push(CanonicalStreamEvent::Done(StopReason::parse_anthropic(sr)));
                        self.done_emitted = true;
                    }
                }
                "message_stop" => {
                    if !self.done_emitted {
                        out.push(CanonicalStreamEvent::Done(StopReason::EndTurn));
                        self.done_emitted = true;
                    }
                }
                "error" => {
                    let msg = val
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| val.to_string());
                    return Err(anyhow!("anthropic stream error: {msg}"));
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

#[derive(Debug)]
pub struct SseEncoder {
    model: String,
    started: bool,
    open_text_block: Option<usize>,
    tool_blocks: BTreeMap<usize, usize>,
    next_block_idx: usize,
    usage: Usage,
}

impl SseEncoder {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            started: false,
            open_text_block: None,
            tool_blocks: BTreeMap::new(),
            next_block_idx: 0,
            usage: Usage::default(),
        }
    }

    pub fn encode(&mut self, event: &CanonicalStreamEvent) -> Vec<Bytes> {
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.push(format_sse_json(
                Some("message_start"),
                &json!({
                    "type": "message_start",
                    "message": {
                        "id": "msg_hoverstare",
                        "type": "message",
                        "role": "assistant",
                        "model": self.model,
                        "content": [],
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": { "input_tokens": 0, "output_tokens": 0 }
                    }
                }),
            ));
        }

        match event {
            CanonicalStreamEvent::TextDelta(delta) => {
                let block_idx = match self.open_text_block {
                    Some(idx) => idx,
                    None => {
                        let idx = self.next_block_idx;
                        self.next_block_idx += 1;
                        self.open_text_block = Some(idx);
                        out.push(format_sse_json(
                            Some("content_block_start"),
                            &json!({
                                "type": "content_block_start",
                                "index": idx,
                                "content_block": { "type": "text", "text": "" }
                            }),
                        ));
                        idx
                    }
                };
                out.push(format_sse_json(
                    Some("content_block_delta"),
                    &json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": { "type": "text_delta", "text": delta }
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                if self.tool_blocks.contains_key(index) {
                    return out;
                }
                if let Some(text_idx) = self.open_text_block.take() {
                    out.push(format_sse_json(
                        Some("content_block_stop"),
                        &json!({ "type": "content_block_stop", "index": text_idx }),
                    ));
                }
                let block_idx = self.next_block_idx;
                self.next_block_idx += 1;
                self.tool_blocks.insert(*index, block_idx);
                out.push(format_sse_json(
                    Some("content_block_start"),
                    &json!({
                        "type": "content_block_start",
                        "index": block_idx,
                        "content_block": {
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": {}
                        }
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallArgsDelta { index, delta } => {
                if let Some(&block_idx) = self.tool_blocks.get(index) {
                    out.push(format_sse_json(
                        Some("content_block_delta"),
                        &json!({
                            "type": "content_block_delta",
                            "index": block_idx,
                            "delta": { "type": "input_json_delta", "partial_json": delta }
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                if let Some(block_idx) = self.tool_blocks.remove(index) {
                    out.push(format_sse_json(
                        Some("content_block_stop"),
                        &json!({ "type": "content_block_stop", "index": block_idx }),
                    ));
                }
            }
            CanonicalStreamEvent::Usage(u) => {
                self.usage = *u;
            }
            CanonicalStreamEvent::Done(reason) => {
                if let Some(text_idx) = self.open_text_block.take() {
                    out.push(format_sse_json(
                        Some("content_block_stop"),
                        &json!({ "type": "content_block_stop", "index": text_idx }),
                    ));
                }
                let rem: Vec<usize> = self.tool_blocks.values().copied().collect();
                self.tool_blocks.clear();
                for block_idx in rem {
                    out.push(format_sse_json(
                        Some("content_block_stop"),
                        &json!({ "type": "content_block_stop", "index": block_idx }),
                    ));
                }
                let stop_reason = encode_stop_reason(reason, self.next_block_idx > 0);
                out.push(format_sse_json(
                    Some("message_delta"),
                    &json!({
                        "type": "message_delta",
                        "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                        "usage": encode_usage(self.usage),
                    }),
                ));
                out.push(format_sse_json(
                    Some("message_stop"),
                    &json!({ "type": "message_stop" }),
                ));
            }
        }
        out
    }
}

pub fn parse_usage(val: Option<&Value>) -> Usage {
    let Some(u) = val else {
        return Usage::default();
    };
    Usage {
        input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
        output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
        cached_input_tokens: u
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

fn encode_usage(u: Usage) -> Value {
    json!({
        "input_tokens": u.input_tokens,
        "output_tokens": u.output_tokens,
        "cache_read_input_tokens": u.cached_input_tokens,
    })
}

fn encode_stop_reason(reason: &StopReason, _has_blocks: bool) -> &str {
    match reason {
        StopReason::EndTurn => "end_turn",
        StopReason::ToolUse => "tool_use",
        StopReason::MaxTokens => "max_tokens",
        StopReason::ContentFilter => "end_turn",
        StopReason::Other(s) => s.as_str(),
    }
}

fn extract_anthropic_system(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n"),
        Some(other) => other.to_string(),
    }
}

fn extract_tool_result_text(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ReasoningEffort, ThinkingMode};

    #[test]
    fn anthropic_request_response_and_sse_roundtrip() {
        let req = CanonicalRequest {
            model: "claude-sonnet-4-6".into(),
            system_prompt: "rules".into(),
            messages: vec![
                CanonicalMessage::User(vec![CanonicalPart::Text("hi".into())]),
                CanonicalMessage::Assistant(vec![
                    CanonicalPart::Text("using tool".into()),
                    CanonicalPart::ToolCall {
                        id: "toolu_1".into(),
                        name: "read".into(),
                        arguments: json!({"path": "a.rs"}),
                    },
                ]),
                CanonicalMessage::ToolResult(vec![CanonicalToolResult {
                    call_id: "toolu_1".into(),
                    name: Some("read".into()),
                    content: "ok".into(),
                    is_error: false,
                }]),
            ],
            tools: vec![CanonicalToolDef {
                name: "read".into(),
                description: "read".into(),
                parameters: json!({"type": "object"}),
            }],
            temperature: Some(0.2),
            max_tokens: Some(1024),
            output_schema: Some(json!({"type": "object"})),
            reasoning: ReasoningOptions {
                thinking: Some(ThinkingMode::Enabled),
                effort: Some(ReasoningEffort::High),
            },
            stream: true,
        };
        let wire_req = encode_request(&req, true);
        assert_eq!(wire_req["system"], "rules");
        assert_eq!(wire_req["temperature"], 0.2);
        assert!(encode_request(&req, false).get("temperature").is_none());
        let decoded_req = decode_request(&wire_req).unwrap();
        assert_eq!(decoded_req.system_prompt, "rules");
        assert_eq!(decoded_req.messages.len(), 3);

        let reply = CanonicalReply {
            text: "answer".into(),
            tool_calls: vec![ToolCall {
                id: "toolu_1".into(),
                name: "read".into(),
                arguments: json!({"path": "b.rs"}),
            }],
            usage: Usage {
                input_tokens: 50,
                output_tokens: 25,
                cached_input_tokens: 12,
            },
            had_reasoning: true,
            stop_reason: StopReason::ToolUse,
        };
        let wire_resp = encode_response(&reply, "claude-sonnet-4-6");
        let decoded_resp = decode_response(&wire_resp).unwrap();
        assert_eq!(decoded_resp.text, "answer");
        assert_eq!(decoded_resp.tool_calls[0].id, "toolu_1");
        assert_eq!(decoded_resp.usage.cached_input_tokens, 12);

        let mut enc = SseEncoder::new("claude-sonnet-4-6");
        let mut dec = SseDecoder::default();
        let mut events = Vec::new();
        for ev in reply.to_stream_events() {
            for chunk in enc.encode(&ev) {
                events.extend(dec.feed(&chunk).unwrap());
            }
        }
        events.extend(dec.finish().unwrap());
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CanonicalStreamEvent::TextDelta(t) if t == "answer"))
        );
        assert!(
            events.iter().any(
                |e| matches!(e, CanonicalStreamEvent::Usage(u) if u.cached_input_tokens == 12)
            )
        );

        let mut err_dec = SseDecoder::default();
        assert!(
            err_dec
                .feed(b"event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"overloaded\"}}\n\n")
                .is_err()
        );
    }
}
