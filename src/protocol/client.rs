//! Unified native HTTP client for all four LLM protocols (spec 21).

use std::time::Duration;

use futures::StreamExt as _;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use secrecy::ExposeSecret as _;
use serde_json::Value;

use crate::agent::{AgentError, compaction};
use crate::protocol::ir::{CanonicalReply, CanonicalRequest, StreamAccumulator};
use crate::protocol::{anthropic, gemini, openai_chat, openai_responses};
use crate::provider::{
    AuthHeaderStyle, ProtocolKind, ProviderPreset, ProviderProfile, resolve_api_key,
};
use crate::sanitize::redact_secrets_with_extra;

#[derive(Debug, Clone)]
pub struct ProtocolResponse {
    pub reply: CanonicalReply,
    pub provider_name: String,
    pub failovers: Vec<(String, String, String)>,
}

#[derive(Debug, Clone)]
pub enum UpstreamError {
    Transient {
        status: Option<u16>,
        message: String,
    },
    ContextOverflow(String),
    Fatal {
        status: Option<u16>,
        message: String,
    },
}

impl UpstreamError {
    pub fn into_agent_error(self) -> AgentError {
        match self {
            Self::ContextOverflow(msg) => AgentError::ContextOverflow(msg),
            Self::Transient { message, .. } | Self::Fatal { message, .. } => {
                AgentError::Backend(message)
            }
        }
    }
}

pub fn is_transient_status(status: u16) -> bool {
    status == 408 || status == 429 || (500..600).contains(&status)
}

#[derive(Clone)]
pub struct ProtocolClient {
    external_http: reqwest::Client,
    loopback_http: reqwest::Client,
    pub profiles: Vec<ProviderProfile>,
    pub timeout: Duration,
    pub session_id: String,
}

