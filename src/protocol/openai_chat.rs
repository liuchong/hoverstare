//! OpenAI Chat Completions (`/v1/chat/completions`) codec (spec 21).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context as _, anyhow};
use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::agent::{ReasoningEffort, ReasoningOptions, ThinkingMode, ToolCall, Usage};
use crate::protocol::ir::{
    CanonicalMessage, CanonicalPart, CanonicalReply, CanonicalRequest, CanonicalStreamEvent,
    CanonicalToolDef, CanonicalToolResult, StopReason, build_call_name_map, drain_sse_events,
    flush_sse_events, format_sse_json,
};

pub fn encode_request(req: &CanonicalRequest, set_temperature: bool) -> Value {
    let mut messages = Vec::new();
    if !req.system_prompt.is_empty() {
        messages.push(json!({
            "role": "system",
            "content": req.system_prompt,
        }));
    }

    for msg in &req.messages {
        match msg {
            CanonicalMessage::User(parts) => {
                let text = collect_text(parts);
                messages.push(json!({
                    "role": "user",
                    "content": text,
                }));
            }
            CanonicalMessage::Assistant(parts) => {
                let text = collect_text(parts);
                let tool_calls: Vec<Value> = parts
                    .iter()
                    .filter_map(|p| match p {
                        CanonicalPart::ToolCall {
                            id,
                            name,
                            arguments,
                        } => Some(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": serde_json::to_string(arguments).unwrap_or_else(|_| "{}".to_string()),
                            }
                        })),
                        CanonicalPart::Text(_) => None,
                    })
                    .collect();

                let mut obj = Map::new();
                obj.insert("role".to_string(), json!("assistant"));
                if tool_calls.is_empty() {
                    obj.insert("content".to_string(), json!(text));
                } else {
                    if text.is_empty() {
                        obj.insert("content".to_string(), Value::Null);
                    } else {
                        obj.insert("content".to_string(), json!(text));
                    }
                    obj.insert("tool_calls".to_string(), Value::Array(tool_calls));
                }
                messages.push(Value::Object(obj));
            }
            CanonicalMessage::ToolResult(results) => {
                for r in results {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": r.call_id,
                        "content": r.content,
                    }));
                }
            }
        }
    }

    let mut body = Map::new();
    body.insert("model".to_string(), json!(req.model));
    body.insert("messages".to_string(), Value::Array(messages));
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        body.insert("tools".to_string(), Value::Array(tools));
    }
    if set_temperature && let Some(temp) = req.temperature {
        body.insert("temperature".to_string(), json!(temp));
    }
    if let Some(max_tokens) = req.max_tokens {
        body.insert("max_tokens".to_string(), json!(max_tokens));
    }
    if req.stream {
        body.insert("stream".to_string(), json!(true));
        body.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }
    if let Some(schema) = &req.output_schema {
        body.insert(
            "response_format".to_string(),
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "hoverstare_output",
                    "strict": true,
                    "schema": schema,
                }
            }),
        );
    }
    if let Some(Value::Object(extra)) = req.reasoning.openai_params() {
        for (k, v) in extra {
            body.insert(k, v);
        }
    }

    Value::Object(body)
}

