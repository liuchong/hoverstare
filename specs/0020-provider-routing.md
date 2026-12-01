# 20 — 多 Provider 预配置、Preset 与三层路由

## 目标

让 HoverStare 支持在仓库配置中预声明多个命名 Provider Profile，实现"切换一个名称即自动适配协议、端点、密钥引用、模型与窗口参数"，并在默认配置、PR/Issue 级持久切换与单次指令覆写三层之间精确路由，同时内置故障转移（`fallback`）链。

## 配置模型（`.github/hoverstare.toml`）

所有新字段均可选；未声明 `[providers.*]` 时沿用单环境变量自动合成为默认 `default` Profile，保持零配置兼容性。

```toml
[routing]
# 目标格式："<profile>" 或 "<engine>@<profile>"（省略 engine 默认为 "builtin"）
default = "builtin@primary"
# 当主 profile 在首字节前返回 429/5xx/超时时按序故障转移
fallback = ["backup-a", "backup-b"]
# 可选：按任务阶段独立指定路由（任意自由混用）
review = "builtin@primary"
develop = "claude@primary"
explain = "builtin@primary"
reformat = "builtin@primary"
# 可选：多 pass 异构审查投票（长度 1..=3）
# review_passes = ["builtin@primary", "claude@primary", "codex@backup-a"]

[providers.primary]
preset = "openai-chat"                   # 可选 preset；显式字段覆盖 preset 默认值
protocol = "openai-chat"                 # openai-chat | openai-responses | anthropic | gemini
base_url = "https://api.example.com/v1"
api_key_env = "PRIMARY_LLM_API_KEY"      # 只写环境变量名，绝不写密钥原文
auth = "api_key"                         # 一期仅支持 api_key；subscription 留待二期
auth_header = "bearer"                   # bearer | x-api-key | x-goog-api-key
model = "model-id-a"
reformat_model = "model-id-fast"         # 可选：缺省沿用全局 reformat_model 或 model
context_tokens = 1000000
set_temperature = false
thinking = "enabled"
reasoning_effort = "medium"
```

### 一期与二期鉴权边界

- 一期仅实现 `auth = "api_key"`。
- 若配置显式声明 `auth = "subscription"`，必须在 `Config::load` 阶段立即 fail-fast 报错（退出码 1），明确提示当前版本仅支持 `api_key`，官方订阅渠道将在后续阶段提供，严禁静默降级或半成品运行。

## 内置 Preset 与自描述能力

| `preset` | `protocol` | 默认 `base_url` | 默认 `auth_header` | 默认 `api_key_env` | 默认 `model` | 默认 `set_temperature` | 默认 `context_tokens` |
|---|---|---|---|---|---|---|---|
| `openai` | `openai-responses` | `https://api.openai.com/v1` | `bearer` | `OPENAI_API_KEY` | `gpt-5` | `true` | `200000` |
| `openai-chat` | `openai-chat` | `https://api.openai.com/v1` | `bearer` | `OPENAI_API_KEY` | `gpt-4.1` | `true` | `128000` |
| `anthropic` | `anthropic` | `https://api.anthropic.com` | `x-api-key` | `ANTHROPIC_API_KEY` | `claude-sonnet-4-6` | `true` | `200000` |
| `gemini` | `gemini` | `https://generativelanguage.googleapis.com` | `x-goog-api-key` | `GEMINI_API_KEY` | `gemini-2.5-pro` | `true` | `1000000` |
| `deepseek` | `openai-chat` | `https://api.deepseek.com` | `bearer` | `DEEPSEEK_API_KEY` | `deepseek-flash` | `true` | `1000000` |
| `kimi` | `openai-chat` | `https://api.kimi.com/coding/v1` | `bearer` | `KIMI_API_KEY` | `kimi-for-coding` | `false` | `256000` |
| `openrouter` | `openai-chat` | `https://openrouter.ai/api/v1` | `bearer` | `OPENROUTER_API_KEY` | —（必配） | `true` | `200000` |
| `commandcode` | `openai-chat` | `https://api.commandcode.ai/provider/v1` | `bearer` | `HOVERSTARE_COMMANDCODE_API_KEY` | `deepseek/deepseek-v4.1-flash` | `false` | `1000000` |
| `opencode-go` | `openai-chat` | `https://opencode.ai/inference/go/v1` | `bearer` | `HOVERSTARE_OPENCODE_GO_API_KEY` | `deepseek-v4.1-flash` | `false` | `1000000` |

### 切换自动适配

选定某个 `ProviderProfile` 后，系统自动联动以下配置，无需用户手工同步修改多处：

1. 按 `api_key_env` 读取 `SecretString`（主 profile 缺失时 fail-fast 仅报环境变量名；`fallback` 中缺失者记为 `MissingEnv` 并跳过）；
2. 应用该 profile 的 `protocol`、`base_url`、`auth_header`、`model`、`reformat_model`、`set_temperature`、`reasoning` 与 `context_tokens`；
3. 按实际生效 `context_tokens` 重新钳制 `max_diff_kb` 与 `max_output_tokens`；
4. 自动判定目标 `EngineKind` 原生协议与 `profile.protocol` 是否一致，决定本地协议中转走同协议直通或跨协议流式转译。

## 三层动态路由与评论指令

优先级（由高到低）：
`CLI flags (--route / --agent / --provider)` > `评论单次覆写 (--with / --agent / --provider)` > `PR/Issue 最新持久标记` > `环境变量 (HOVERSTARE_ROUTE / HOVERSTARE_AGENT / HOVERSTARE_PROVIDER)` > `.github/hoverstare.toml` 阶段配置与默认。

### 评论与 CLI 指令

| 入口 | 行为与持久化 |
|---|---|
| `@hoverstare providers` / `hoverstare providers` | 只读查询：列出全部已配置 Profile 名称、协议、模型、鉴权模式、环境变量状态（`ready` / `missing:<ENV>`）及当前生效路由；**严禁输出任何密钥文本** |
| `@hoverstare use <target>` | 在当前 PR/Issue 写入持久路由标记 `<!-- hoverstare-route:{"engine":"...","provider":"..."} -->`（`use default` 写入 `{"reset":true}`），后续轮次按最新标记生效 |
| `@hoverstare --with <target> ...` / `--agent <e>` / `--provider <p>` | 单次触发覆写：仅作用于本次指令（在 `devqueue::Item.route` 中持久化直至该条目执行完毕），不改变 PR/Issue 的默认路由 |

目标 `<target>` 只接受预定义枚举与静态 TOML 中已存在的 profile 键；在解析路由前必须先通过对应命令的 `[permissions]` 权限校验，绝不将评论自由文本拼入 shell 或路径。

## 测试要点

- Preset 默认补齐与显式字段覆盖；按新 profile 的 `context_tokens` 重算 `max_diff_kb`；
- 无 `[providers]` 时从单环境变量（含 `GEMINI_API_KEY`）合成 `default`；
- `auth = "subscription"` 立即 fail-fast 报错；
- 三层切换优先级、`devqueue::Item.route` 单次绑定、`@hoverstare providers` 零密钥泄漏。