impl std::fmt::Debug for ProtocolClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.profiles.iter().map(|p| p.name.as_str()).collect();
        f.debug_struct("ProtocolClient")
            .field("profiles", &names)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl ProtocolClient {
    pub fn new(profiles: Vec<ProviderProfile>, timeout: Duration) -> Result<Self, AgentError> {
        if profiles.is_empty() {
            return Err(AgentError::Backend(
                "ProtocolClient requires at least one ProviderProfile".to_string(),
            ));
        }
        let external_http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| AgentError::Backend(format!("failed to build HTTP client: {e}")))?;
        let loopback_http = reqwest::Client::builder()
            .timeout(timeout)
            .no_proxy()
            .build()
            .map_err(|e| {
                AgentError::Backend(format!("failed to build loopback HTTP client: {e}"))
            })?;
        let mut raw = [0u8; 8];
        let _ = getrandom::getrandom(&mut raw);
        let session_id = format!(
            "ses_hoverstare_{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7]
        );
        Ok(Self {
            external_http,
            loopback_http,
            profiles,
            timeout,
            session_id,
        })
    }

    pub fn client_for(&self, url: &str) -> &reqwest::Client {
        if is_loopback_url(url) {
            &self.loopback_http
        } else {
            &self.external_http
        }
    }

    /// Execute a canonical request across `[primary, ...fallback]` until a valid response arrives.
    pub async fn complete(
        &self,
        req: &CanonicalRequest,
        is_reformat: bool,
    ) -> Result<ProtocolResponse, AgentError> {
        let mut failovers = Vec::new();
        let mut last_err: Option<UpstreamError> = None;

        for (idx, profile) in self.profiles.iter().enumerate() {
            let api_key = match resolve_api_key(profile) {
                Ok(key) => key,
                Err(e) if idx > 0 => {
                    tracing::warn!(
                        provider = %profile.name,
                        "skipping fallback provider without API key: {e}"
                    );
                    continue;
                }
                Err(e) => {
                    return Err(AgentError::Backend(e.to_string()));
                }
            };

            let target_model = if is_reformat {
                profile
                    .reformat_model
                    .as_deref()
                    .filter(|m| !m.trim().is_empty())
                    .or_else(|| {
                        (!profile.model.trim().is_empty()).then_some(profile.model.as_str())
                    })
                    .unwrap_or(req.model.as_str())
                    .to_string()
            } else if !profile.model.trim().is_empty() {
                profile.model.clone()
            } else {
                req.model.clone()
            };

            let mut tailored = req.clone();
            tailored.model = target_model;
            tailored.reasoning = profile.reasoning;

            let attempt = tokio::time::timeout(
                self.timeout,
                self.send_single(profile, api_key.expose_secret(), &tailored),
            )
            .await;

            match attempt {
                Ok(Ok(reply)) => {
                    return Ok(ProtocolResponse {
                        reply,
                        provider_name: profile.name.clone(),
                        failovers,
                    });
                }
                Ok(Err(err @ UpstreamError::ContextOverflow(_))) => {
                    return Err(err.into_agent_error());
                }
                Ok(Err(err @ UpstreamError::Fatal { .. })) => {
                    return Err(err.into_agent_error());
                }
                Ok(Err(UpstreamError::Transient { status, message })) => {
                    if let Some(next) = self.profiles.get(idx + 1) {
                        tracing::warn!(
                            from = %profile.name,
                            to = %next.name,
                            reason = %message,
                            "pre-first-byte failover triggered"
                        );
                        failovers.push((profile.name.clone(), next.name.clone(), message.clone()));
                    }
                    last_err = Some(UpstreamError::Transient { status, message });
                }
                Err(_elapsed) => {
                    let msg = format!("upstream timeout after {:?}", self.timeout);
                    if let Some(next) = self.profiles.get(idx + 1) {
                        tracing::warn!(
                            from = %profile.name,
                            to = %next.name,
                            "pre-first-byte failover after timeout"
                        );
                        failovers.push((profile.name.clone(), next.name.clone(), msg.clone()));
                        last_err = Some(UpstreamError::Transient {
                            status: Some(504),
                            message: msg,
                        });
                    } else {
                        return Err(AgentError::Timeout(self.timeout));
                    }
                }
            }
        }

        Err(last_err
            .map(UpstreamError::into_agent_error)
            .unwrap_or_else(|| AgentError::Backend("no provider succeeded".to_string())))
    }

    async fn send_single(
        &self,
        profile: &ProviderProfile,
        api_key: &str,
        req: &CanonicalRequest,
    ) -> Result<CanonicalReply, UpstreamError> {
        let url = endpoint_url(&profile.base_url, profile.protocol, &req.model, req.stream);
        let payload = encode_request(profile.protocol, req, profile.set_temperature);
        let headers = build_headers(profile, api_key, Some(&self.session_id))?;

        let resp = self
            .client_for(&url)
            .post(&url)
            .headers(headers)
            .json(&payload)
            .send()
            .await
            .map_err(|e| UpstreamError::Transient {
                status: None,
                message: redact_secrets_with_extra(&e.to_string(), &[api_key]),
            })?;

        let status = resp.status();
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if !status.is_success() {
            let code = status.as_u16();
            let raw_body = resp.text().await.unwrap_or_default();
            let sanitized = redact_secrets_with_extra(&raw_body, &[api_key]);
            let message = format!("HTTP {code} from {}: {sanitized}", profile.name);
            if compaction::looks_like_context_overflow(&sanitized) {
                return Err(UpstreamError::ContextOverflow(message));
            }
            if is_transient_status(code) {
                return Err(UpstreamError::Transient {
                    status: Some(code),
                    message,
                });
            }
            return Err(UpstreamError::Fatal {
                status: Some(code),
                message,
            });
        }

        if content_type.contains("text/event-stream") || req.stream {
            return decode_sse_response(profile.protocol, resp, api_key).await;
        }

        let body_bytes = resp.bytes().await.map_err(|e| UpstreamError::Transient {
            status: None,
            message: redact_secrets_with_extra(&e.to_string(), &[api_key]),
        })?;
        let val: Value = serde_json::from_slice(&body_bytes).map_err(|e| {
            let preview = String::from_utf8_lossy(&body_bytes[..body_bytes.len().min(300)]);
            UpstreamError::Fatal {
                status: Some(status.as_u16()),
                message: format!(
                    "invalid JSON from {}: {e} ({})",
                    profile.name,
                    redact_secrets_with_extra(&preview, &[api_key])
                ),
            }
        })?;

        decode_response(profile.protocol, &val).map_err(|e| {
            let msg = redact_secrets_with_extra(&e.to_string(), &[api_key]);
            if compaction::looks_like_context_overflow(&msg) {
                UpstreamError::ContextOverflow(msg)
            } else {
                UpstreamError::Fatal {
                    status: Some(status.as_u16()),
                    message: msg,
                }
            }
        })
    }
}