pub fn decode_request(body: &Value) -> anyhow::Result<CanonicalRequest> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let temperature = body.get("temperature").and_then(Value::as_f64);
    let max_tokens = body
        .get("max_completion_tokens")
        .or_else(|| body.get("max_tokens"))
        .and_then(Value::as_u64);

    let mut system_parts = Vec::new();
    let mut messages = Vec::new();
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();

    if let Some(raw_msgs) = body.get("messages").and_then(Value::as_array) {
        for msg in raw_msgs {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
            match role {
                "system" | "developer" => {
                    let text = extract_text_content(msg.get("content"));
                    if !text.is_empty() {
                        system_parts.push(text);
                    }
                }
                "user" => {
                    let text = extract_text_content(msg.get("content"));
                    messages.push(CanonicalMessage::User(vec![CanonicalPart::Text(text)]));
                }
                "assistant" => {
                    let mut parts = Vec::new();
                    let text = extract_text_content(msg.get("content"));
                    if !text.is_empty() {
                        parts.push(CanonicalPart::Text(text));
                    }
                    if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                        for (idx, tc) in tcs.iter().enumerate() {
                            let id = tc
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("call_{}", idx + 1));
                            let func = tc.get("function").unwrap_or(tc);
                            let name = func
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let raw_args = func.get("arguments");
                            let arguments = parse_arguments_value(raw_args);
                            call_names.insert(id.clone(), name.clone());
                            parts.push(CanonicalPart::ToolCall {
                                id,
                                name,
                                arguments,
                            });
                        }
                    }
                    if parts.is_empty() {
                        parts.push(CanonicalPart::Text(String::new()));
                    }
                    messages.push(CanonicalMessage::Assistant(parts));
                }
                "tool" => {
                    let call_id = msg
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let content = extract_text_content(msg.get("content"));
                    let name = call_names.get(&call_id).cloned();
                    let res = CanonicalToolResult {
                        call_id,
                        name,
                        content,
                        is_error: false,
                    };
                    if let Some(CanonicalMessage::ToolResult(prev)) = messages.last_mut() {
                        prev.push(res);
                    } else {
                        messages.push(CanonicalMessage::ToolResult(vec![res]));
                    }
                }
                _ => {
                    let text = extract_text_content(msg.get("content"));
                    messages.push(CanonicalMessage::User(vec![CanonicalPart::Text(text)]));
                }
            }
        }
    }

    let mut tools = Vec::new();
    if let Some(raw_tools) = body.get("tools").and_then(Value::as_array) {
        for t in raw_tools {
            let func = t.get("function").unwrap_or(t);
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if name.is_empty() {
                continue;
            }
            let description = func
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let parameters = func
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            tools.push(CanonicalToolDef {
                name,
                description,
                parameters,
            });
        }
    }

    let output_schema = body
        .get("response_format")
        .and_then(|rf| {
            rf.get("json_schema")
                .and_then(|js| js.get("schema"))
                .or_else(|| rf.get("schema"))
        })
        .cloned();

    let effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .and_then(ReasoningEffort::parse);
    let thinking = body
        .get("thinking")
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .and_then(ThinkingMode::parse);

    let req = CanonicalRequest {
        model,
        system_prompt: system_parts.join("\n\n"),
        messages,
        tools,
        temperature,
        max_tokens,
        output_schema,
        reasoning: ReasoningOptions { thinking, effort },
        stream,
    };
    let _ = build_call_name_map(&req);
    Ok(req)
}

pub fn decode_response(body: &Value) -> anyhow::Result<CanonicalReply> {
    if let Some(err) = body.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(anyhow!("provider error: {msg}"));
    }

    let choice = body
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .context("openai-chat response missing choices[0]")?;
    let message = choice
        .get("message")
        .context("openai-chat response missing choices[0].message")?;

    let text = extract_text_content(message.get("content"));
    let had_reasoning = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());

    let mut tool_calls = Vec::new();
    if let Some(raw_calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (idx, tc) in raw_calls.iter().enumerate() {
            let id = tc
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{}", idx + 1));
            let func = tc.get("function").unwrap_or(tc);
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let arguments = parse_arguments_value(func.get("arguments"));
            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            });
        }
    }

    let stop_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .map(StopReason::parse_openai)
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
    let finish_reason = match &reply.stop_reason {
        StopReason::EndTurn => {
            if reply.tool_calls.is_empty() {
                "stop"
            } else {
                "tool_calls"
            }
        }
        StopReason::ToolUse => "tool_calls",
        StopReason::MaxTokens => "length",
        StopReason::ContentFilter => "content_filter",
        StopReason::Other(s) => s.as_str(),
    };

    let mut message = Map::new();
    message.insert("role".to_string(), json!("assistant"));
    if reply.tool_calls.is_empty() {
        message.insert("content".to_string(), json!(reply.text));
    } else {
        message.insert(
            "content".to_string(),
            if reply.text.is_empty() {
                Value::Null
            } else {
                json!(reply.text)
            },
        );
        let tcs: Vec<Value> = reply
            .tool_calls
            .iter()
            .map(|tc| {
                json!({
                    "id": tc.id,
                    "type": "function",
                    "function": {
                        "name": tc.name,
                        "arguments": serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_string()),
                    }
                })
            })
            .collect();
        message.insert("tool_calls".to_string(), Value::Array(tcs));
    }

    json!({
        "id": "chatcmpl-hoverstare",
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "message": Value::Object(message),
            "finish_reason": finish_reason,
        }],
        "usage": encode_usage(reply.usage),
    })
}

