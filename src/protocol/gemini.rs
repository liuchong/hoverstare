//! Google Gemini (`/v1beta/models/{model}:generateContent` & `:streamGenerateContent`) codec (spec 21).

use std::collections::{BTreeMap, VecDeque};

use anyhow::anyhow;
use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::agent::{ReasoningOptions, ToolCall, Usage};
use crate::protocol::ir::{
    CanonicalMessage, CanonicalPart, CanonicalReply, CanonicalRequest, CanonicalStreamEvent,
    CanonicalToolDef, CanonicalToolResult, StopReason, build_call_name_map, drain_sse_events,
    flush_sse_events, format_sse_json, sanitize_gemini_schema,
};
use crate::protocol::openai_chat::parse_arguments_value;

pub fn encode_request(req: &CanonicalRequest, set_temperature: bool) -> Value {
    let call_names = build_call_name_map(req);
    let mut contents: Vec<Value> = Vec::new();

    for msg in &req.messages {
        match msg {
            CanonicalMessage::User(parts) => {
                let mut g_parts = Vec::new();
                for p in parts {
                    if let CanonicalPart::Text(t) = p {
                        g_parts.push(json!({ "text": t }));
                    }
                }
                push_gemini_content(&mut contents, "user", g_parts);
            }
            CanonicalMessage::Assistant(parts) => {
                let mut g_parts = Vec::new();
                for p in parts {
                    match p {
                        CanonicalPart::Text(t) if !t.is_empty() => {
                            g_parts.push(json!({ "text": t }));
                        }
                        CanonicalPart::ToolCall {
                            name, arguments, ..
                        } => {
                            let args = if arguments.is_object() {
                                arguments.clone()
                            } else {
                                json!({ "value": arguments })
                            };
                            g_parts.push(json!({
                                "functionCall": {
                                    "name": name,
                                    "args": args,
                                }
                            }));
                        }
                        CanonicalPart::Text(_) => {}
                    }
                }
                if !g_parts.is_empty() {
                    push_gemini_content(&mut contents, "model", g_parts);
                }
            }
            CanonicalMessage::ToolResult(results) => {
                let mut g_parts = Vec::new();
                for r in results {
                    let name = r
                        .name
                        .as_deref()
                        .or_else(|| call_names.get(&r.call_id).map(String::as_str))
                        .unwrap_or("tool");
                    g_parts.push(json!({
                        "functionResponse": {
                            "name": name,
                            "response": { "output": r.content }
                        }
                    }));
                }
                push_gemini_content(&mut contents, "user", g_parts);
            }
        }
    }

    let mut body = Map::new();
    if !req.system_prompt.is_empty() {
        body.insert(
            "systemInstruction".to_string(),
            json!({ "parts": [{ "text": req.system_prompt }] }),
        );
    }
    body.insert("contents".to_string(), Value::Array(contents));

    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": sanitize_gemini_schema(&t.parameters),
                })
            })
            .collect();
        body.insert(
            "tools".to_string(),
            json!([{ "functionDeclarations": decls }]),
        );
    }

    let mut gen_cfg = Map::new();
    if set_temperature && let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".to_string(), json!(temp));
    }
    if let Some(max_tokens) = req.max_tokens {
        gen_cfg.insert("maxOutputTokens".to_string(), json!(max_tokens));
    }
    if let Some(schema) = &req.output_schema {
        gen_cfg.insert("responseMimeType".to_string(), json!("application/json"));
        gen_cfg.insert("responseSchema".to_string(), sanitize_gemini_schema(schema));
    }
    if !gen_cfg.is_empty() {
        body.insert("generationConfig".to_string(), Value::Object(gen_cfg));
    }

    Value::Object(body)
}

fn push_gemini_content(contents: &mut Vec<Value>, role: &str, mut parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = contents.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(arr) = last.get_mut("parts").and_then(Value::as_array_mut)
    {
        arr.append(&mut parts);
        return;
    }
    contents.push(json!({
        "role": role,
        "parts": parts,
    }));
}