pub enum AnySseDecoder {
    OpenaiChat(openai_chat::SseDecoder),
    OpenaiResponses(openai_responses::SseDecoder),
    Anthropic(anthropic::SseDecoder),
    Gemini(gemini::SseDecoder),
}

impl AnySseDecoder {
    pub fn new(protocol: ProtocolKind) -> Self {
        match protocol {
            ProtocolKind::OpenaiChat => Self::OpenaiChat(Default::default()),
            ProtocolKind::OpenaiResponses => Self::OpenaiResponses(Default::default()),
            ProtocolKind::Anthropic => Self::Anthropic(Default::default()),
            ProtocolKind::Gemini => Self::Gemini(Default::default()),
        }
    }

    pub fn feed(
        &mut self,
        chunk: &[u8],
    ) -> anyhow::Result<Vec<crate::protocol::ir::CanonicalStreamEvent>> {
        match self {
            Self::OpenaiChat(d) => d.feed(chunk),
            Self::OpenaiResponses(d) => d.feed(chunk),
            Self::Anthropic(d) => d.feed(chunk),
            Self::Gemini(d) => d.feed(chunk),
        }
    }

    pub fn finish(&mut self) -> anyhow::Result<Vec<crate::protocol::ir::CanonicalStreamEvent>> {
        match self {
            Self::OpenaiChat(d) => d.finish(),
            Self::OpenaiResponses(d) => d.finish(),
            Self::Anthropic(d) => d.finish(),
            Self::Gemini(d) => d.finish(),
        }
    }

    pub fn had_reasoning(&self) -> bool {
        match self {
            Self::OpenaiChat(d) => d.had_reasoning,
            Self::OpenaiResponses(d) => d.had_reasoning,
            Self::Anthropic(d) => d.had_reasoning,
            Self::Gemini(d) => d.had_reasoning,
        }
    }
}

pub enum AnySseEncoder {
    OpenaiChat(openai_chat::SseEncoder),
    OpenaiResponses(openai_responses::SseEncoder),
    Anthropic(anthropic::SseEncoder),
    Gemini(gemini::SseEncoder),
}

impl AnySseEncoder {
    pub fn new(protocol: ProtocolKind, model: impl Into<String>) -> Self {
        match protocol {
            ProtocolKind::OpenaiChat => Self::OpenaiChat(openai_chat::SseEncoder::new(model)),
            ProtocolKind::OpenaiResponses => {
                Self::OpenaiResponses(openai_responses::SseEncoder::new(model))
            }
            ProtocolKind::Anthropic => Self::Anthropic(anthropic::SseEncoder::new(model)),
            ProtocolKind::Gemini => Self::Gemini(gemini::SseEncoder::new()),
        }
    }

    pub fn encode(
        &mut self,
        event: &crate::protocol::ir::CanonicalStreamEvent,
    ) -> Vec<bytes::Bytes> {
        match self {
            Self::OpenaiChat(e) => e.encode(event),
            Self::OpenaiResponses(e) => e.encode(event),
            Self::Anthropic(e) => e.encode(event),
            Self::Gemini(e) => e.encode(event),
        }
    }
}