#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    started_tools: BTreeSet<usize>,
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
            for idx in std::mem::take(&mut self.started_tools) {
                events.push(CanonicalStreamEvent::ToolCallEnd { index: idx });
            }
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
        for (_ev, data) in frames {
            let trimmed = data.trim();
            if trimmed == "[DONE]" {
                for idx in std::mem::take(&mut self.started_tools) {
                    out.push(CanonicalStreamEvent::ToolCallEnd { index: idx });
                }
                if !self.done_emitted {
                    out.push(CanonicalStreamEvent::Done(StopReason::EndTurn));
                    self.done_emitted = true;
                }
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(err) = val.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| err.to_string());
                return Err(anyhow!("stream error: {msg}"));
            }
            if let Some(usage_val) = val.get("usage").filter(|u| !u.is_null()) {
                out.push(CanonicalStreamEvent::Usage(parse_usage(Some(usage_val))));
            }
            let Some(choice) = val
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
            else {
                continue;
            };
            if let Some(delta) = choice.get("delta") {
                if delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    self.had_reasoning = true;
                }
                if let Some(text) = delta.get("content").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    out.push(CanonicalStreamEvent::TextDelta(text.to_string()));
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let index = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let id = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let func = tc.get("function");
                        let name = func
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        if !self.started_tools.contains(&index) {
                            self.started_tools.insert(index);
                            out.push(CanonicalStreamEvent::ToolCallStart {
                                index,
                                id: if id.is_empty() {
                                    format!("call_{}", index + 1)
                                } else {
                                    id
                                },
                                name,
                            });
                        } else if !id.is_empty() || !name.is_empty() {
                            out.push(CanonicalStreamEvent::ToolCallStart { index, id, name });
                        }
                        if let Some(args) = func
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                            && !args.is_empty()
                        {
                            out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                                index,
                                delta: args.to_string(),
                            });
                        }
                    }
                }
            }
            if let Some(reason_str) = choice.get("finish_reason").and_then(Value::as_str) {
                for idx in std::mem::take(&mut self.started_tools) {
                    out.push(CanonicalStreamEvent::ToolCallEnd { index: idx });
                }
                out.push(CanonicalStreamEvent::Done(StopReason::parse_openai(
                    reason_str,
                )));
                self.done_emitted = true;
            }
        }
        Ok(out)
    }
}

#[derive(Debug)]
pub struct SseEncoder {
    model: String,
    id: String,
    usage: Option<Usage>,
}

