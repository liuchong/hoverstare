//! Acceptance tests for NativeChatClient and BuiltinBackend across all four protocols
//! (openai-chat, openai-responses, anthropic, gemini) including tool calls, cached usage,
//! and context overflow mapping (A03, T06).

use std::time::Duration;

use httpmock::prelude::*;
use serde_json::json;

use hoverstare::agent::tools::ToolShared;
use hoverstare::agent::{AgentBackend, Budget, ReviewRequest, TaskKind, ToolRegistry};
use hoverstare::config::Config;
use hoverstare::provider::{AuthMode, ProtocolKind, ProviderProfile};

fn make_profile(
    name: &str,
    protocol: ProtocolKind,
    base_url: String,
    api_key_env: &str,
    model: &str,
) -> ProviderProfile {
    ProviderProfile {
        name: name.to_string(),
        preset: None,
        protocol,
        base_url,
        api_key_env: api_key_env.to_string(),
        auth: AuthMode::ApiKey,
        auth_header: protocol.default_auth_header(),
        model: model.to_string(),
        reformat_model: Some(model.to_string()),
        context_tokens: Some(128_000),
        set_temperature: true,
        reasoning: Default::default(),
    }
}

fn minimal_cfg(ws: &std::path::Path, env_name: &str) -> Config {
    let gh = ws.join(".github");
    std::fs::create_dir_all(&gh).unwrap();
    std::fs::write(
        gh.join("hoverstare.toml"),
        format!(
            r#"
[providers.p]
protocol = "openai-chat"
base_url = "http://127.0.0.1:9"
api_key_env = "{env_name}"
model = "test-model"
"#
        ),
    )
    .unwrap();
    Config::load_from_workspace(ws, false).unwrap()
}