async fn decode_sse_response(
    protocol: ProtocolKind,
    resp: reqwest::Response,
    api_key: &str,
) -> Result<CanonicalReply, UpstreamError> {
    let mut stream = resp.bytes_stream();
    let mut acc = StreamAccumulator::default();
    let mut dec = AnySseDecoder::new(protocol);

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| UpstreamError::Fatal {
            status: None,
            message: redact_secrets_with_extra(&e.to_string(), &[api_key]),
        })?;
        let events = dec.feed(&bytes).map_err(|e| map_stream_err(e, api_key))?;
        if dec.had_reasoning() {
            acc.mark_reasoning();
        }
        for ev in events {
            acc.push(ev);
        }
    }
    for ev in dec.finish().map_err(|e| map_stream_err(e, api_key))? {
        acc.push(ev);
    }

    Ok(acc.finish())
}

fn map_stream_err(e: anyhow::Error, api_key: &str) -> UpstreamError {
    let msg = redact_secrets_with_extra(&e.to_string(), &[api_key]);
    if compaction::looks_like_context_overflow(&msg) {
        UpstreamError::ContextOverflow(msg)
    } else {
        UpstreamError::Fatal {
            status: None,
            message: msg,
        }
    }
}

pub fn encode_request(
    protocol: ProtocolKind,
    req: &CanonicalRequest,
    set_temperature: bool,
) -> Value {
    match protocol {
        ProtocolKind::OpenaiChat => openai_chat::encode_request(req, set_temperature),
        ProtocolKind::OpenaiResponses => openai_responses::encode_request(req, set_temperature),
        ProtocolKind::Anthropic => anthropic::encode_request(req, set_temperature),
        ProtocolKind::Gemini => gemini::encode_request(req, set_temperature),
    }
}

pub fn decode_response(protocol: ProtocolKind, body: &Value) -> anyhow::Result<CanonicalReply> {
    match protocol {
        ProtocolKind::OpenaiChat => openai_chat::decode_response(body),
        ProtocolKind::OpenaiResponses => openai_responses::decode_response(body),
        ProtocolKind::Anthropic => anthropic::decode_response(body),
        ProtocolKind::Gemini => gemini::decode_response(body),
    }
}

pub fn encode_response(protocol: ProtocolKind, reply: &CanonicalReply, model: &str) -> Value {
    match protocol {
        ProtocolKind::OpenaiChat => openai_chat::encode_response(reply, model),
        ProtocolKind::OpenaiResponses => openai_responses::encode_response(reply, model),
        ProtocolKind::Anthropic => anthropic::encode_response(reply, model),
        ProtocolKind::Gemini => gemini::encode_response(reply),
    }
}

pub fn build_headers(
    profile: &ProviderProfile,
    api_key: &str,
    session_id: Option<&str>,
) -> Result<HeaderMap, UpstreamError> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    match profile.auth_header {
        AuthHeaderStyle::Bearer => {
            let val = HeaderValue::from_str(&format!("Bearer {api_key}")).map_err(|e| {
                UpstreamError::Fatal {
                    status: None,
                    message: format!("invalid Authorization header value: {e}"),
                }
            })?;
            headers.insert(AUTHORIZATION, val);
        }
        AuthHeaderStyle::XApiKey => {
            let val = HeaderValue::from_str(api_key).map_err(|e| UpstreamError::Fatal {
                status: None,
                message: format!("invalid x-api-key header value: {e}"),
            })?;
            headers.insert("x-api-key", val);
        }
        AuthHeaderStyle::XGoogApiKey => {
            let val = HeaderValue::from_str(api_key).map_err(|e| UpstreamError::Fatal {
                status: None,
                message: format!("invalid x-goog-api-key header value: {e}"),
            })?;
            headers.insert("x-goog-api-key", val);
        }
    }
    if profile.protocol == ProtocolKind::Anthropic {
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    if profile.preset == Some(ProviderPreset::OpencodeGo)
        || profile.base_url.contains("opencode.ai")
    {
        let sid = session_id.unwrap_or("ses_hoverstare");
        if let Ok(val) = HeaderValue::from_str(sid) {
            headers.insert("x-opencode-session", val);
        }
    }
    Ok(headers)
}

