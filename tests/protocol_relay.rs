//! Acceptance tests for LoopbackRelay: token auth (401), same-protocol pass-through,
//! cross-protocol Canonical IR streaming translation (agy<->openai-chat, claude<->openai-chat,
//! codex<->anthropic), pre-first-byte failover, and hard API budget rejection (A04, T07-T09).

use std::time::Duration;

use httpmock::prelude::*;
use serde_json::{Value, json};

use hoverstare::agent::ReasoningOptions;
use hoverstare::provider::{AuthMode, ProtocolKind, ProviderProfile};
use hoverstare::relay::{RelayConfig, RelayHandle};

fn profile(
    name: &str,
    protocol: ProtocolKind,
    base_url: String,
    env_key: &str,
    model: &str,
) -> ProviderProfile {
    ProviderProfile {
        name: name.to_string(),
        preset: None,
        protocol,
        base_url,
        api_key_env: env_key.to_string(),
        auth: AuthMode::ApiKey,
        auth_header: protocol.default_auth_header(),
        model: model.to_string(),
        reformat_model: None,
        context_tokens: Some(128_000),
        set_temperature: true,
        reasoning: ReasoningOptions::default(),
    }
}

fn no_proxy_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

#[tokio::test]
async fn a04_relay_auth_passthrough_and_probes() {
    let upstream = MockServer::start();
    unsafe { std::env::set_var("TEST_A04_PASS_KEY", "real-ant-secret") };
    let prof = profile(
        "ant-p",
        ProtocolKind::Anthropic,
        upstream.base_url(),
        "TEST_A04_PASS_KEY",
        "claude-model-upstream",
    );

    let mock = upstream.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .header("x-api-key", "real-ant-secret")
            .body_includes("claude-model-upstream");
        then.status(200).json_body(json!({
            "id": "m1",
            "type": "message",
            "content": [{ "type": "text", "text": "passthrough ok" }],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 11, "output_tokens": 5 }
        }));
    });

    let mut relay = RelayHandle::start(RelayConfig {
        profiles: vec![prof],
        timeout: Duration::from_secs(10),
        max_api_calls: Some(5),
    })
    .await
    .unwrap();

    let client = no_proxy_client();
    let hello = client
        .head(format!("{}/api/hello", relay.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(hello.status().as_u16(), 200);

    // Bad/missing token rejected with 401.
    let unauth = client
        .post(format!("{}/v1/messages", relay.base_url()))
        .json(&json!({"model":"x","max_tokens":10,"messages":[]}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);

    let count_ok = client
        .post(format!("{}/v1/messages/count_tokens", relay.base_url()))
        .header("x-api-key", relay.auth_token())
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(count_ok.status().as_u16(), 200);

    // Valid token hits upstream with model rewritten and real key injected.
    let ok = client
        .post(format!("{}/v1/messages", relay.base_url()))
        .header("x-api-key", relay.auth_token())
        .json(&json!({
            "model": "client-requested-model",
            "max_tokens": 100,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status().as_u16(), 200);
    let body: Value = ok.json().await.unwrap();
    assert_eq!(body["content"][0]["text"], "passthrough ok");
    assert_eq!(mock.calls(), 1);

    let snap = relay.snapshot();
    assert_eq!(snap.usage.input_tokens, 11);
    assert_eq!(snap.usage.output_tokens, 5);
    assert_eq!(snap.active_provider, "ant-p");

    relay.shutdown();
    unsafe { std::env::remove_var("TEST_A04_PASS_KEY") };
}

#[tokio::test]
async fn a04_cross_protocol_streaming_translation_and_failover() {
    let client = no_proxy_client();

    // 1. agy (Gemini SSE) -> openai-chat SSE with tool call + single usage accounting.
    {
        let upstream = MockServer::start();
        unsafe { std::env::set_var("TEST_A04_GEM_OC_KEY", "real-oc-key") };
        let prof = profile(
            "oc",
            ProtocolKind::OpenaiChat,
            upstream.base_url(),
            "TEST_A04_GEM_OC_KEY",
            "deepseek-v4.1-flash",
        );

        let sse = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi \"}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":30,\"completion_tokens\":9,\"prompt_tokens_details\":{\"cached_tokens\":10}}}\n\n",
            "data: [DONE]\n\n"
        );
        upstream.mock(|when, then| {
            when.method(POST).path("/v1/chat/completions");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(sse);
        });

        let mut relay = RelayHandle::start(RelayConfig {
            profiles: vec![prof],
            timeout: Duration::from_secs(10),
            max_api_calls: None,
        })
        .await
        .unwrap();

        let resp = client
            .post(format!("{}/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse", relay.base_url()))
            .header("x-goog-api-key", relay.auth_token())
            .json(&json!({
                "contents": [{"role": "user", "parts": [{"text": "check"}]}],
                "tools": [{"functionDeclarations": [{"name": "read_file", "description": "read", "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}}]}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let text = resp.text().await.unwrap();
        assert!(text.contains("hi "), "{text}");
        assert!(text.contains("functionCall"), "{text}");
        assert!(text.contains("read_file"), "{text}");
        let snap = relay.snapshot();
        assert_eq!(snap.usage.input_tokens, 30);
        assert_eq!(snap.usage.output_tokens, 9);
        assert_eq!(snap.usage.cached_input_tokens, 10);
        relay.shutdown();
        unsafe { std::env::remove_var("TEST_A04_GEM_OC_KEY") };
    }

    // 2. codex (OpenAI Responses SSE) -> anthropic SSE with exact single usage count + failover.
    {
        let bad_upstream = MockServer::start();
        let good_upstream = MockServer::start();
        unsafe {
            std::env::set_var("TEST_A04_FB_BAD", "k-bad");
            std::env::set_var("TEST_A04_FB_GOOD", "k-good");
        }
        let p_bad = profile(
            "primary-bad",
            ProtocolKind::Anthropic,
            bad_upstream.base_url(),
            "TEST_A04_FB_BAD",
            "m-bad",
        );
        let p_good = profile(
            "opencode-ds",
            ProtocolKind::Anthropic,
            good_upstream.base_url(),
            "TEST_A04_FB_GOOD",
            "m-good",
        );

        bad_upstream.mock(|when, then| {
            when.method(POST).path("/v1/messages");
            then.status(503)
                .json_body(json!({"error": {"message": "overloaded"}}));
        });
        let sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":44,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"bridged codex ok\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        good_upstream.mock(|when, then| {
            when.method(POST)
                .path("/v1/messages")
                .header("x-api-key", "k-good");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(sse);
        });

        let mut relay = RelayHandle::start(RelayConfig {
            profiles: vec![p_bad, p_good],
            timeout: Duration::from_secs(10),
            max_api_calls: Some(2),
        })
        .await
        .unwrap();

        let resp = client
            .post(format!("{}/v1/responses", relay.base_url()))
            .header("authorization", format!("Bearer {}", relay.auth_token()))
            .json(&json!({
                "model": "codex-client",
                "input": "hello",
                "stream": true
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("response.output_text.delta"), "{body}");
        assert!(body.contains("bridged codex ok"), "{body}");
        assert!(body.contains("response.completed"), "{body}");

        let snap = relay.snapshot();
        assert_eq!(snap.active_provider, "opencode-ds");
        assert_eq!(snap.failover_events.len(), 1);
        assert_eq!(snap.failover_events[0].from_provider, "primary-bad");
        assert_eq!(snap.failover_events[0].to_provider, "opencode-ds");
        // Verify usage was counted ONCE cleanly (44 input + 7 output), not doubled.
        assert_eq!(snap.usage.input_tokens, 44);
        assert_eq!(snap.usage.output_tokens, 7);

        // Exceeding hard call budget (max_api_calls = 2) triggers 429 on the 3rd request.
        let r2 = client
            .post(format!("{}/v1/responses", relay.base_url()))
            .header("authorization", format!("Bearer {}", relay.auth_token()))
            .json(&json!({"model":"codex-client","input":"second","stream":false}))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status().as_u16(), 200);
        let r3 = client
            .post(format!("{}/v1/responses", relay.base_url()))
            .header("authorization", format!("Bearer {}", relay.auth_token()))
            .json(&json!({"model":"codex-client","input":"third","stream":false}))
            .send()
            .await
            .unwrap();
        assert_eq!(r3.status().as_u16(), 429);

        relay.shutdown();
        unsafe {
            std::env::remove_var("TEST_A04_FB_BAD");
            std::env::remove_var("TEST_A04_FB_GOOD");
        }
    }
}

#[tokio::test]
async fn relay_non_streaming_cross_protocol_auth_errors_and_all_fail() {
    let client = no_proxy_client();
    let relay_dummy_val = ["dummy", "relay", "value", "aaaa"].join("-");
    let upstream = MockServer::start();
    unsafe { std::env::set_var("TEST_RELAY_ALL_MODES_KEY", &relay_dummy_val) };

    upstream.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(200).json_body(json!({
            "id": "chat-1",
            "object": "chat.completion",
            "model": "m-chat",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "bridged json ok"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 12, "completion_tokens": 6}
        }));
    });

    let mut relay = RelayHandle::start(RelayConfig {
        profiles: vec![profile(
            "chat-up",
            ProtocolKind::OpenaiChat,
            upstream.base_url(),
            "TEST_RELAY_ALL_MODES_KEY",
            "m-chat",
        )],
        timeout: Duration::from_secs(10),
        max_api_calls: None,
    })
    .await
    .unwrap();

    // /health returns 200 without auth
    let health = client
        .get(format!("{}/health", relay.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status().as_u16(), 200);

    // 401 across all 4 endpoints & query param rejection
    for path in [
        "/v1/chat/completions",
        "/v1/responses",
        "/v1/messages/count_tokens",
        "/v1beta/models/g:generateContent",
    ] {
        let r = client
            .post(format!("{}{path}?key=wrong", relay.base_url()))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 401, "{path}");
    }

    // 400 malformed JSON across all 4 endpoints (via ?key= auth style too)
    for path in [
        "/v1/chat/completions",
        "/v1/responses",
        "/v1/messages",
        "/v1beta/models/g:generateContent",
    ] {
        let r = client
            .post(format!(
                "{}{path}?key={}",
                relay.base_url(),
                relay.auth_token()
            ))
            .body("{bad-json")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 400, "{path}");
    }

    // Non-streaming cross-protocol bridge from Anthropic, Responses, Gemini, and Chat
    let ant = client
        .post(format!("{}/v1/messages", relay.base_url()))
        .header("x-api-key", relay.auth_token())
        .json(&json!({"model":"c","max_tokens":50,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(ant.status().as_u16(), 200);
    let ant_v: Value = ant.json().await.unwrap();
    assert_eq!(ant_v["content"][0]["text"], "bridged json ok");

    let resp = client
        .post(format!("{}/v1/responses", relay.base_url()))
        .header("authorization", format!("Bearer {}", relay.auth_token()))
        .json(&json!({"model":"c","input":"hi","stream":false}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let resp_v: Value = resp.json().await.unwrap();
    assert_eq!(resp_v["output"][0]["content"][0]["text"], "bridged json ok");

    let gem = client
        .post(format!(
            "{}/v1beta/models/gemini-2.5-pro:generateContent",
            relay.base_url()
        ))
        .header("x-goog-api-key", relay.auth_token())
        .json(&json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(gem.status().as_u16(), 200);
    let gem_v: Value = gem.json().await.unwrap();
    assert_eq!(
        gem_v["candidates"][0]["content"]["parts"][0]["text"],
        "bridged json ok"
    );

    let chat = client
        .post(format!("{}/v1/chat/completions", relay.base_url()))
        .header("authorization", format!("Bearer {}", relay.auth_token()))
        .json(&json!({"model":"c","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status().as_u16(), 200);
    relay.shutdown();

    // All-upstreams-failed path returns 502/500 cleanly without leaking secret.
    let dead = MockServer::start();
    let dead_body = format!("secret leak {relay_dummy_val}");
    dead.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(503).body(dead_body.clone());
    });
    let mut dead_relay = RelayHandle::start(RelayConfig {
        profiles: vec![profile(
            "dead",
            ProtocolKind::OpenaiChat,
            dead.base_url(),
            "TEST_RELAY_ALL_MODES_KEY",
            "m-chat",
        )],
        timeout: Duration::from_secs(5),
        max_api_calls: None,
    })
    .await
    .unwrap();
    let fail_resp = client
        .post(format!("{}/v1/messages", dead_relay.base_url()))
        .header("x-api-key", dead_relay.auth_token())
        .json(&json!({"model":"c","max_tokens":50,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert!(!fail_resp.status().is_success());
    let fail_body = fail_resp.text().await.unwrap();
    assert!(!fail_body.contains(&relay_dummy_val), "{fail_body}");
    dead_relay.shutdown();

    unsafe { std::env::remove_var("TEST_RELAY_ALL_MODES_KEY") };
}

#[tokio::test]
async fn relay_same_protocol_streaming_passthrough_and_missing_fallback_key() {
    let client = no_proxy_client();

    // 1. OpenaiChat -> OpenaiChat SSE passthrough skipping missing-key fallback
    {
        let bad_upstream = MockServer::start();
        let upstream = MockServer::start();
        unsafe { std::env::set_var("TEST_RELAY_PT_OC", "sk-pt-oc-secret") };
        let primary = profile(
            "bad-primary",
            ProtocolKind::OpenaiChat,
            bad_upstream.base_url(),
            "TEST_RELAY_PT_OC",
            "m-bad",
        );
        let unset_fallback = profile(
            "unset-fallback",
            ProtocolKind::OpenaiChat,
            upstream.base_url(),
            "TEST_RELAY_UNSET_MISSING_KEY_XYZ",
            "m-unset",
        );
        let backup = profile(
            "pt-oc",
            ProtocolKind::OpenaiChat,
            upstream.base_url(),
            "TEST_RELAY_PT_OC",
            "deepseek/deepseek-v4.1-flash",
        );

        bad_upstream.mock(|when, then| {
            when.method(POST).path("/v1/chat/completions");
            then.status(503).body("busy");
        });
        let sse = concat!(
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"stream \"}}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pt ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":15,\"completion_tokens\":4}}\n\n",
            "data: [DONE]\n\n"
        );
        upstream.mock(|when, then| {
            when.method(POST).path("/v1/chat/completions");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(sse);
        });

        let mut relay = RelayHandle::start(RelayConfig {
            profiles: vec![primary, unset_fallback, backup],
            timeout: Duration::from_secs(10),
            max_api_calls: None,
        })
        .await
        .unwrap();

        let resp = client
            .post(format!("{}/v1/chat/completions", relay.base_url()))
            .header("authorization", format!("Bearer {}", relay.auth_token()))
            .json(&json!({"model":"c","stream":true,"messages":[{"role":"user","content":"hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let text = resp.text().await.unwrap();
        assert!(text.contains("pt ok"), "{text}");
        let snap = relay.snapshot();
        assert_eq!(snap.usage.input_tokens, 15);
        assert_eq!(snap.usage.output_tokens, 4);
        relay.shutdown();
        unsafe { std::env::remove_var("TEST_RELAY_PT_OC") };
    }

    // 2. Anthropic -> Anthropic SSE passthrough & Gemini -> Gemini SSE passthrough
    {
        let upstream = MockServer::start();
        unsafe { std::env::set_var("TEST_RELAY_PT_ANT", "sk-pt-ant-secret") };
        let ant_sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":8,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ant pt\"}}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        upstream.mock(|when, then| {
            when.method(POST).path("/v1/messages");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(ant_sse);
        });
        let mut relay = RelayHandle::start(RelayConfig {
            profiles: vec![profile(
                "pt-ant",
                ProtocolKind::Anthropic,
                upstream.base_url(),
                "TEST_RELAY_PT_ANT",
                "claude-sonnet-4-6",
            )],
            timeout: Duration::from_secs(10),
            max_api_calls: None,
        })
        .await
        .unwrap();
        let resp = client
            .post(format!("{}/v1/messages", relay.base_url()))
            .header("x-api-key", relay.auth_token())
            .json(&json!({"model":"c","stream":true,"max_tokens":10,"messages":[{"role":"user","content":"hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert!(resp.text().await.unwrap().contains("ant pt"));
        relay.shutdown();
        unsafe { std::env::remove_var("TEST_RELAY_PT_ANT") };
    }

    {
        let upstream = MockServer::start();
        unsafe { std::env::set_var("TEST_RELAY_PT_GEM", "sk-pt-gem-secret") };
        let gem_sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"gem pt\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":9,\"candidatesTokenCount\":2}}\n\n";
        upstream.mock(|when, then| {
            when.method(POST)
                .path("/v1beta/models/gemini-2.5-pro:streamGenerateContent");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(gem_sse);
        });
        let mut relay = RelayHandle::start(RelayConfig {
            profiles: vec![profile(
                "pt-gem",
                ProtocolKind::Gemini,
                upstream.base_url(),
                "TEST_RELAY_PT_GEM",
                "gemini-2.5-pro",
            )],
            timeout: Duration::from_secs(10),
            max_api_calls: None,
        })
        .await
        .unwrap();
        let resp = client
            .post(format!(
                "{}/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse",
                relay.base_url()
            ))
            .header("x-goog-api-key", relay.auth_token())
            .json(&json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert!(resp.text().await.unwrap().contains("gem pt"));
        relay.shutdown();
        unsafe { std::env::remove_var("TEST_RELAY_PT_GEM") };
    }
}