fn decode_function_response(
    fr: &Value,
    call_queues: &mut BTreeMap<String, VecDeque<String>>,
    next_call_num: &mut usize,
) -> CanonicalToolResult {
    let name = fr
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_string();
    let call_id = fr
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| call_queues.get_mut(&name).and_then(VecDeque::pop_front))
        .unwrap_or_else(|| {
            let id = format!("call_{}", *next_call_num);
            *next_call_num += 1;
            id
        });
    let resp_val = fr.get("response");
    let content = match resp_val {
        Some(Value::Object(map)) if map.len() == 1 && map.contains_key("output") => {
            match &map["output"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }
        }
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    CanonicalToolResult {
        call_id,
        name: Some(name),
        content,
        is_error: false,
    }
}

pub fn decode_request(body: &Value, model: &str, stream: bool) -> anyhow::Result<CanonicalRequest> {
    let system_prompt = body
        .get("systemInstruction")
        .or_else(|| body.get("system_instruction"))
        .and_then(|si| si.get("parts"))
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n\n")
        })
        .unwrap_or_default();

    let mut messages = Vec::new();
    let mut call_queues: BTreeMap<String, VecDeque<String>> = BTreeMap::new();
    let mut next_call_num = 1usize;

    if let Some(raw_contents) = body.get("contents").and_then(Value::as_array) {
        for item in raw_contents {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
            let Some(parts) = item.get("parts").and_then(Value::as_array) else {
                continue;
            };
            if role == "model" || role == "assistant" {
                let mut c_parts = Vec::new();
                let mut tool_results = Vec::new();
                for p in parts {
                    if p.get("thought").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(text) = p.get("text").and_then(Value::as_str) {
                        c_parts.push(CanonicalPart::Text(text.to_string()));
                    } else if let Some(fc) = p.get("functionCall") {
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                let synth = format!("call_{next_call_num}");
                                next_call_num += 1;
                                synth
                            });
                        call_queues
                            .entry(name.clone())
                            .or_default()
                            .push_back(id.clone());
                        let arguments = parse_arguments_value(fc.get("args"));
                        c_parts.push(CanonicalPart::ToolCall {
                            id,
                            name,
                            arguments,
                        });
                    } else if let Some(fr) = p.get("functionResponse") {
                        tool_results.push(decode_function_response(
                            fr,
                            &mut call_queues,
                            &mut next_call_num,
                        ));
                    }
                }
                if !c_parts.is_empty() {
                    messages.push(CanonicalMessage::Assistant(c_parts));
                }
                if !tool_results.is_empty() {
                    messages.push(CanonicalMessage::ToolResult(tool_results));
                }
            } else {
                let mut text_parts = Vec::new();
                let mut tool_results = Vec::new();
                for p in parts {
                    if let Some(text) = p.get("text").and_then(Value::as_str) {
                        text_parts.push(CanonicalPart::Text(text.to_string()));
                    } else if let Some(fr) = p.get("functionResponse") {
                        tool_results.push(decode_function_response(
                            fr,
                            &mut call_queues,
                            &mut next_call_num,
                        ));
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
    }

    let mut tools = Vec::new();
    if let Some(tool_groups) = body.get("tools").and_then(Value::as_array) {
        for group in tool_groups {
            if let Some(decls) = group.get("functionDeclarations").and_then(Value::as_array) {
                for decl in decls {
                    let name = decl
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let description = decl
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let parameters = decl
                        .get("parameters")
                        .or_else(|| decl.get("parametersJsonSchema"))
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                    tools.push(CanonicalToolDef {
                        name,
                        description,
                        parameters,
                    });
                }
            }
        }
    }

    let gen_cfg = body.get("generationConfig");
    let temperature = gen_cfg
        .and_then(|g| g.get("temperature"))
        .and_then(Value::as_f64);
    let max_tokens = gen_cfg
        .and_then(|g| g.get("maxOutputTokens"))
        .and_then(Value::as_u64);
    let output_schema = gen_cfg.and_then(|g| g.get("responseSchema")).cloned();

    Ok(CanonicalRequest {
        model: model.to_string(),
        system_prompt,
        messages,
        tools,
        temperature,
        max_tokens,
        output_schema,
        reasoning: ReasoningOptions::default(),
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
        return Err(anyhow!("gemini error: {msg}"));
    }

    let mut text = String::new();
    let mut tool_calls = Vec::new();
    let mut had_reasoning = false;
    let mut stop_reason = StopReason::EndTurn;

    if let Some(cand) = body
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        if let Some(parts) = cand
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for p in parts {
                if p.get("thought").and_then(Value::as_bool) == Some(true) {
                    had_reasoning = true;
                    continue;
                }
                if let Some(t) = p.get("text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    text.push_str(t);
                }
                if let Some(fc) = p.get("functionCall") {
                    let id = format!("call_{}", tool_calls.len() + 1);
                    let name = fc
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let arguments = parse_arguments_value(fc.get("args"));
                    tool_calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                    });
                }
            }
        }
        if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
            stop_reason = StopReason::parse_gemini(fr);
        }
    }
    if !tool_calls.is_empty() && stop_reason == StopReason::EndTurn {
        stop_reason = StopReason::ToolUse;
    }

    let usage = parse_usage(body.get("usageMetadata"));
    Ok(CanonicalReply {
        text,
        tool_calls,
        usage,
        had_reasoning,
        stop_reason,
    })
}