#[tokio::test]
async fn a03_four_protocols_tool_calls_and_cached_usage() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("lib.rs"), "pub fn answer() -> i32 { 42 }\n").unwrap();

    // 1. OpenAI Chat (tool call + final answer + cached tokens)
    {
        let server = MockServer::start();
        unsafe { std::env::set_var("TEST_A03_CHAT_KEY", "k-chat") };
        let cfg = minimal_cfg(ws.path(), "TEST_A03_CHAT_KEY");
        let prof = make_profile(
            "p-chat",
            ProtocolKind::OpenaiChat,
            server.base_url(),
            "TEST_A03_CHAT_KEY",
            "m-chat",
        );

        let m_tool = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/chat/completions")
                .header("authorization", "Bearer k-chat")
                .body_excludes("pub fn answer");
            then.status(200).json_body(json!({
                "id": "c1",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_read_1",
                            "type": "function",
                            "function": {
                                "name": "read_file",
                                "arguments": "{\"path\":\"lib.rs\"}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }],
                "usage": {
                    "prompt_tokens": 100,
                    "completion_tokens": 20,
                    "prompt_tokens_details": { "cached_tokens": 40 }
                }
            }));
        });
        let m_final = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/chat/completions")
                .body_includes("pub fn answer");
            then.status(200).json_body(json!({
                "id": "c2",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "answer is 42" },
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 120,
                    "completion_tokens": 15,
                    "prompt_tokens_details": { "cached_tokens": 80 }
                }
            }));
        });

        let backend = hoverstare::agent::native_client::BuiltinBackend::from_profiles(
            &cfg,
            vec![prof],
            None,
            0,
            false,
        )
        .unwrap();
        let shared = ToolShared::new(ws.path().to_path_buf(), "HEAD", 5);
        let run = backend
            .review(ReviewRequest {
                system_prompt: "sys".into(),
                user_prompt: "read lib.rs".into(),
                tools: ToolRegistry {
                    shared: Some(shared),
                    ..Default::default()
                },
                budget: Budget {
                    max_tool_calls: 5,
                    timeout: Duration::from_secs(10),
                },
                model: "m-chat".into(),
                task_kind: TaskKind::Review,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(run.raw_output, "answer is 42");
        assert_eq!(run.tool_trace.len(), 1);
        assert_eq!(run.usage.input_tokens, 220);
        assert_eq!(run.usage.output_tokens, 35);
        assert_eq!(run.usage.cached_input_tokens, 120);
        assert_eq!(m_tool.calls(), 1);
        assert_eq!(m_final.calls(), 1);
        unsafe { std::env::remove_var("TEST_A03_CHAT_KEY") };
    }

    // 2. OpenAI Responses (SSE or JSON + function_call + cached tokens)
    {
        let server = MockServer::start();
        unsafe { std::env::set_var("TEST_A03_RESP_KEY", "k-resp") };
        let cfg = minimal_cfg(ws.path(), "TEST_A03_RESP_KEY");
        let prof = make_profile(
            "p-resp",
            ProtocolKind::OpenaiResponses,
            server.base_url(),
            "TEST_A03_RESP_KEY",
            "m-resp",
        );

        let m1 = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/responses")
                .header("authorization", "Bearer k-resp")
                .body_excludes("function_call_output");
            then.status(200).json_body(json!({
                "id": "r1",
                "status": "completed",
                "output": [{
                    "type": "function_call",
                    "call_id": "fc_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"lib.rs\"}"
                }],
                "usage": {
                    "input_tokens": 50,
                    "output_tokens": 10,
                    "input_tokens_details": { "cached_tokens": 25 }
                }
            }));
        });
        let m2 = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/responses")
                .body_includes("function_call_output");
            then.status(200).json_body(json!({
                "id": "r2",
                "status": "completed",
                "output": [{
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "responses ok" }]
                }],
                "usage": { "input_tokens": 60, "output_tokens": 12 }
            }));
        });

        let backend = hoverstare::agent::native_client::BuiltinBackend::from_profiles(
            &cfg,
            vec![prof],
            None,
            0,
            false,
        )
        .unwrap();
        let shared = ToolShared::new(ws.path().to_path_buf(), "HEAD", 5);
        let run = backend
            .review(ReviewRequest {
                system_prompt: "sys".into(),
                user_prompt: "inspect".into(),
                tools: ToolRegistry {
                    shared: Some(shared),
                    ..Default::default()
                },
                budget: Budget {
                    max_tool_calls: 5,
                    timeout: Duration::from_secs(10),
                },
                model: "m-resp".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(run.raw_output, "responses ok");
        assert_eq!(run.usage.input_tokens, 110);
        assert_eq!(run.usage.cached_input_tokens, 25);
        assert_eq!(m1.calls(), 1);
        assert_eq!(m2.calls(), 1);
        unsafe { std::env::remove_var("TEST_A03_RESP_KEY") };
    }

    // 3. Anthropic Messages (tool_use + cache_read_input_tokens)
    {
        let server = MockServer::start();
        unsafe { std::env::set_var("TEST_A03_ANT_KEY", "k-ant") };
        let cfg = minimal_cfg(ws.path(), "TEST_A03_ANT_KEY");
        let prof = make_profile(
            "p-ant",
            ProtocolKind::Anthropic,
            server.base_url(),
            "TEST_A03_ANT_KEY",
            "claude-test",
        );

        let m1 = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/messages")
                .header("x-api-key", "k-ant")
                .header("anthropic-version", "2023-06-01")
                .body_excludes("tool_result");
            then.status(200).json_body(json!({
                "id": "msg_1",
                "type": "message",
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "read_file",
                    "input": { "path": "lib.rs" }
                }],
                "stop_reason": "tool_use",
                "usage": { "input_tokens": 70, "output_tokens": 20, "cache_read_input_tokens": 30 }
            }));
        });
        let m2 = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/messages")
                .body_includes("tool_result");
            then.status(200).json_body(json!({
                "id": "msg_2",
                "type": "message",
                "content": [{ "type": "text", "text": "anthropic ok" }],
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 90, "output_tokens": 10 }
            }));
        });

        let backend = hoverstare::agent::native_client::BuiltinBackend::from_profiles(
            &cfg,
            vec![prof],
            None,
            0,
            false,
        )
        .unwrap();
        let shared = ToolShared::new(ws.path().to_path_buf(), "HEAD", 5);
        let run = backend
            .review(ReviewRequest {
                system_prompt: "sys".into(),
                user_prompt: "inspect".into(),
                tools: ToolRegistry {
                    shared: Some(shared),
                    ..Default::default()
                },
                budget: Budget {
                    max_tool_calls: 5,
                    timeout: Duration::from_secs(10),
                },
                model: "claude-test".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(run.raw_output, "anthropic ok");
        assert_eq!(run.usage.input_tokens, 160);
        assert_eq!(run.usage.cached_input_tokens, 30);
        assert_eq!(m1.calls(), 1);
        assert_eq!(m2.calls(), 1);
        unsafe { std::env::remove_var("TEST_A03_ANT_KEY") };
    }

    // 4. Gemini (functionCall/functionResponse + cachedContentTokenCount)
    {
        let server = MockServer::start();
        unsafe { std::env::set_var("TEST_A03_GEM_KEY", "k-gem") };
        let cfg = minimal_cfg(ws.path(), "TEST_A03_GEM_KEY");
        let prof = make_profile(
            "p-gem",
            ProtocolKind::Gemini,
            server.base_url(),
            "TEST_A03_GEM_KEY",
            "gemini-2.5-pro",
        );

        let m1 = server.mock(|when, then| {
            when.method(POST)
                .path("/v1beta/models/gemini-2.5-pro:generateContent")
                .header("x-goog-api-key", "k-gem")
                .body_excludes("functionResponse");
            then.status(200).json_body(json!({
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [{
                            "functionCall": { "name": "read_file", "args": { "path": "lib.rs" } }
                        }]
                    },
                    "finishReason": "STOP"
                }],
                "usageMetadata": {
                    "promptTokenCount": 40,
                    "candidatesTokenCount": 8,
                    "cachedContentTokenCount": 12
                }
            }));
        });
        let m2 = server.mock(|when, then| {
            when.method(POST)
                .path("/v1beta/models/gemini-2.5-pro:generateContent")
                .body_includes("functionResponse");
            then.status(200).json_body(json!({
                "candidates": [{
                    "content": { "role": "model", "parts": [{ "text": "gemini ok" }] },
                    "finishReason": "STOP"
                }],
                "usageMetadata": { "promptTokenCount": 55, "candidatesTokenCount": 9 }
            }));
        });

        let backend = hoverstare::agent::native_client::BuiltinBackend::from_profiles(
            &cfg,
            vec![prof],
            None,
            0,
            false,
        )
        .unwrap();
        let shared = ToolShared::new(ws.path().to_path_buf(), "HEAD", 5);
        let run = backend
            .review(ReviewRequest {
                system_prompt: "sys".into(),
                user_prompt: "inspect".into(),
                tools: ToolRegistry {
                    shared: Some(shared),
                    ..Default::default()
                },
                budget: Budget {
                    max_tool_calls: 5,
                    timeout: Duration::from_secs(10),
                },
                model: "gemini-2.5-pro".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(run.raw_output, "gemini ok");
        assert_eq!(run.usage.input_tokens, 95);
        assert_eq!(run.usage.cached_input_tokens, 12);
        assert_eq!(m1.calls(), 1);
        assert_eq!(m2.calls(), 1);
        unsafe { std::env::remove_var("TEST_A03_GEM_KEY") };
    }
}