impl SseEncoder {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            id: "chatcmpl-hoverstare".to_string(),
            usage: None,
        }
    }

    pub fn encode(&mut self, event: &CanonicalStreamEvent) -> Vec<Bytes> {
        let mut out = Vec::new();
        match event {
            CanonicalStreamEvent::TextDelta(text) => {
                out.push(format_sse_json(
                    None,
                    &json!({
                        "id": self.id,
                        "object": "chat.completion.chunk",
                        "model": self.model,
                        "choices": [{
                            "index": 0,
                            "delta": { "role": "assistant", "content": text },
                            "finish_reason": null,
                        }]
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                out.push(format_sse_json(
                    None,
                    &json!({
                        "id": self.id,
                        "object": "chat.completion.chunk",
                        "model": self.model,
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "tool_calls": [{
                                    "index": index,
                                    "id": id,
                                    "type": "function",
                                    "function": { "name": name, "arguments": "" }
                                }]
                            },
                            "finish_reason": null,
                        }]
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallArgsDelta { index, delta } => {
                out.push(format_sse_json(
                    None,
                    &json!({
                        "id": self.id,
                        "object": "chat.completion.chunk",
                        "model": self.model,
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "tool_calls": [{
                                    "index": index,
                                    "function": { "arguments": delta }
                                }]
                            },
                            "finish_reason": null,
                        }]
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallEnd { .. } => {}
            CanonicalStreamEvent::Usage(u) => {
                self.usage = Some(*u);
            }
            CanonicalStreamEvent::Done(reason) => {
                let finish_reason = match reason {
                    StopReason::EndTurn => "stop",
                    StopReason::ToolUse => "tool_calls",
                    StopReason::MaxTokens => "length",
                    StopReason::ContentFilter => "content_filter",
                    StopReason::Other(s) => s.as_str(),
                };
                out.push(format_sse_json(
                    None,
                    &json!({
                        "id": self.id,
                        "object": "chat.completion.chunk",
                        "model": self.model,
                        "choices": [{
                            "index": 0,
                            "delta": {},
                            "finish_reason": finish_reason,
                        }]
                    }),
                ));
                if let Some(u) = self.usage {
                    out.push(format_sse_json(
                        None,
                        &json!({
                            "id": self.id,
                            "object": "chat.completion.chunk",
                            "model": self.model,
                            "choices": [],
                            "usage": encode_usage(u),
                        }),
                    ));
                }
                out.push(Bytes::from_static(b"data: [DONE]\n\n"));
            }
        }
        out
    }
}

pub fn parse_usage(val: Option<&Value>) -> Usage {
    let Some(u) = val else {
        return Usage::default();
    };
    let input_tokens = u
        .get("prompt_tokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = u
        .get("completion_tokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached_input_tokens = u
        .get("prompt_tokens_details")
        .or_else(|| u.get("input_tokens_details"))
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Usage {
        input_tokens,
        output_tokens,
        cached_input_tokens,
    }
}

fn encode_usage(u: Usage) -> Value {
    json!({
        "prompt_tokens": u.input_tokens,
        "completion_tokens": u.output_tokens,
        "total_tokens": u.input_tokens.saturating_add(u.output_tokens),
        "prompt_tokens_details": {
            "cached_tokens": u.cached_input_tokens,
        }
    })
}

fn collect_text(parts: &[CanonicalPart]) -> String {
    let mut out = String::new();
    for part in parts {
        if let CanonicalPart::Text(t) = part
            && !t.is_empty()
        {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(t);
        }
    }
    out
}

pub(crate) fn extract_text_content(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => {
            let mut out = String::new();
            for item in arr {
                if let Some(t) = item.get("text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(t);
                }
            }
            out
        }
        Some(other) => other.to_string(),
    }
}

pub(crate) fn parse_arguments_value(val: Option<&Value>) -> Value {
    match val {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Value::Object(Map::new())
            } else {
                serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(s.clone()))
            }
        }
        Some(other) => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ThinkingMode;

    #[test]
    fn chat_request_response_and_sse_roundtrip() {
        let req = CanonicalRequest {
            model: "deepseek/deepseek-v4.1-flash".into(),
            system_prompt: "be strict".into(),
            messages: vec![
                CanonicalMessage::User(vec![CanonicalPart::Text("inspect".into())]),
                CanonicalMessage::Assistant(vec![
                    CanonicalPart::Text("checking".into()),
                    CanonicalPart::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: json!({"path": "lib.rs"}),
                    },
                ]),
                CanonicalMessage::ToolResult(vec![CanonicalToolResult {
                    call_id: "c1".into(),
                    name: Some("read".into()),
                    content: "fn x(){}".into(),
                    is_error: false,
                }]),
            ],
            tools: vec![CanonicalToolDef {
                name: "read".into(),
                description: "read file".into(),
                parameters: json!({"type": "object"}),
            }],
            temperature: Some(0.1),
            max_tokens: Some(512),
            output_schema: Some(json!({"type": "object", "properties": {}})),
            reasoning: ReasoningOptions {
                thinking: Some(ThinkingMode::Enabled),
                effort: Some(ReasoningEffort::Medium),
            },
            stream: false,
        };
        let wire_req = encode_request(&req, true);
        assert_eq!(wire_req["reasoning_effort"], "medium");
        assert_eq!(wire_req["response_format"]["type"], "json_schema");
        let decoded_req = decode_request(&wire_req).unwrap();
        assert_eq!(decoded_req.system_prompt, "be strict");
        assert_eq!(decoded_req.messages.len(), 3);
        assert_eq!(decoded_req.tools.len(), 1);

        let reply = CanonicalReply {
            text: "done".into(),
            tool_calls: vec![ToolCall {
                id: "c2".into(),
                name: "finish".into(),
                arguments: json!({"ok": true}),
            }],
            usage: Usage {
                input_tokens: 100,
                output_tokens: 20,
                cached_input_tokens: 40,
            },
            had_reasoning: true,
            stop_reason: StopReason::ToolUse,
        };
        let wire_resp = encode_response(&reply, "m");
        let decoded_resp = decode_response(&wire_resp).unwrap();
        assert_eq!(decoded_resp.text, "done");
        assert_eq!(decoded_resp.tool_calls[0].name, "finish");
        assert_eq!(decoded_resp.usage.cached_input_tokens, 40);

        let mut enc = SseEncoder::new("m");
        let mut dec = SseDecoder::default();
        let mut seen = Vec::new();
        for ev in reply.to_stream_events() {
            for chunk in enc.encode(&ev) {
                seen.extend(dec.feed(&chunk).unwrap());
            }
        }
        seen.extend(dec.finish().unwrap());
        assert!(
            seen.iter()
                .any(|e| matches!(e, CanonicalStreamEvent::TextDelta(t) if t == "done"))
        );
        assert!(seen.iter().any(
            |e| matches!(e, CanonicalStreamEvent::ToolCallStart { name, .. } if name == "finish")
        ));

        let mut err_dec = SseDecoder::default();
        let err = err_dec.feed(b"data: {\"error\":{\"message\":\"boom\"}}\n\n");
        assert!(err.is_err());

        assert_eq!(
            extract_text_content(Some(&json!([{"type": "text", "text": "a"}, {"text": "b"}]))),
            "a\nb"
        );
        assert_eq!(parse_arguments_value(Some(&json!("  "))), json!({}));
        assert_eq!(
            parse_arguments_value(Some(&json!("not json"))),
            json!("not json")
        );
    }
}
