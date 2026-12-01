# 21 — 原生四协议客户端与进程内 Loopback 协议中转

## 目标

1. 移除外部 agent 框架封装，以统一的四协议原生 HTTP 客户端（`src/protocol/`）直接承载自建 agent 与外部中转上游调用；
2. 内建进程内 Loopback 协议中转层（`src/relay/`，基于 `axum` 绑定 `127.0.0.1:0`），对外部命令行 agent 提供各自原生协议端点，解决不同供应商协议不兼容问题、隔离真实密钥并统一计量与预算。

## 统一标准内部表示（Canonical IR）

`src/protocol/ir.rs` 定义与外部供应商类型完全隔离的内部表示：

- `CanonicalRequest`：`system_prompt`、`messages`（`User` / `Assistant` / `ToolResult`）、`tools`（`CanonicalToolDef`）、`temperature`、`max_tokens`、`output_schema`、`reasoning`、`stream`；
- `CanonicalMessage` / `CanonicalPart`：`Text(String)` 与 `ToolCall { id, name, arguments }`；
- `CanonicalStreamEvent`：`TextDelta`、`ToolCallStart`、`ToolCallArgsDelta`、`ToolCallEnd`、`Usage`、`Done(StopReason)`。

## 四协议原生编解码（`src/protocol/`）

| 协议 | 上游与中转路径 | 认证头 | 工具与 Schema 语义 | Usage 映射 |
|---|---|---|---|---|
| `openai-chat` | `POST /v1/chat/completions` | `Authorization: Bearer <key>` | `tools[].function`、`tool_calls[]`、`role:"tool"`；`response_format`；支持 `ReasoningOptions::openai_params()` | `prompt_tokens`, `completion_tokens`, `prompt_tokens_details.cached_tokens` |
| `openai-responses` | `POST /v1/responses` | `Authorization: Bearer <key>` | `instructions`、`input[]`、`function_call` / `function_call_output`、`text.format`；SSE `response.*` | `input_tokens`, `output_tokens`, `input_tokens_details.cached_tokens` |
| `anthropic` | `POST /v1/messages` | `x-api-key: <key>` + `anthropic-version: 2023-06-01` | 顶层 `system`、`tools[].input_schema`、`tool_use`/`tool_result`；SSE `message_start`/`content_block_*`/`message_delta` | `input_tokens`, `output_tokens`, `cache_read_input_tokens` |
| `gemini` | `POST /v1beta/models/{m}:generateContent` 与 `:streamGenerateContent` | `x-goog-api-key: <key>` | `systemInstruction`、`tools[].functionDeclarations`、`functionCall`/`functionResponse`（有序 `call_id <-> name` 队列配对）、`responseMimeType` + 剥离 `$schema`/`additionalProperties` 后的 `responseSchema` | `usageMetadata.promptTokenCount`, `candidatesTokenCount`, `cachedContentTokenCount` |

### 显式能力降级边界（不虚假模拟）

- 不跨协议模拟有状态会话指针（如 Responses API 的服务端 `previous_response_id`），统一由无状态全量消息列表驱动；
- 跨协议转译时剥离厂商私有加密推理签名块，只传递可见文本与结构化工具调用；
- 所有上游请求错误均按关键字映射识别 `AgentError::ContextOverflow`，保留 spec 13 的溢出恢复契约。

## 进程内 Loopback 协议中转（`src/relay/`）

- **按需绑定与鉴权**：每次拉起外部 CLI 时绑定 `127.0.0.1:0`，生成 32 字节密码学随机 hex token（`hs-relay-<hex>`）。所有 LLM 路由强制校验该一次性 token（失败返回 `401`）。真实上游 API Key 永远只保存在主进程 `SecretString` 内存中，不进入子进程环境变量。
- **探活与辅助路由**：提供 `HEAD`/`GET /api/hello` -> `200 OK`、`GET /health` -> `200 ok`、`POST /v1/messages/count_tokens` -> `200 {"input_tokens":0}`。
- **同协议快路径（Pass-through）**：当外部 CLI 使用的协议与当前生效 `ProviderProfile.protocol` 一致时，只替换上游 URL、认证头与 `model` 字段并原样流式转发，旁路提取 `usage`，零结构损失。
- **跨协议转译路径（Bridge）**：当协议不一致时（例如 Gemini 协议客户端接入 OpenAI Chat 端点，或 Anthropic 客户端接入 OpenAI Chat 端点），在前端协议与上游协议之间通过 `CanonicalRequest` / `CanonicalStreamEvent` 执行双向流式转译。
- **首字节前故障转移（Pre-first-byte Failover）**：遍历 `[primary, ...fallback]`（跳过缺失 env key 的备用项）；仅在**尚未向本地 CLI 发送任何响应字节前**遇到连接/超时/429/5xx 错误时自动切换下一 profile，并在 `RelayTelemetry` 记录最终命中的 `active_provider` 与 `failover_events`。一旦已开始吐出流式数据，不再中途切换。
- **硬预算闸门**：统计本次运行请求次数与累计 `Usage`，超出中转 API 调用预算上限时直接返回 HTTP `429` JSON 错误引导模型收敛。

## 测试要点

- `NativeChatClient` 对 4 协议的 `httpmock` 合约测试（含思考字段、工具调用与缓存 token 统计）；
- `LoopbackRelay` 401 鉴权拒绝、同协议 pass-through、跨协议双向 SSE + 工具调用转译、首字节前自动 failover 与预算拦截测试。
