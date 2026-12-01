//! Ephemeral loopback HTTP server for external CLI agents (spec 21).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{any, get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::agent::AgentError;
use crate::protocol::ProtocolClient;
use crate::provider::{ProtocolKind, ProviderProfile};
use crate::relay::bridge::{RelayState, handle_llm_request, json_error_response};
use crate::relay::telemetry::{RelayTelemetry, SharedTelemetry};

#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub profiles: Vec<ProviderProfile>,
    pub timeout: Duration,
    pub max_api_calls: Option<u32>,
}

pub struct RelayHandle {
    addr: SocketAddr,
    auth_token: String,
    telemetry: SharedTelemetry,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl RelayHandle {
    pub async fn start(config: RelayConfig) -> Result<Self, AgentError> {
        if config.profiles.is_empty() {
            return Err(AgentError::Backend(
                "RelayConfig requires at least one ProviderProfile".to_string(),
            ));
        }
        let initial_provider = config.profiles[0].name.clone();
        let protocol_client = ProtocolClient::new(config.profiles.clone(), config.timeout)?;
        let telemetry = SharedTelemetry::new(initial_provider);
        let auth_token = generate_ephemeral_token()?;

        let state = Arc::new(RelayState {
            auth_token: auth_token.clone(),
            profiles: config.profiles,
            protocol_client,
            telemetry: telemetry.clone(),
            timeout: config.timeout,
            max_api_calls: config.max_api_calls,
        });

        let app = Router::new()
            .route("/health", get(|| async { (StatusCode::OK, "ok") }))
            .route("/api/hello", any(|| async { StatusCode::OK }))
            .route("/v1/chat/completions", post(handle_openai_chat))
            .route("/chat/completions", post(handle_openai_chat))
            .route("/v1/responses", post(handle_openai_responses))
            .route("/responses", post(handle_openai_responses))
            .route("/v1/messages", post(handle_anthropic))
            .route("/messages", post(handle_anthropic))
            .route("/v1/messages/count_tokens", post(handle_count_tokens))
            .route("/v1beta/models/{*rest}", post(handle_gemini))
            .route("/models/{*rest}", post(handle_gemini))
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| AgentError::Backend(format!("failed to bind loopback relay: {e}")))?;
        let addr = listener
            .local_addr()
            .map_err(|e| AgentError::Backend(format!("failed to read relay addr: {e}")))?;

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let server = axum::serve(listener, app).with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            });
            if let Err(e) = server.await {
                tracing::warn!("loopback relay exited with error: {e}");
            }
        });

        Ok(Self {
            addr,
            auth_token,
            telemetry,
            shutdown_tx: Some(shutdown_tx),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    pub fn snapshot(&self) -> RelayTelemetry {
        self.telemetry.snapshot()
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Debug, Default, Deserialize)]
struct RelayQuery {
    key: Option<String>,
    alt: Option<String>,
}

fn generate_ephemeral_token() -> Result<String, AgentError> {
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw)
        .map_err(|e| AgentError::Backend(format!("failed to generate relay token: {e}")))?;
    let mut hex = String::with_capacity(64);
    for b in raw {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok(format!("hs-relay-{hex}"))
}

fn verify_token(expected: &str, headers: &HeaderMap, query_key: Option<&str>) -> bool {
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(val) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        candidates.push(val.trim());
    }
    if let Some(val) = headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()) {
        candidates.push(val.trim());
    }
    if let Some(val) = headers.get("authorization").and_then(|v| v.to_str().ok())
        && let Some((scheme, bearer)) = val.trim().split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        candidates.push(bearer.trim());
    }
    if let Some(k) = query_key {
        candidates.push(k.trim());
    }
    candidates
        .into_iter()
        .any(|c| constant_time_eq(c.as_bytes(), expected.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_body(body: &Bytes) -> Result<Value, Box<Response>> {
    serde_json::from_slice(body).map_err(|e| {
        Box::new(json_error_response(
            StatusCode::BAD_REQUEST,
            &format!("invalid JSON request body: {e}"),
            "invalid_request_error",
        ))
    })
}

async fn handle_openai_chat(
    State(state): State<Arc<RelayState>>,
    headers: HeaderMap,
    Query(query): Query<RelayQuery>,
    body: Bytes,
) -> Response {
    if !verify_token(&state.auth_token, &headers, query.key.as_deref()) {
        return json_error_response(
            StatusCode::UNAUTHORIZED,
            "invalid relay authentication token",
            "authentication_error",
        );
    }
    let raw = match parse_body(&body) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    handle_llm_request(state, ProtocolKind::OpenaiChat, None, None, raw).await
}

async fn handle_openai_responses(
    State(state): State<Arc<RelayState>>,
    headers: HeaderMap,
    Query(query): Query<RelayQuery>,
    body: Bytes,
) -> Response {
    if !verify_token(&state.auth_token, &headers, query.key.as_deref()) {
        return json_error_response(
            StatusCode::UNAUTHORIZED,
            "invalid relay authentication token",
            "authentication_error",
        );
    }
    let raw = match parse_body(&body) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    handle_llm_request(state, ProtocolKind::OpenaiResponses, None, None, raw).await
}

async fn handle_anthropic(
    State(state): State<Arc<RelayState>>,
    headers: HeaderMap,
    Query(query): Query<RelayQuery>,
    body: Bytes,
) -> Response {
    if !verify_token(&state.auth_token, &headers, query.key.as_deref()) {
        return json_error_response(
            StatusCode::UNAUTHORIZED,
            "invalid relay authentication token",
            "authentication_error",
        );
    }
    let raw = match parse_body(&body) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    handle_llm_request(state, ProtocolKind::Anthropic, None, None, raw).await
}

async fn handle_count_tokens(
    State(state): State<Arc<RelayState>>,
    headers: HeaderMap,
    Query(query): Query<RelayQuery>,
) -> Response {
    if !verify_token(&state.auth_token, &headers, query.key.as_deref()) {
        return json_error_response(
            StatusCode::UNAUTHORIZED,
            "invalid relay authentication token",
            "authentication_error",
        );
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(
            json!({ "input_tokens": 0 }).to_string(),
        ))
        .unwrap_or_else(|_| Response::new(axum::body::Body::empty()))
}

async fn handle_gemini(
    State(state): State<Arc<RelayState>>,
    Path(rest): Path<String>,
    headers: HeaderMap,
    Query(query): Query<RelayQuery>,
    body: Bytes,
) -> Response {
    if !verify_token(&state.auth_token, &headers, query.key.as_deref()) {
        return json_error_response(
            StatusCode::UNAUTHORIZED,
            "invalid relay authentication token",
            "authentication_error",
        );
    }
    let raw = match parse_body(&body) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let (model, method) = rest
        .split_once(':')
        .unwrap_or((rest.as_str(), "generateContent"));
    let stream_hint =
        Some(method.contains("streamGenerateContent") || query.alt.as_deref() == Some("sse"));
    handle_llm_request(
        state,
        ProtocolKind::Gemini,
        Some(model.to_string()),
        stream_hint,
        raw,
    )
    .await
}
