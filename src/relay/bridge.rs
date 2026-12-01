//! Protocol pass-through, Canonical IR streaming bridge, and pre-first-byte failover (spec 21).

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use futures::{StreamExt as _, stream};
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent::Usage;
use crate::protocol::ir::{CanonicalRequest, CanonicalStreamEvent, StreamAccumulator};
use crate::protocol::{
    AnySseDecoder, AnySseEncoder, ProtocolClient, anthropic, build_headers, decode_response,
    encode_request, encode_response, endpoint_url, gemini, is_transient_status, openai_chat,
    openai_responses,
};
use crate::provider::{ProtocolKind, ProviderProfile, resolve_api_key};
use crate::relay::telemetry::SharedTelemetry;
use crate::sanitize::redact_secrets_with_extra;

pub struct RelayState {
    pub auth_token: String,
    pub profiles: Vec<ProviderProfile>,
    pub protocol_client: ProtocolClient,
    pub telemetry: SharedTelemetry,
    pub timeout: Duration,
    pub max_api_calls: Option<u32>,
}

pub async fn handle_llm_request(
    state: Arc<RelayState>,
    inbound_protocol: ProtocolKind,
    inbound_model: Option<String>,
    inbound_stream_hint: Option<bool>,
    raw_body: Value,
) -> Response {
    if state
        .telemetry
        .try_reserve_call(state.max_api_calls)
        .is_none()
    {
        return json_error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "hoverstare relay API call budget exhausted; wrap up and provide your final answer now",
            "rate_limit_error",
        );
    }

    let wants_stream = inbound_stream_hint
        .or_else(|| raw_body.get("stream").and_then(Value::as_bool))
        .unwrap_or(false);
    let resp_model = inbound_model
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| raw_body.get("model").and_then(Value::as_str))
        .unwrap_or("hoverstare-relay")
        .to_string();

    let mut cached_canonical: Option<CanonicalRequest> = None;
    let mut pending_failover: Option<(String, String)> = None;
    let mut last_error: Option<(StatusCode, String)> = None;

    for (idx, profile) in state.profiles.iter().enumerate() {
        let api_key = match resolve_api_key(profile) {
            Ok(k) => k,
            Err(e) if idx > 0 => {
                tracing::warn!(
                    provider = %profile.name,
                    "relay skipping fallback provider without key: {e}"
                );
                continue;
            }
            Err(e) => {
                return json_error_response(
                    StatusCode::BAD_GATEWAY,
                    &e.to_string(),
                    "configuration_error",
                );
            }
        };

        let is_passthrough = inbound_protocol == profile.protocol;
        let payload = if is_passthrough {
            rewrite_passthrough_body(&raw_body, profile)
        } else {
            if cached_canonical.is_none() {
                match decode_inbound_request(
                    inbound_protocol,
                    inbound_model.as_deref(),
                    wants_stream,
                    &raw_body,
                ) {
                    Ok(c) => cached_canonical = Some(c),
                    Err(e) => {
                        return json_error_response(
                            StatusCode::BAD_REQUEST,
                            &format!(
                                "failed to decode {} request: {e}",
                                inbound_protocol.as_str()
                            ),
                            "invalid_request_error",
                        );
                    }
                }
            }
            let mut canonical = cached_canonical.clone().unwrap_or_default();
            canonical.model = profile.model.clone();
            canonical.stream = wants_stream;
            canonical.reasoning = profile.reasoning;
            encode_request(profile.protocol, &canonical, profile.set_temperature)
        };

        let upstream_url = endpoint_url(
            &profile.base_url,
            profile.protocol,
            &profile.model,
            wants_stream,
        );
        let headers = match build_headers(
            profile,
            api_key.expose_secret(),
            Some(&state.protocol_client.session_id),
        ) {
            Ok(h) => h,
            Err(e) => {
                return json_error_response(
                    StatusCode::BAD_GATEWAY,
                    &e.into_agent_error().to_string(),
                    "configuration_error",
                );
            }
        };

        let send_fut = state
            .protocol_client
            .client_for(&upstream_url)
            .post(&upstream_url)
            .headers(headers)
            .json(&payload)
            .send();

        let resp = match tokio::time::timeout(state.timeout, send_fut).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let msg = redact_secrets_with_extra(&e.to_string(), &[api_key.expose_secret()]);
                pending_failover = Some((profile.name.clone(), msg.clone()));
                last_error = Some((StatusCode::BAD_GATEWAY, msg));
                continue;
            }
            Err(_) => {
                let msg = format!("upstream timeout after {:?}", state.timeout);
                pending_failover = Some((profile.name.clone(), msg.clone()));
                last_error = Some((StatusCode::GATEWAY_TIMEOUT, msg));
                continue;
            }
        };

        let status = resp.status();
        let code = status.as_u16();
        if !status.is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            let redacted = redact_secrets_with_extra(&err_text, &[api_key.expose_secret()]);
            if is_transient_status(code) && idx + 1 < state.profiles.len() {
                pending_failover = Some((profile.name.clone(), format!("HTTP {code}: {redacted}")));
                last_error = Some((
                    StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                    redacted,
                ));
                continue;
            }
            return raw_status_json_response(
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                redacted,
            );
        }

        // Committed to this upstream profile before emitting the first response byte.
        if let Some((from, reason)) = pending_failover.take() {
            state
                .telemetry
                .record_failover(&from, &profile.name, &reason);
        }
        state.telemetry.set_active_provider(&profile.name);

        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let upstream_is_sse = content_type.contains("text/event-stream");

        return deliver_upstream_response(
            state.telemetry.clone(),
            inbound_protocol,
            profile.protocol,
            is_passthrough,
            upstream_is_sse,
            wants_stream,
            resp_model,
            api_key.expose_secret().to_string(),
            resp,
        )
        .await;
    }

    let (status, msg) = last_error.unwrap_or_else(|| {
        (
            StatusCode::BAD_GATEWAY,
            "all configured providers failed before first byte".to_string(),
        )
    });
    json_error_response(status, &msg, "upstream_error")
}

