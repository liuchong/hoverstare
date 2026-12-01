//! OpenAI Responses API (`/v1/responses`) codec (spec 21).

use std::collections::BTreeMap;

use anyhow::{Context as _, anyhow};
use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::agent::{ReasoningEffort, ReasoningOptions, ToolCall, Usage};
use crate::protocol::ir::{
    CanonicalMessage, CanonicalPart, CanonicalReply, CanonicalRequest, CanonicalStreamEvent,
    CanonicalToolDef, CanonicalToolResult, StopReason, drain_sse_events, flush_sse_events,
    format_sse_json,
};
use crate::protocol::openai_chat::{extract_text_content, parse_arguments_value};

pub fn encode_request(req: &CanonicalRequest, set_temperature: bool) -> Value {
    let mut input = Vec::new();
    for msg in &req.messages {
        match msg {
            CanonicalMessage::User(parts) => {
                let text = collect_text(parts);
                input.push(json!({
                    "role": "user",
                    "content": [{ "type": "input_text", "text": text }],
                }));
            }
            CanonicalMessage::Assistant(parts) => {
                let text = collect_text(parts);
                if !text.is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": text }],
                    }));
                }
                for part in parts {
                    if let CanonicalPart::ToolCall {
                        id,
                        name,
                        arguments,
                    } = part
                    {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": id,
                            "name": name,
                            "arguments": serde_json::to_string(arguments).unwrap_or_else(|_| "{}".to_string()),
                        }));
                    }
                }
            }
            CanonicalMessage::ToolResult(results) => {
                for r in results {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": r.call_id,
                        "output": r.content,
                    }));
                }
            }
        }
    }

    let mut body = Map::new();
    body.insert("model".to_string(), json!(req.model));
    if !req.system_prompt.is_empty() {
        body.insert("instructions".to_string(), json!(req.system_prompt));
    }
    body.insert("input".to_string(), Value::Array(input));
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        body.insert("tools".to_string(), Value::Array(tools));
    }
    if set_temperature && let Some(temp) = req.temperature {
        body.insert("temperature".to_string(), json!(temp));
    }
    if let Some(max_tokens) = req.max_tokens {
        body.insert("max_output_tokens".to_string(), json!(max_tokens));
    }
    if req.stream {
        body.insert("stream".to_string(), json!(true));
    }
    if let Some(schema) = &req.output_schema {
        body.insert(
            "text".to_string(),
            json!({
                "format": {
                    "type": "json_schema",
                    "name": "hoverstare_output",
                    "strict": true,
                    "schema": schema,
                }
            }),
        );
    }
    if let Some(effort) = req.reasoning.effort
        && effort != ReasoningEffort::None
    {
        body.insert(
            "reasoning".to_string(),
            json!({ "effort": effort.as_str() }),
        );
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
    let max_tokens = body.get("max_output_tokens").and_then(Value::as_u64);

    let mut system_parts = Vec::new();
    if let Some(inst) = body.get("instructions").and_then(Value::as_str)
        && !inst.is_empty()
    {
        system_parts.push(inst.to_string());
    }

    let mut messages = Vec::new();
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();

    match body.get("input") {
        Some(Value::String(s)) => {
            messages.push(CanonicalMessage::User(vec![CanonicalPart::Text(s.clone())]));
        }
        Some(Value::Array(items)) => {
            for item in items {
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                match item_type {
                    // Explicit non-simulation rule (spec 21): drop encrypted reasoning blobs.
                    "reasoning" => continue,
                    "function_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("call_1")
                            .to_string();
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let arguments = parse_arguments_value(item.get("arguments"));
                        call_names.insert(call_id.clone(), name.clone());
                        let part = CanonicalPart::ToolCall {
                            id: call_id,
                            name,
                            arguments,
                        };
                        if let Some(CanonicalMessage::Assistant(prev)) = messages.last_mut() {
                            prev.push(part);
                        } else {
                            messages.push(CanonicalMessage::Assistant(vec![part]));
                        }
                    }
                    "function_call_output" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let content = match item.get("output") {
                            Some(Value::String(s)) => s.clone(),
                            Some(other) => other.to_string(),
                            None => String::new(),
                        };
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
                        let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                        let text = extract_responses_content(item.get("content"));
                        match role {
                            "system" | "developer" => {
                                if !text.is_empty() {
                                    system_parts.push(text);
                                }
                            }
                            "assistant" => {
                                if !text.is_empty() {
                                    let part = CanonicalPart::Text(text);
                                    if let Some(CanonicalMessage::Assistant(prev)) =
                                        messages.last_mut()
                                    {
                                        prev.push(part);
                                    } else {
                                        messages.push(CanonicalMessage::Assistant(vec![part]));
                                    }
                                }
                            }
                            _ => {
                                messages
                                    .push(CanonicalMessage::User(vec![CanonicalPart::Text(text)]));
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    let mut tools = Vec::new();
    if let Some(raw_tools) = body.get("tools").and_then(Value::as_array) {
        for t in raw_tools {
            if t.get("type").and_then(Value::as_str) != Some("function") {
                continue;
            }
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
        .get("text")
        .and_then(|t| t.get("format"))
        .and_then(|f| f.get("schema"))
        .cloned();

    let effort = body
        .get("reasoning")
        .and_then(|r| r.get("effort"))
        .and_then(Value::as_str)
        .and_then(ReasoningEffort::parse);

    Ok(CanonicalRequest {
        model,
        system_prompt: system_parts.join("\n\n"),
        messages,
        tools,
        temperature,
        max_tokens,
        output_schema,
        reasoning: ReasoningOptions {
            thinking: None,
            effort,
        },
        stream,
    })
}

pub fn decode_response(body: &Value) -> anyhow::Result<CanonicalReply> {
    if let Some(err) = body.get("error").filter(|e| !e.is_null()) {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(anyhow!("provider error: {msg}"));
    }

    let output = body
        .get("output")
        .and_then(Value::as_array)
        .context("openai-responses body missing output array")?;

    let mut text = String::new();
    let mut tool_calls = Vec::new();
    let mut had_reasoning = false;

    for (idx, item) in output.iter().enumerate() {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "reasoning" => {
                had_reasoning = true;
            }
            "message" => {
                let piece = extract_responses_content(item.get("content"));
                if !piece.is_empty() {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&piece);
                }
            }
            "function_call" => {
                let id = item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{}", idx + 1));
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let arguments = parse_arguments_value(item.get("arguments"));
                tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                });
            }
            _ => {}
        }
    }

    let status = body
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    let stop_reason = match status {
        "incomplete" => {
            let reason = body
                .get("incomplete_details")
                .and_then(|d| d.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("max_output_tokens");
            StopReason::parse_openai(reason)
        }
        _ if !tool_calls.is_empty() => StopReason::ToolUse,
        _ => StopReason::EndTurn,
    };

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
    let mut output = Vec::new();
    if !reply.text.is_empty() {
        output.push(json!({
            "id": "msg_hoverstare_1",
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [{
                "type": "output_text",
                "text": reply.text,
                "annotations": []
            }]
        }));
    }
    for (i, tc) in reply.tool_calls.iter().enumerate() {
        output.push(json!({
            "id": format!("fc_{}", i + 1),
            "type": "function_call",
            "status": "completed",
            "call_id": tc.id,
            "name": tc.name,
            "arguments": serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_string()),
        }));
    }
    let status = if reply.stop_reason == StopReason::MaxTokens {
        "incomplete"
    } else {
        "completed"
    };

    json!({
        "id": "resp_hoverstare",
        "object": "response",
        "status": status,
        "model": model,
        "output": output,
        "usage": encode_usage(reply.usage),
    })
}

#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    item_to_tool_idx: BTreeMap<String, usize>,
    next_tool_idx: usize,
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
            if trimmed == "[DONE]" {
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
                "response.reasoning_summary_text.delta" | "response.reasoning.delta" => {
                    self.had_reasoning = true;
                }
                "response.output_text.delta" => {
                    if let Some(delta) = val.get("delta").and_then(Value::as_str)
                        && !delta.is_empty()
                    {
                        out.push(CanonicalStreamEvent::TextDelta(delta.to_string()));
                    }
                }
                "response.output_item.added" => {
                    if let Some(item) = val.get("item")
                        && item.get("type").and_then(Value::as_str) == Some("function_call")
                    {
                        let item_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("fc_{}", self.next_tool_idx + 1));
                        let index = *self.item_to_tool_idx.entry(item_id).or_insert_with(|| {
                            let idx = self.next_tool_idx;
                            self.next_tool_idx += 1;
                            idx
                        });
                        let id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("call_{}", index + 1));
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        out.push(CanonicalStreamEvent::ToolCallStart { index, id, name });
                    } else if let Some(item) = val.get("item")
                        && item.get("type").and_then(Value::as_str) == Some("reasoning")
                    {
                        self.had_reasoning = true;
                    }
                }
                "response.function_call_arguments.delta" => {
                    let item_id = val
                        .get("item_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let index = if let Some(&idx) = self.item_to_tool_idx.get(item_id) {
                        idx
                    } else {
                        val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize
                    };
                    if let Some(delta) = val.get("delta").and_then(Value::as_str)
                        && !delta.is_empty()
                    {
                        out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                            index,
                            delta: delta.to_string(),
                        });
                    }
                }
                "response.output_item.done" => {
                    if let Some(item) = val.get("item")
                        && item.get("type").and_then(Value::as_str) == Some("function_call")
                    {
                        let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
                        if let Some(&index) = self.item_to_tool_idx.get(item_id) {
                            out.push(CanonicalStreamEvent::ToolCallEnd { index });
                        }
                    }
                }
                "response.completed" | "response.incomplete" => {
                    let resp = val.get("response").unwrap_or(&val);
                    if let Some(u) = resp.get("usage") {
                        out.push(CanonicalStreamEvent::Usage(parse_usage(Some(u))));
                    }
                    let reason = if kind == "response.incomplete" {
                        StopReason::MaxTokens
                    } else if self.next_tool_idx > 0 {
                        StopReason::ToolUse
                    } else {
                        StopReason::EndTurn
                    };
                    out.push(CanonicalStreamEvent::Done(reason));
                    self.done_emitted = true;
                }
                "response.failed" | "error" => {
                    let msg = val
                        .get("response")
                        .and_then(|r| r.get("error"))
                        .or_else(|| val.get("error"))
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| val.to_string());
                    return Err(anyhow!("responses stream failed: {msg}"));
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
    response_id: String,
    started: bool,
    text_output_index: Option<usize>,
    accumulated_text: String,
    output_index: usize,
    tools: BTreeMap<usize, ToolEncoderState>,
    usage: Usage,
}

