//! Native multi-protocol ChatClient and BuiltinBackend replacing rig-core (spec 21, spec 22).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::agent::agent_loop::AgentLoop;
use crate::agent::{
    AgentBackend, AgentError, ChatCall, ChatClient, ChatReply, ReviewRequest, ReviewRun, TaskKind,
};
use crate::config::Config;
use crate::prompt::augment_with_runtime_context;
use crate::protocol::ProtocolClient;
use crate::protocol::ir::from_chat_call;
use crate::provider::ProviderProfile;
use crate::relay::FailoverEvent;

pub struct NativeChatClient {
    client: ProtocolClient,
    is_reformat: bool,
    output_schema: Mutex<Option<Value>>,
    active_provider: Mutex<String>,
    failovers: Mutex<Vec<FailoverEvent>>,
}

impl NativeChatClient {
    pub fn new(
        profiles: Vec<ProviderProfile>,
        timeout: Duration,
        is_reformat: bool,
    ) -> Result<Self, AgentError> {
        let initial = profiles.first().map(|p| p.name.clone()).unwrap_or_default();
        let client = ProtocolClient::new(profiles, timeout)?;
        Ok(Self {
            client,
            is_reformat,
            output_schema: Mutex::new(None),
            active_provider: Mutex::new(initial),
            failovers: Mutex::new(Vec::new()),
        })
    }

    pub fn set_output_schema(&self, schema: Option<Value>) {
        *self.output_schema.lock().unwrap_or_else(|e| e.into_inner()) = schema;
    }

    pub fn active_provider(&self) -> String {
        self.active_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn take_failovers(&self) -> Vec<FailoverEvent> {
        std::mem::take(&mut *self.failovers.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[async_trait::async_trait]
impl ChatClient for NativeChatClient {
    async fn complete(&self, call: ChatCall) -> Result<ChatReply, AgentError> {
        let output_schema = self
            .output_schema
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let canonical = from_chat_call(
            &call,
            output_schema,
            crate::agent::ReasoningOptions::default(),
            false,
        );
        let resp = self.client.complete(&canonical, self.is_reformat).await?;
        *self
            .active_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = resp.provider_name;
        if !resp.failovers.is_empty() {
            let mut guard = self.failovers.lock().unwrap_or_else(|e| e.into_inner());
            for (from, to, reason) in resp.failovers {
                guard.push(FailoverEvent {
                    from_provider: from,
                    to_provider: to,
                    reason,
                });
            }
        }
        Ok(resp.reply.into_chat_reply())
    }
}

/// Self-built agent backend (`AgentLoop` + `NativeChatClient`).
pub struct BuiltinBackend {
    client: Arc<NativeChatClient>,
    agent_loop: AgentLoop,
    default_provider: String,
    primary_model: String,
}

impl BuiltinBackend {
    pub fn from_profiles(
        cfg: &Config,
        profiles: Vec<ProviderProfile>,
        window_override: Option<u64>,
        max_rounds: u32,
        is_reformat: bool,
    ) -> Result<Self, AgentError> {
        let primary = profiles.first().ok_or_else(|| {
            AgentError::Backend("BuiltinBackend requires at least one ProviderProfile".to_string())
        })?;
        let window = window_override
            .or(primary.context_tokens)
            .or(cfg.context_tokens)
            .unwrap_or(crate::agent::compaction::DEFAULT_CONTEXT_TOKENS);
        let default_provider = primary.name.clone();
        let primary_model = if is_reformat {
            primary
                .reformat_model
                .clone()
                .unwrap_or_else(|| primary.model.clone())
        } else {
            primary.model.clone()
        };
        let timeout = Duration::from_secs(cfg.timeout_secs.max(1));
        let client = Arc::new(NativeChatClient::new(profiles, timeout, is_reformat)?);
        let compaction = cfg.compaction;
        let agent_loop = AgentLoop::new(client.clone(), compaction, window)
            .with_output_tokens(cfg.max_output_tokens)
            .with_max_rounds(max_rounds);

        Ok(Self {
            client,
            agent_loop,
            default_provider,
            primary_model,
        })
    }
}

#[async_trait::async_trait]
impl AgentBackend for BuiltinBackend {
    async fn review(&self, mut req: ReviewRequest) -> Result<ReviewRun, AgentError> {
        self.client.set_output_schema(req.output_schema.clone());
        if !self.primary_model.trim().is_empty() {
            req.model = self.primary_model.clone();
        }
        let is_develop = req.task_kind == TaskKind::Develop;
        req.system_prompt = augment_with_runtime_context(
            &req.system_prompt,
            req.ci_budget.as_ref(),
            req.session_context.as_ref(),
            is_develop,
        );
        let session_id = req
            .session_context
            .as_ref()
            .map(|ctx| ctx.identity.session_id.clone());
        let vendor_dir = req
            .session_context
            .as_ref()
            .map(|ctx| ctx.vendor_session_dir.clone());

        let mut run = self.agent_loop.review(req).await?;
        run.active_engine = "builtin".to_string();
        let active_provider = self.client.active_provider();
        run.active_provider = if active_provider.is_empty() {
            self.default_provider.clone()
        } else {
            active_provider
        };
        if run.vendor_session_id.is_none() {
            run.vendor_session_id = session_id;
        }
        if run.vendor_session_dir.is_none() {
            run.vendor_session_dir = vendor_dir;
        }
        run.failover_events = self.client.take_failovers();
        Ok(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{AuthMode, ProtocolKind};
    use httpmock::prelude::*;
    use serde_json::json;

    #[tokio::test]
    async fn builtin_backend_overrides_stale_req_model_with_profile_model() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/chat/completions")
                .body_includes("deepseek/deepseek-v4.1-flash");
            then.status(200).json_body(json!({
                "id": "c1",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "OK" },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 1 }
            }));
        });

        let ws = tempfile::tempdir().unwrap();
        unsafe { std::env::set_var("TEST_BUILTIN_MODEL_OVERRIDE_K", "dummy-key-override") };
        let cfg = Config::load_from_workspace(ws.path(), false).unwrap();
        let profile = ProviderProfile {
            name: "cc_ds".into(),
            preset: None,
            protocol: ProtocolKind::OpenaiChat,
            base_url: server.base_url(),
            api_key_env: "TEST_BUILTIN_MODEL_OVERRIDE_K".into(),
            auth: AuthMode::ApiKey,
            auth_header: ProtocolKind::OpenaiChat.default_auth_header(),
            model: "deepseek/deepseek-v4.1-flash".into(),
            reformat_model: Some("reformat-ds".into()),
            context_tokens: Some(128_000),
            set_temperature: false,
            reasoning: Default::default(),
        };

        let be = BuiltinBackend::from_profiles(&cfg, vec![profile], None, 0, false).unwrap();
        let run = be
            .review(ReviewRequest {
                system_prompt: "sys".into(),
                user_prompt: "hi".into(),
                model: "claude-sonnet-4-6".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(run.raw_output, "OK");
        m.assert();
        unsafe { std::env::remove_var("TEST_BUILTIN_MODEL_OVERRIDE_K") };
    }
}