pub fn encode_response(reply: &CanonicalReply) -> Value {
    let mut parts = Vec::new();
    if !reply.text.is_empty() {
        parts.push(json!({ "text": reply.text }));
    }
    for tc in &reply.tool_calls {
        parts.push(json!({
            "functionCall": {
                "name": tc.name,
                "args": tc.arguments,
            }
        }));
    }
    if parts.is_empty() {
        parts.push(json!({ "text": "" }));
    }
    let finish_reason = match reply.stop_reason {
        StopReason::MaxTokens => "MAX_TOKENS",
        StopReason::ContentFilter => "SAFETY",
        _ => "STOP",
    };

    json!({
        "candidates": [{
            "content": { "role": "model", "parts": parts },
            "finishReason": finish_reason,
            "index": 0,
        }],
        "usageMetadata": encode_usage(reply.usage),
    })
}

#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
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
        for (_ev, data) in frames {
            let trimmed = data.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(err) = val.get("error").filter(|e| !e.is_null()) {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| err.to_string());
                return Err(anyhow!("gemini stream error: {msg}"));
            }
            if let Some(cand) = val
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
            {
                if let Some(parts) = cand
                    .get("content")
                    .and_then(|c| c.get("parts"))
                    .and_then(Value::as_array)
                {
                    for p in parts {
                        if p.get("thought").and_then(Value::as_bool) == Some(true) {
                            self.had_reasoning = true;
                            continue;
                        }
                        if let Some(text) = p.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            out.push(CanonicalStreamEvent::TextDelta(text.to_string()));
                        }
                        if let Some(fc) = p.get("functionCall") {
                            let idx = self.next_tool_idx;
                            self.next_tool_idx += 1;
                            let id = format!("call_{}", idx + 1);
                            let name = fc
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let args = parse_arguments_value(fc.get("args"));
                            let args_str =
                                serde_json::to_string(&args).unwrap_or_else(|_| "{}".to_string());
                            out.push(CanonicalStreamEvent::ToolCallStart {
                                index: idx,
                                id,
                                name,
                            });
                            out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                                index: idx,
                                delta: args_str,
                            });
                            out.push(CanonicalStreamEvent::ToolCallEnd { index: idx });
                        }
                    }
                }
                if let Some(u) = val.get("usageMetadata") {
                    out.push(CanonicalStreamEvent::Usage(parse_usage(Some(u))));
                }
                if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
                    let reason = if self.next_tool_idx > 0 && fr == "STOP" {
                        StopReason::ToolUse
                    } else {
                        StopReason::parse_gemini(fr)
                    };
                    out.push(CanonicalStreamEvent::Done(reason));
                    self.done_emitted = true;
                }
            } else if let Some(u) = val.get("usageMetadata") {
                out.push(CanonicalStreamEvent::Usage(parse_usage(Some(u))));
            }
        }
        Ok(out)
    }
}