#[derive(Debug, Clone)]
struct ToolEncoderState {
    item_id: String,
    call_id: String,
    name: String,
    out_idx: usize,
    args_buf: String,
}

impl SseEncoder {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            response_id: "resp_hoverstare".to_string(),
            started: false,
            text_output_index: None,
            accumulated_text: String::new(),
            output_index: 0,
            tools: BTreeMap::new(),
            usage: Usage::default(),
        }
    }

    pub fn encode(&mut self, event: &CanonicalStreamEvent) -> Vec<Bytes> {
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.push(format_sse_json(
                Some("response.created"),
                &json!({
                    "type": "response.created",
                    "response": {
                        "id": self.response_id,
                        "object": "response",
                        "status": "in_progress",
                        "model": self.model,
                        "output": []
                    }
                }),
            ));
        }

        match event {
            CanonicalStreamEvent::TextDelta(delta) => {
                let text_idx = match self.text_output_index {
                    Some(idx) => idx,
                    None => {
                        let idx = self.output_index;
                        self.output_index += 1;
                        self.text_output_index = Some(idx);
                        out.push(format_sse_json(
                            Some("response.output_item.added"),
                            &json!({
                                "type": "response.output_item.added",
                                "output_index": idx,
                                "item": {
                                    "id": "msg_hoverstare_1",
                                    "type": "message",
                                    "status": "in_progress",
                                    "role": "assistant",
                                    "content": []
                                }
                            }),
                        ));
                        out.push(format_sse_json(
                            Some("response.content_part.added"),
                            &json!({
                                "type": "response.content_part.added",
                                "item_id": "msg_hoverstare_1",
                                "output_index": idx,
                                "content_index": 0,
                                "part": { "type": "output_text", "text": "", "annotations": [] }
                            }),
                        ));
                        idx
                    }
                };
                self.accumulated_text.push_str(delta);
                out.push(format_sse_json(
                    Some("response.output_text.delta"),
                    &json!({
                        "type": "response.output_text.delta",
                        "item_id": "msg_hoverstare_1",
                        "output_index": text_idx,
                        "content_index": 0,
                        "delta": delta,
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                if !self.tools.contains_key(index) {
                    let out_idx = self.output_index;
                    self.output_index += 1;
                    let item_id = format!("fc_{}", index + 1);
                    self.tools.insert(
                        *index,
                        ToolEncoderState {
                            item_id: item_id.clone(),
                            call_id: id.clone(),
                            name: name.clone(),
                            out_idx,
                            args_buf: String::new(),
                        },
                    );
                    out.push(format_sse_json(
                        Some("response.output_item.added"),
                        &json!({
                            "type": "response.output_item.added",
                            "output_index": out_idx,
                            "item": {
                                "id": item_id,
                                "type": "function_call",
                                "status": "in_progress",
                                "call_id": id,
                                "name": name,
                                "arguments": ""
                            }
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ToolCallArgsDelta { index, delta } => {
                if let Some(state) = self.tools.get_mut(index) {
                    state.args_buf.push_str(delta);
                    out.push(format_sse_json(
                        Some("response.function_call_arguments.delta"),
                        &json!({
                            "type": "response.function_call_arguments.delta",
                            "item_id": state.item_id,
                            "output_index": state.out_idx,
                            "delta": delta,
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                if let Some(state) = self.tools.get(index) {
                    let args = if state.args_buf.is_empty() {
                        "{}"
                    } else {
                        &state.args_buf
                    };
                    out.push(format_sse_json(
                        Some("response.output_item.done"),
                        &json!({
                            "type": "response.output_item.done",
                            "output_index": state.out_idx,
                            "item": {
                                "id": state.item_id,
                                "type": "function_call",
                                "status": "completed",
                                "call_id": state.call_id,
                                "name": state.name,
                                "arguments": args
                            }
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::Usage(u) => {
                self.usage = *u;
            }
            CanonicalStreamEvent::Done(reason) => {
                let mut completed_output = Vec::new();
                if let Some(text_idx) = self.text_output_index {
                    let msg_item = json!({
                        "id": "msg_hoverstare_1",
                        "type": "message",
                        "status": "completed",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": self.accumulated_text, "annotations": [] }]
                    });
                    out.push(format_sse_json(
                        Some("response.output_text.done"),
                        &json!({
                            "type": "response.output_text.done",
                            "item_id": "msg_hoverstare_1",
                            "output_index": text_idx,
                            "content_index": 0,
                            "text": self.accumulated_text,
                        }),
                    ));
                    out.push(format_sse_json(
                        Some("response.output_item.done"),
                        &json!({
                            "type": "response.output_item.done",
                            "output_index": text_idx,
                            "item": msg_item,
                        }),
                    ));
                    completed_output.push((text_idx, msg_item));
                }
                for state in self.tools.values() {
                    let args = if state.args_buf.is_empty() {
                        "{}"
                    } else {
                        &state.args_buf
                    };
                    completed_output.push((
                        state.out_idx,
                        json!({
                            "id": state.item_id,
                            "type": "function_call",
                            "status": "completed",
                            "call_id": state.call_id,
                            "name": state.name,
                            "arguments": args
                        }),
                    ));
                }
                completed_output.sort_by_key(|(idx, _)| *idx);
                let output_items: Vec<Value> =
                    completed_output.into_iter().map(|(_, v)| v).collect();
                let ev_name = if *reason == StopReason::MaxTokens {
                    "response.incomplete"
                } else {
                    "response.completed"
                };
                out.push(format_sse_json(
                    Some(ev_name),
                    &json!({
                        "type": ev_name,
                        "response": {
                            "id": self.response_id,
                            "object": "response",
                            "status": if *reason == StopReason::MaxTokens { "incomplete" } else { "completed" },
                            "model": self.model,
                            "output": output_items,
                            "usage": encode_usage(self.usage),
                        }
                    }),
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
            .get("input_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

fn encode_usage(u: Usage) -> Value {
    json!({
        "input_tokens": u.input_tokens,
        "output_tokens": u.output_tokens,
        "total_tokens": u.input_tokens.saturating_add(u.output_tokens),
        "input_tokens_details": {
            "cached_tokens": u.cached_input_tokens,
        }
    })
}

fn collect_text(parts: &[CanonicalPart]) -> String {
    let mut out = String::new();
    for p in parts {
        if let CanonicalPart::Text(t) = p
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

fn extract_responses_content(val: Option<&Value>) -> String {
    extract_text_content(val)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ThinkingMode;

    #[test]
    fn responses_request_response_and_sse_roundtrip() {
        let req = CanonicalRequest {
            model: "gpt-5".into(),
            system_prompt: "sys".into(),
            messages: vec![
                CanonicalMessage::User(vec![CanonicalPart::Text("hi".into())]),
                CanonicalMessage::Assistant(vec![
                    CanonicalPart::Text("call".into()),
                    CanonicalPart::ToolCall {
                        id: "call_1".into(),
                        name: "grep".into(),
                        arguments: json!({"q": "foo"}),
                    },
                ]),
                CanonicalMessage::ToolResult(vec![CanonicalToolResult {
                    call_id: "call_1".into(),
                    name: Some("grep".into()),
                    content: "line1".into(),
                    is_error: false,
                }]),
            ],
            tools: vec![CanonicalToolDef {
                name: "grep".into(),
                description: "search".into(),
                parameters: json!({"type": "object"}),
            }],
            temperature: Some(0.3),
            max_tokens: Some(400),
            output_schema: Some(json!({"type": "object"})),
            reasoning: ReasoningOptions {
                thinking: Some(ThinkingMode::Enabled),
                effort: Some(ReasoningEffort::High),
            },
            stream: true,
        };
        let wire_req = encode_request(&req, true);
        assert_eq!(wire_req["instructions"], "sys");
        assert_eq!(wire_req["reasoning"]["effort"], "high");
        let decoded_req = decode_request(&wire_req).unwrap();
        assert_eq!(decoded_req.system_prompt, "sys");
        assert_eq!(decoded_req.messages.len(), 3);
        assert!(decoded_req.stream);

        let reply = CanonicalReply {
            text: "ok".into(),
            tool_calls: vec![ToolCall {
                id: "call_1".into(),
                name: "grep".into(),
                arguments: json!({"q": "bar"}),
            }],
            usage: Usage {
                input_tokens: 30,
                output_tokens: 15,
                cached_input_tokens: 10,
            },
            had_reasoning: false,
            stop_reason: StopReason::MaxTokens,
        };
        let wire_resp = encode_response(&reply, "gpt-5");
        assert_eq!(wire_resp["status"], "incomplete");
        let decoded_resp = decode_response(&wire_resp).unwrap();
        assert_eq!(decoded_resp.text, "ok");
        assert_eq!(decoded_resp.tool_calls[0].id, "call_1");
        assert_eq!(decoded_resp.usage.cached_input_tokens, 10);

        let mut enc = SseEncoder::new("gpt-5");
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
                .any(|e| matches!(e, CanonicalStreamEvent::TextDelta(t) if t == "ok"))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CanonicalStreamEvent::Done(_)))
        );

        let mut err_dec = SseDecoder::default();
        assert!(
            err_dec
                .feed(b"data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"bad\"}}}\n\n")
                .is_err()
        );
    }
}