#[tokio::test]
async fn client_streaming_all_four_protocols_and_context_overflow() {
    use hoverstare::agent::AgentError;
    use hoverstare::protocol::{CanonicalMessage, CanonicalPart, CanonicalRequest, ProtocolClient};

    let server = MockServer::start();
    unsafe { std::env::set_var("TEST_STREAM_CLIENT_KEY", "sk-stream-test-secret-key") };

    server.mock(|when, then| {
        when.method(POST).path("/chat/v1/chat/completions");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body("data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"chat stream ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3}}\n\ndata: [DONE]\n\n");
    });
    server.mock(|when, then| {
        when.method(POST).path("/resp/v1/responses");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body("event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"resp stream ok\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":8,\"output_tokens\":4}}}\n\n");
    });
    server.mock(|when, then| {
        when.method(POST)
            .path("/gem/v1beta/models/g1:streamGenerateContent");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body("data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"gem stream ok\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":7,\"candidatesTokenCount\":2}}\n\n");
    });
    server.mock(|when, then| {
        when.method(POST).path("/ovf/v1/chat/completions");
        then.status(400).body(
            "{\"error\":{\"message\":\"This model's maximum context length is 8192 tokens\"}}",
        );
    });
    server.mock(|when, then| {
        when.method(POST).path("/badjson/v1/chat/completions");
        then.status(200)
            .header("content-type", "application/json")
            .body("not json at all");
    });

    for (prefix, proto, expected) in [
        ("/chat", ProtocolKind::OpenaiChat, "chat stream ok"),
        ("/resp", ProtocolKind::OpenaiResponses, "resp stream ok"),
        ("/gem", ProtocolKind::Gemini, "gem stream ok"),
    ] {
        let client = ProtocolClient::new(
            vec![make_profile(
                "s",
                proto,
                format!("{}{prefix}", server.base_url()),
                "TEST_STREAM_CLIENT_KEY",
                "g1",
            )],
            Duration::from_secs(5),
        )
        .unwrap();
        let resp = client
            .complete(
                &CanonicalRequest {
                    model: "g1".into(),
                    messages: vec![CanonicalMessage::User(vec![CanonicalPart::Text(
                        "hi".into(),
                    )])],
                    stream: true,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(resp.reply.text, expected);
    }

    let ovf = ProtocolClient::new(
        vec![make_profile(
            "ovf",
            ProtocolKind::OpenaiChat,
            format!("{}/ovf", server.base_url()),
            "TEST_STREAM_CLIENT_KEY",
            "m",
        )],
        Duration::from_secs(5),
    )
    .unwrap();
    let err_ovf = ovf
        .complete(&CanonicalRequest::default(), false)
        .await
        .unwrap_err();
    assert!(
        matches!(err_ovf, AgentError::ContextOverflow(_)),
        "{err_ovf:?}"
    );

    let badjson = ProtocolClient::new(
        vec![make_profile(
            "bj",
            ProtocolKind::OpenaiChat,
            format!("{}/badjson", server.base_url()),
            "TEST_STREAM_CLIENT_KEY",
            "m",
        )],
        Duration::from_secs(5),
    )
    .unwrap();
    let err_bj = badjson
        .complete(&CanonicalRequest::default(), false)
        .await
        .unwrap_err();
    assert!(matches!(err_bj, AgentError::Backend(_)), "{err_bj:?}");

    unsafe { std::env::remove_var("TEST_STREAM_CLIENT_KEY") };
}