pub fn endpoint_url(base_url: &str, protocol: ProtocolKind, model: &str, stream: bool) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let has_version = has_version_path_segment(base);
    match protocol {
        ProtocolKind::OpenaiChat => {
            if base.ends_with("/chat/completions") {
                base.to_string()
            } else if has_version {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            }
        }
        ProtocolKind::OpenaiResponses => {
            if base.ends_with("/responses") {
                base.to_string()
            } else if has_version {
                format!("{base}/responses")
            } else {
                format!("{base}/v1/responses")
            }
        }
        ProtocolKind::Anthropic => {
            if base.ends_with("/messages") {
                base.to_string()
            } else if has_version {
                format!("{base}/messages")
            } else {
                format!("{base}/v1/messages")
            }
        }
        ProtocolKind::Gemini => {
            let clean_model = model.strip_prefix("models/").unwrap_or(model);
            let suffix = if stream {
                ":streamGenerateContent?alt=sse"
            } else {
                ":generateContent"
            };
            if base.ends_with(":generateContent") || base.ends_with(":streamGenerateContent") {
                base.to_string()
            } else if has_version {
                format!("{base}/models/{clean_model}{suffix}")
            } else {
                format!("{base}/v1beta/models/{clean_model}{suffix}")
            }
        }
    }
}

fn has_version_path_segment(base: &str) -> bool {
    let after_scheme = base.split("://").nth(1).unwrap_or(base);
    let Some((_host, path)) = after_scheme.split_once('/') else {
        return false;
    };
    let last = path.rsplit('/').next().unwrap_or("");
    let Some(rest) = last.strip_prefix('v') else {
        return false;
    };
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return false;
    }
    let tail = &rest[digits_end..];
    tail.is_empty() || tail.starts_with("beta") || tail.starts_with("alpha")
}

