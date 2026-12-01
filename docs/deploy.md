# 自部署 HoverStare serve（零配置 hoverstare[bot]）

> spec 10 / spec 20–23：安装 GitHub App 后，无需在业务仓库编写 workflow 或重复分发 LLM secrets，即可通过统一的 `hoverstare serve` Webhook 服务获得品牌 Bot 审查、多 Provider 路由、跨引擎持久化会话与 `@hoverstare` 开发协作能力。更多用法详见 [HoverStare 完全使用指南](guide/README.md)。

## 工作原理

```
GitHub App webhook → hoverstare serve（本服务）
  → HMAC 验签 → 事件路由（PR / @hoverstare 评论）
  → 取安装令牌 → 临时工作区 git clone → 复用审查/开发编排
  → 读写持久化 --session-dir/<scope>/ → 以 App[bot] 发布结果
```

## 准备：注册你自己的 GitHub App（一次性）

> 用自己的 App 部署时，身份就是“你的 App 名[bot]”。

1. 打开 *Settings → Developer settings → GitHub Apps → New GitHub App*
2. 授权权限：Contents **Read & write**（仅审查可 Read，开发/合并需 Read & write）、Pull requests **Read & write**、Issues **Read & write**、Commit statuses **Read & write**
3. 开启 **Webhook Active**：URL = `https://<你的域名>/webhook`，填写高强度 Webhook Secret
4. 记录 **App ID**，生成私钥 `.pem` 文件并安装到目标仓库

## 运行

### 裸机（带持久跨引擎会话目录）

```bash
export HOVERSTARE_APP_ID=... \
       HOVERSTARE_APP_PRIVATE_KEY_PATH=/path/to/app.pem \
       HOVERSTARE_WEBHOOK_SECRET=... \
       HOVERSTARE_COMMANDCODE_API_KEY=... \
       HOVERSTARE_OPENCODE_GO_API_KEY=...
hoverstare serve --port 8080 --session-dir /var/lib/hoverstare/sessions
```

配合仓库内 `.github/hoverstare.toml` 的 `[providers.*]` 与 `[routing]`，或者通过环境变量 `HOVERSTARE_ROUTE` / `HOVERSTARE_AGENT` / `HOVERSTARE_PROVIDER`，服务端即可按仓库动态选择 `builtin` 或外部 CLI 引擎。若需要将单仓库会话迁移回本地，可直接使用 `hoverstare session export --scope pr-31 --out bundle.json --session-dir /var/lib/hoverstare/sessions`（详见 [第 2 章](guide/02-common-commands.md)）。

### Docker（推荐）

```bash
docker build -t hoverstare .
docker run -d --name hoverstare \
  -p 8080:8080 \
  -e HOVERSTARE_APP_ID=4331106 \
  -e HOVERSTARE_APP_PRIVATE_KEY_PATH=/run/secrets/app.pem \
  -e HOVERSTARE_WEBHOOK_SECRET=<webhook secret> \
  -e OPENAI_API_KEY=<LLM key> \
  -e OPENAI_BASE_URL=https://api.kimi.com/coding/v1 \
  -e HOVERSTARE_MODEL=kimi-for-coding \
  -e HOVERSTARE_SESSION_DIR=/var/lib/hoverstare/sessions \
  -v $(pwd)/app.pem:/run/secrets/app.pem:ro \
  -v hoverstare-sessions:/var/lib/hoverstare/sessions \
  hoverstare
```

### fly.io 示例

```toml
# fly.toml
app = "hoverstare-serve"
[build]
  dockerfile = "Dockerfile"
[http_service]
  internal_port = 8080
  force_https = true
[[vm]]
  size = "shared-cpu-1x"
  memory = "512mb"
```

```bash
fly secrets set HOVERSTARE_APP_ID=... HOVERSTARE_APP_PRIVATE_KEY_PATH=/run/secrets/app.pem \
  HOVERSTARE_WEBHOOK_SECRET=... OPENAI_API_KEY=... OPENAI_BASE_URL=... HOVERSTARE_MODEL=...
fly deploy
```

然后将 GitHub App 的 Webhook URL 指向 `https://<app>.fly.dev/webhook`。

## 开发模式的提交身份与签名（serve 模式）

`HOVERSTARE_COMMIT_IDENTITY` / `HOVERSTARE_COMMIT_AUTHOR` 与参考手册总表一致，用于决定提交作者署名（默认 `coauthor`：人类触发者 + `Co-authored-by: hoverstare[bot]` 尾注）。

**签名不在环境变量里**：serve 模式下签名由运行容器内的 Git 全局配置决定。需要绿标 `Verified` 提交时，将签名私钥挂载入容器并匹配 `commit_author`（详见 [Web IDE 提交与签名](web-ide.md#commits-identity-and-signing)）：

```sh
git config --global user.signingkey <KEY_ID>
git config --global commit.gpgsign true
```

## 服务专用与常用环境变量

| env | 必填 | 说明 |
|---|---|---|
| `HOVERSTARE_APP_ID` | ✅ | GitHub App ID |
| `HOVERSTARE_APP_PRIVATE_KEY_PATH` | ✅ | App private key（`.pem`）文件路径 |
| `HOVERSTARE_WEBHOOK_SECRET` | ✅ | Webhook HMAC-SHA256 验签密钥 |
| `PORT` | | 监听端口（也可传 `--port`，默认 `8080`） |
| `HOVERSTARE_SERVE_MAX_JOBS` | | 并发 Webhook 作业数上限（默认 `4`） |
| `HOVERSTARE_SESSION_DIR` | | 会话目录根路径（也可传 `--session-dir`） |
| `HOVERSTARE_ROUTE` / `HOVERSTARE_AGENT` / `HOVERSTARE_PROVIDER` | | 环境变量层路由默认覆盖 |
| `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` / `GEMINI_API_KEY` 或 `[providers.*].api_key_env` | ✅ | 模型凭据环境变量 |

> 完整 TOML 与全部环境变量定义请参阅 [第 3 章 · 完整命令与配置参考手册](guide/03-command-and-config-reference.md)。

## 端点

- `POST /webhook` — GitHub 事件入口（HMAC 验签后异步调度作业队列）
- `GET /healthz` — 返回 `ok`（健康探活）

## 注意

- 目标仓库根目录若带有 `.github/hoverstare.toml`，服务会自动叠加仓库级审查策略与 `[providers.*]` 定义；
- `serve` 服务本身尽量保持核心审查无状态，持久会话与失败补丁严格隔离写入 `--session-dir/<scope>/` 且经 `redact_secrets` 脱敏；
- 日志统一输出 `stderr` 且绝不泄露任何 Token、私钥或 Webhook Secret。