#[allow(clippy::too_many_arguments)]
async fn deliver_upstream_response(
    telemetry: SharedTelemetry,
    inbound_protocol: ProtocolKind,
    upstream_protocol: ProtocolKind,
    is_passthrough: bool,
    upstream_is_sse: bool,
    wants_stream: bool,
    resp_model: String,
    api_key: String,
    resp: reqwest::Response,
) -> Response {
    if is_passthrough && upstream_is_sse {
        let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(64);
        tokio::spawn(async move {
            let mut stream = resp.bytes_stream();
            let mut dec = AnySseDecoder::new(upstream_protocol);
            let mut final_usage: Option<Usage> = None;
            while let Some(chunk_res) = stream.next().await {
                match chunk_res {
                    Ok(bytes) => {
                        if let Ok(events) = dec.feed(&bytes) {
                            update_latest_usage(&mut final_usage, &events);
                        }
                        if tx.send(Ok(bytes)).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            "passthrough SSE read error: {}",
                            redact_secrets_with_extra(&e.to_string(), &[&api_key])
                        );
                        break;
                    }
                }
            }
            if let Ok(events) = dec.finish() {
                update_latest_usage(&mut final_usage, &events);
            }
            if let Some(u) = final_usage {
                telemetry.record_usage(u);
            }
        });
        return sse_response_from_rx(rx);
    }

    if is_passthrough && !upstream_is_sse {
        let body_bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                return json_error_response(
                    StatusCode::BAD_GATEWAY,
                    &redact_secrets_with_extra(&e.to_string(), &[&api_key]),
                    "upstream_error",
                );
            }
        };
        if let Ok(val) = serde_json::from_slice::<Value>(&body_bytes) {
            telemetry.record_usage(extract_usage(upstream_protocol, &val));
        }
        return json_bytes_response(StatusCode::OK, body_bytes);
    }

    // Cross-protocol bridge path.
    if upstream_is_sse {
        if wants_stream {
            let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(64);
            tokio::spawn(async move {
                let mut stream = resp.bytes_stream();
                let mut dec = AnySseDecoder::new(upstream_protocol);
                let mut enc = AnySseEncoder::new(inbound_protocol, resp_model);
                let mut saw_done = false;
                let mut final_usage: Option<Usage> = None;

                while let Some(chunk_res) = stream.next().await {
                    match chunk_res {
                        Ok(bytes) => {
                            if let Ok(events) = dec.feed(&bytes) {
                                update_latest_usage(&mut final_usage, &events);
                                for ev in events {
                                    if matches!(ev, CanonicalStreamEvent::Done(_)) {
                                        saw_done = true;
                                    }
                                    for frame in enc.encode(&ev) {
                                        if tx.send(Ok(frame)).await.is_err() {
                                            if let Some(u) = final_usage {
                                                telemetry.record_usage(u);
                                            }
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                "bridged SSE read error: {}",
                                redact_secrets_with_extra(&e.to_string(), &[&api_key])
                            );
                            break;
                        }
                    }
                }
                if !saw_done && let Ok(events) = dec.finish() {
                    update_latest_usage(&mut final_usage, &events);
                    for ev in events {
                        for frame in enc.encode(&ev) {
                            if tx.send(Ok(frame)).await.is_err() {
                                if let Some(u) = final_usage {
                                    telemetry.record_usage(u);
                                }
                                return;
                            }
                        }
                    }
                }
                if let Some(u) = final_usage {
                    telemetry.record_usage(u);
                }
            });
            return sse_response_from_rx(rx);
        }

        // Upstream sent SSE even though client wanted JSON.
        let mut stream = resp.bytes_stream();
        let mut dec = AnySseDecoder::new(upstream_protocol);
        let mut acc = StreamAccumulator::default();
        while let Some(Ok(bytes)) = stream.next().await {
            if let Ok(events) = dec.feed(&bytes) {
                for ev in events {
                    acc.push(ev);
                }
            }
        }
        if let Ok(events) = dec.finish() {
            for ev in events {
                acc.push(ev);
            }
        }
        let reply = acc.finish();
        telemetry.record_usage(reply.usage);
        let out_val = encode_response(inbound_protocol, &reply, &resp_model);
        return json_value_response(StatusCode::OK, &out_val);
    }

    // Upstream returned JSON.
    let body_bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                &redact_secrets_with_extra(&e.to_string(), &[&api_key]),
                "upstream_error",
            );
        }
    };
    let val: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(e) => {
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("invalid JSON from upstream: {e}"),
                "upstream_error",
            );
        }
    };
    let reply = match decode_response(upstream_protocol, &val) {
        Ok(r) => r,
        Err(e) => {
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                &redact_secrets_with_extra(&e.to_string(), &[&api_key]),
                "upstream_error",
            );
        }
    };
    telemetry.record_usage(reply.usage);

    if wants_stream {
        let events = reply.to_stream_events();
        let mut enc = AnySseEncoder::new(inbound_protocol, resp_model);
        let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(32);
        tokio::spawn(async move {
            for ev in events {
                for frame in enc.encode(&ev) {
                    if tx.send(Ok(frame)).await.is_err() {
                        return;
                    }
                }
            }
        });
        return sse_response_from_rx(rx);
    }

    let out_val = encode_response(inbound_protocol, &reply, &resp_model);
    json_value_response(StatusCode::OK, &out_val)
}