pub fn is_loopback_url(url: &str) -> bool {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    let host_port = after_scheme.split('/').next().unwrap_or("");
    let host = host_port
        .strip_prefix('[')
        .and_then(|s| s.split(']').next())
        .unwrap_or_else(|| host_port.split(':').next().unwrap_or(""));
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ReasoningOptions;
    use crate::protocol::{CanonicalMessage, CanonicalPart};
    use crate::provider::AuthMode;
    use httpmock::prelude::*;

    fn profile(
        name: &str,
        protocol: ProtocolKind,
        base_url: String,
        env_key: &str,
        preset: Option<ProviderPreset>,
        auth_header: AuthHeaderStyle,
    ) -> ProviderProfile {
        ProviderProfile {
            name: name.into(),
            preset,
            protocol,
            base_url,
            api_key_env: env_key.into(),
            auth: AuthMode::ApiKey,
            auth_header,
            model: "test-model".into(),
            reformat_model: Some("reformat-model".into()),
            context_tokens: Some(64_000),
            set_temperature: true,
            reasoning: ReasoningOptions::default(),
        }
    }

    #[test]
    fn url_loopback_and_header_helpers() {
        assert!(is_transient_status(408));
        assert!(is_transient_status(429));
        assert!(is_transient_status(503));
        assert!(!is_transient_status(400));

        assert!(is_loopback_url("http://127.0.0.1:8080/v1"));
        assert!(is_loopback_url("http://localhost:3000"));
        assert!(is_loopback_url("http://[::1]:8080"));
        assert!(!is_loopback_url("https://api.openai.com/v1"));

        assert_eq!(
            endpoint_url("https://x.test", ProtocolKind::OpenaiChat, "m", false),
            "https://x.test/v1/chat/completions"
        );
        assert_eq!(
            endpoint_url(
                "https://x.test/v1",
                ProtocolKind::OpenaiResponses,
                "m",
                false
            ),
            "https://x.test/v1/responses"
        );
        assert_eq!(
            endpoint_url("https://x.test/v1", ProtocolKind::Anthropic, "m", false),
            "https://x.test/v1/messages"
        );
        assert_eq!(
            endpoint_url("https://x.test", ProtocolKind::Gemini, "models/g1", true),
            "https://x.test/v1beta/models/g1:streamGenerateContent?alt=sse"
        );

        let oc = profile(
            "oc",
            ProtocolKind::OpenaiChat,
            "https://opencode.ai/inference/go/v1".into(),
            "UNUSED",
            Some(ProviderPreset::OpencodeGo),
            AuthHeaderStyle::Bearer,
        );
        let h_oc = build_headers(&oc, "sk-1", Some("ses_test")).unwrap();
        assert_eq!(h_oc.get("x-opencode-session").unwrap(), "ses_test");

        let ant = profile(
            "ant",
            ProtocolKind::Anthropic,
            "https://api.anthropic.com".into(),
            "UNUSED",
            Some(ProviderPreset::Anthropic),
            AuthHeaderStyle::XApiKey,
        );
        let h_ant = build_headers(&ant, "ak-1", None).unwrap();
        assert_eq!(h_ant.get("anthropic-version").unwrap(), "2023-06-01");
        assert_eq!(h_ant.get("x-api-key").unwrap(), "ak-1");

        let gem = profile(
            "gem",
            ProtocolKind::Gemini,
            "https://generativelanguage.googleapis.com".into(),
            "UNUSED",
            Some(ProviderPreset::Gemini),
            AuthHeaderStyle::XGoogApiKey,
        );
        let h_gem = build_headers(&gem, "gk-1", None).unwrap();
        assert_eq!(h_gem.get("x-goog-api-key").unwrap(), "gk-1");
    }

    #[tokio::test]
    async fn client_streams_fails_over_and_redacts_errors() {
        let server = MockServer::start();
        let primary_mock = server.mock(|when, then| {
            when.method(POST).path("/v1/chat/completions");
            then.status(503).body("upstream busy");
        });
        let backup_mock = server.mock(|when, then| {
            when.method(POST).path("/v1/messages");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body("event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n");
        });

        unsafe {
            std::env::set_var("TEST_PROTO_CLIENT_K1", "secret-key-alpha-123");
            std::env::set_var("TEST_PROTO_CLIENT_K2", "secret-key-beta-456");
        }
        let client = ProtocolClient::new(
            vec![
                profile(
                    "p1",
                    ProtocolKind::OpenaiChat,
                    server.base_url(),
                    "TEST_PROTO_CLIENT_K1",
                    None,
                    AuthHeaderStyle::Bearer,
                ),
                profile(
                    "p2",
                    ProtocolKind::Anthropic,
                    server.base_url(),
                    "TEST_PROTO_CLIENT_K2",
                    None,
                    AuthHeaderStyle::XApiKey,
                ),
            ],
            Duration::from_secs(5),
        )
        .unwrap();

        let resp = client
            .complete(
                &CanonicalRequest {
                    model: String::new(),
                    system_prompt: "sys".into(),
                    messages: vec![CanonicalMessage::User(vec![CanonicalPart::Text(
                        "hi".into(),
                    )])],
                    stream: true,
                    ..Default::default()
                },
                true,
            )
            .await
            .unwrap();
        assert_eq!(resp.provider_name, "p2");
        assert_eq!(resp.reply.text, "hello");
        assert_eq!(resp.failovers.len(), 1);
        primary_mock.assert();
        backup_mock.assert();

        // Fatal 400 error redacts API key and reports error.
        let bad_mock = server.mock(|when, then| {
            when.method(POST).path("/bad/v1/chat/completions");
            then.status(400).body("bad key secret-key-alpha-123");
        });
        let bad_client = ProtocolClient::new(
            vec![profile(
                "bad",
                ProtocolKind::OpenaiChat,
                format!("{}/bad", server.base_url()),
                "TEST_PROTO_CLIENT_K1",
                None,
                AuthHeaderStyle::Bearer,
            )],
            Duration::from_secs(5),
        )
        .unwrap();
        let err = bad_client
            .complete(&CanonicalRequest::default(), false)
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("secret-key-alpha-123"));
        bad_mock.assert();
    }
}