#[derive(Debug, Default)]
pub struct SseEncoder {
    pending_tools: BTreeMap<usize, (String, String)>,
    usage: Usage,
}

impl SseEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn encode(&mut self, event: &CanonicalStreamEvent) -> Vec<Bytes> {
        let mut out = Vec::new();
        match event {
            CanonicalStreamEvent::TextDelta(delta) => {
                out.push(format_sse_json(
                    None,
                    &json!({
                        "candidates": [{
                            "content": { "role": "model", "parts": [{ "text": delta }] },
                            "index": 0
                        }]
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallStart { index, name, .. } => {
                let entry = self
                    .pending_tools
                    .entry(*index)
                    .or_insert_with(|| (String::new(), String::new()));
                if !name.is_empty() {
                    entry.0 = name.clone();
                }
            }
            CanonicalStreamEvent::ToolCallArgsDelta { index, delta } => {
                self.pending_tools
                    .entry(*index)
                    .or_insert_with(|| (String::new(), String::new()))
                    .1
                    .push_str(delta);
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                if let Some((name, args_raw)) = self.pending_tools.remove(index) {
                    let args: Value = if args_raw.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(args_raw.trim())
                            .unwrap_or_else(|_| json!({ "raw": args_raw }))
                    };
                    out.push(format_sse_json(
                        None,
                        &json!({
                            "candidates": [{
                                "content": {
                                    "role": "model",
                                    "parts": [{
                                        "functionCall": { "name": name, "args": args }
                                    }]
                                },
                                "index": 0
                            }]
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::Usage(u) => {
                self.usage = *u;
            }
            CanonicalStreamEvent::Done(reason) => {
                let remaining: Vec<usize> = self.pending_tools.keys().copied().collect();
                for idx in remaining {
                    if let Some((name, args_raw)) = self.pending_tools.remove(&idx) {
                        let args: Value =
                            serde_json::from_str(args_raw.trim()).unwrap_or_else(|_| json!({}));
                        out.push(format_sse_json(
                            None,
                            &json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{
                                            "functionCall": { "name": name, "args": args }
                                        }]
                                    },
                                    "index": 0
                                }]
                            }),
                        ));
                    }
                }
                let finish_reason = match reason {
                    StopReason::MaxTokens => "MAX_TOKENS",
                    StopReason::ContentFilter => "SAFETY",
                    _ => "STOP",
                };
                out.push(format_sse_json(
                    None,
                    &json!({
                        "candidates": [{
                            "content": { "role": "model", "parts": [] },
                            "finishReason": finish_reason,
                            "index": 0
                        }],
                        "usageMetadata": encode_usage(self.usage),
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
        input_tokens: u
            .get("promptTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: u
            .get("candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_input_tokens: u
            .get("cachedContentTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

fn encode_usage(u: Usage) -> Value {
    json!({
        "promptTokenCount": u.input_tokens,
        "candidatesTokenCount": u.output_tokens,
        "totalTokenCount": u.input_tokens.saturating_add(u.output_tokens),
        "cachedContentTokenCount": u.cached_input_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ReasoningEffort, ThinkingMode};

    #[test]
    fn gemini_request_response_and_sse_roundtrip() {
        let req = CanonicalRequest {
            model: "gemini-2.5-pro".into(),
            system_prompt: "strict".into(),
            messages: vec![
                CanonicalMessage::User(vec![CanonicalPart::Text("go".into())]),
                CanonicalMessage::Assistant(vec![
                    CanonicalPart::Text("calling".into()),
                    CanonicalPart::ToolCall {
                        id: "c1".into(),
                        name: "grep".into(),
                        arguments: json!({"q": "x"}),
                    },
                ]),
                CanonicalMessage::ToolResult(vec![CanonicalToolResult {
                    call_id: "c1".into(),
                    name: None,
                    content: "hit".into(),
                    is_error: false,
                }]),
            ],
            tools: vec![CanonicalToolDef {
                name: "grep".into(),
                description: "find".into(),
                parameters: json!({"$schema": "x", "type": ["object", "null"]}),
            }],
            temperature: Some(0.2),
            max_tokens: Some(800),
            output_schema: Some(json!({"type": "object", "additionalProperties": false})),
            reasoning: ReasoningOptions {
                thinking: Some(ThinkingMode::Enabled),
                effort: Some(ReasoningEffort::High),
            },
            stream: true,
        };
        let wire_req = encode_request(&req, true);
        assert!(
            wire_req["generationConfig"]["responseSchema"]
                .get("additionalProperties")
                .is_none()
        );
        let decoded_req = decode_request(&wire_req, "gemini-2.5-pro", true).unwrap();
        assert_eq!(decoded_req.system_prompt, "strict");
        assert_eq!(decoded_req.messages.len(), 3);

        let reply = CanonicalReply {
            text: "ok".into(),
            tool_calls: vec![ToolCall {
                id: "call_1".into(),
                name: "grep".into(),
                arguments: json!({"q": "y"}),
            }],
            usage: Usage {
                input_tokens: 40,
                output_tokens: 10,
                cached_input_tokens: 5,
            },
            had_reasoning: false,
            stop_reason: StopReason::ContentFilter,
        };
        let wire_resp = encode_response(&reply);
        assert_eq!(wire_resp["candidates"][0]["finishReason"], "SAFETY");
        let decoded_resp = decode_response(&wire_resp).unwrap();
        assert_eq!(decoded_resp.text, "ok");
        assert_eq!(decoded_resp.tool_calls[0].name, "grep");
        assert_eq!(decoded_resp.usage.cached_input_tokens, 5);

        let mut enc = SseEncoder::new();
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
                .any(|e| matches!(e, CanonicalStreamEvent::Usage(u) if u.cached_input_tokens == 5))
        );

        let mut err_dec = SseDecoder::default();
        assert!(
            err_dec
                .feed(b"data: {\"error\":{\"message\":\"quota\"}}\n\n")
                .is_err()
        );
    }

    #[test]
    fn gemini_decodes_function_response_in_model_role_and_preserves_sse_tool_name() {
        let body = json!({
            "contents": [
                { "role": "user", "parts": [{ "text": "inspect file" }] },
                {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "id": "call-agy-1",
                            "name": "read_file",
                            "args": { "Path": "src/lib.rs" }
                        }
                    }]
                },
                {
                    "role": "model",
                    "parts": [{
                        "functionResponse": {
                            "id": "call-agy-1",
                            "name": "read_file",
                            "response": { "output": "fn main() {}" }
                        }
                    }]
                }
            ]
        });
        let req = decode_request(&body, "gemini-2.5-pro", true).unwrap();
        assert_eq!(req.messages.len(), 3);
        match &req.messages[2] {
            CanonicalMessage::ToolResult(results) => {
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].call_id, "call-agy-1");
                assert_eq!(results[0].name.as_deref(), Some("read_file"));
                assert_eq!(results[0].content, "fn main() {}");
            }
            other => panic!("expected ToolResult message, got {other:?}"),
        }

        let mut enc = SseEncoder::new();
        let _ = enc.encode(&CanonicalStreamEvent::ToolCallStart {
            index: 0,
            id: "c1".into(),
            name: "read_file".into(),
        });
        let _ = enc.encode(&CanonicalStreamEvent::ToolCallStart {
            index: 0,
            id: String::new(),
            name: String::new(),
        });
        let _ = enc.encode(&CanonicalStreamEvent::ToolCallArgsDelta {
            index: 0,
            delta: "{\"Path\":\"a.rs\"}".into(),
        });
        let chunks = enc.encode(&CanonicalStreamEvent::ToolCallEnd { index: 0 });
        let joined: String = chunks
            .iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        assert!(joined.contains("\"name\":\"read_file\""), "{joined}");
    }
}