fn rewrite_passthrough_body(raw_body: &Value, profile: &ProviderProfile) -> Value {
    let mut obj = raw_body.as_object().cloned().unwrap_or_default();
    if profile.protocol != ProtocolKind::Gemini {
        obj.insert("model".to_string(), json!(profile.model));
    }
    if !profile.set_temperature {
        obj.remove("temperature");
    }
    Value::Object(obj)
}

fn decode_inbound_request(
    protocol: ProtocolKind,
    model: Option<&str>,
    stream: bool,
    raw_body: &Value,
) -> anyhow::Result<CanonicalRequest> {
    match protocol {
        ProtocolKind::OpenaiChat => openai_chat::decode_request(raw_body),
        ProtocolKind::OpenaiResponses => openai_responses::decode_request(raw_body),
        ProtocolKind::Anthropic => anthropic::decode_request(raw_body),
        ProtocolKind::Gemini => gemini::decode_request(raw_body, model.unwrap_or(""), stream),
    }
}

fn extract_usage(protocol: ProtocolKind, body: &Value) -> Usage {
    match protocol {
        ProtocolKind::OpenaiChat => openai_chat::parse_usage(body.get("usage")),
        ProtocolKind::OpenaiResponses => openai_responses::parse_usage(body.get("usage")),
        ProtocolKind::Anthropic => anthropic::parse_usage(body.get("usage")),
        ProtocolKind::Gemini => gemini::parse_usage(body.get("usageMetadata")),
    }
}

fn update_latest_usage(target: &mut Option<Usage>, events: &[CanonicalStreamEvent]) {
    for ev in events {
        if let CanonicalStreamEvent::Usage(u) = ev {
            match target {
                Some(prev) => {
                    if u.input_tokens > 0 {
                        prev.input_tokens = u.input_tokens;
                    }
                    if u.output_tokens > 0 {
                        prev.output_tokens = u.output_tokens;
                    }
                    if u.cached_input_tokens > 0 {
                        prev.cached_input_tokens = u.cached_input_tokens;
                    }
                }
                None => *target = Some(*u),
            }
        }
    }
}

fn sse_response_from_rx(rx: mpsc::Receiver<Result<Bytes, Infallible>>) -> Response {
    let body_stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut resp = Response::new(Body::from_stream(body_stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

fn json_value_response(status: StatusCode, val: &Value) -> Response {
    let bytes = Bytes::from(val.to_string());
    json_bytes_response(status, bytes)
}

fn json_bytes_response(status: StatusCode, bytes: Bytes) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

fn raw_status_json_response(status: StatusCode, body: String) -> Response {
    if serde_json::from_str::<Value>(&body).is_ok() {
        json_bytes_response(status, Bytes::from(body))
    } else {
        json_error_response(status, &body, "upstream_error")
    }
}

pub fn json_error_response(status: StatusCode, message: &str, err_type: &str) -> Response {
    let val = json!({
        "error": {
            "message": message,
            "type": err_type,
        }
    });
    json_value_response(status, &val)
}
