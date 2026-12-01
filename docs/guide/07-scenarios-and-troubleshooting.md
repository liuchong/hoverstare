# 第 7 章 · 常见场景配方与排障手册

> **本章目标**：提供五套可直接复制落地的典型团队配置文件，以及一份覆盖接入、路由、签名、外部 CLI 和超时失败的高频故障排障矩阵。

---

## 7.1 五套开箱即用团队配方

### 配方 1 · 个人 / 小型开源仓库极简方案（零配置文件，2 分钟上线）

只需要 `.github/workflows/hoverstare.yml` + 1 个 Secret，不需要建 `.github/hoverstare.toml`：
- 若用 Anthropic：只设 `ANTHROPIC_API_KEY`；
- 若用兼容 OpenAI（DeepSeek/Kimi/OpenRouter）：设 `OPENAI_API_KEY` + `OPENAI_BASE_URL` + `HOVERSTARE_MODEL`。
默认即可享受 3 路投票、独立 Verifier、增量指纹追踪与 `fail_closed = false` 永不阻断 CI。

---

### 配方 2 · 成本分层 + 高可用主备切换方案

主力审查与解释用性价比高、上下文窗口 `1M` 的模型，遇限流自动转移至备援，同时开放 PR 内评论热切换：

```toml
language = "zh-CN"
thinking = "enabled"
reasoning_effort = "medium"
set_temperature = false

[providers.cc-ds]
preset = "commandcode"
api_key_env = "HOVERSTARE_COMMANDCODE_API_KEY"

[providers.opencode-ds]
preset = "opencode-go"
api_key_env = "HOVERSTARE_OPENCODE_GO_API_KEY"

[routing]
default = "builtin@cc-ds"
fallback = ["opencode-ds"]
```

---

### 配方 3 · 多 Fork 开源仓 / 安全加固方案

对外来 PR 较多、目录含大量生成产物或 Lockfile 的仓库，开启严格选区并阻断 Fork 接触任何外部 CLI：

```toml
select_strict = true
group_units = true
severity_threshold = "medium"
ignore = ["*.generated.*", "vendor/**", "**/testdata/fixtures/**"]
max_tool_calls = 16
timeout_secs = 600

[agents]
allow_exec = true
allow_fork_external_review = false

[permissions]
auto_review = ["anyone"]
review = ["collaborator", "member", "owner"]
develop = ["write"]
merge = ["maintain", "admin"]
```

---

### 配方 4 · 全 6 引擎异构陪审团 + Issue-to-PR GPG 签名团队方案

让多个独立编码引擎同台互审，并在同仓 PR 中支持 `@hoverstare go` / `@hoverstare <任务>` 自动开发并签名提交：

```toml
commit_identity = "coauthor"
commit_author = "Team Maintainer <maintainer@example.com>"

[providers.main]
preset = "commandcode"
api_key_env = "HOVERSTARE_COMMANDCODE_API_KEY"

[routing]
default = "builtin@main"
develop = "codex@main"
explain = "builtin@main"
review_passes = ["builtin@main", "claude@main", "codex@main"]

[agents]
allow_exec = true
allow_fork_external_review = false
```

并在 Workflow 中额外配好 `GH_PAT` 与 `HOVERSTARE_GPG_PRIVATE_KEY`。

---

### 配方 5 · 自托管 `hoverstare serve` + 本地 Code Scanning SARIF 流水线

在团队内网服务器上运行多仓零配置 Webhook 服务并持久化跨轮次会话目录：

```bash
export HOVERSTARE_APP_ID=123456
export HOVERSTARE_APP_PRIVATE_KEY_PATH=/run/secrets/app.pem
export HOVERSTARE_WEBHOOK_SECRET=replace-with-strong-secret
export HOVERSTARE_COMMANDCODE_API_KEY=...
hoverstare serve --port 8080 --session-dir /var/lib/hoverstare/sessions
```

在传统 CI 中做定时安全基线扫描并上传 GitHub Security：

```bash
hoverstare review --repo "$GITHUB_REPOSITORY" --pr "$PR_NUM" \
  --format sarif --output out/hoverstare.sarif
```

---

## 7.2 高频故障排障矩阵

| 症状 | 常见根因 | 排查步骤 / 命令 | 修复方案 |
|---|---|---|---|
| 报错 `model not found` 或 `404` | 配了 OpenAI 兼容端点但未指定对应模型名，沿用了默认值 | 运行 `hoverstare providers` 检查各 profile 解析出的 `model` | 设 `HOVERSTARE_MODEL`、TOML `model` 或在 `[providers.<name>]` 中显式设置 `model` |
| 上游返回 `400 invalid temperature` | 某些思考模型/推理端点禁止传入非默认 `temperature` | 查看错误日志中的 HTTP 状态码与接口提示 | 在 TOML 顶层或对应 `[providers.<name>]` 下设 `set_temperature = false` |
| 启动直接 exit `1`：`subscription` | 在一期配置了 `[providers.*].auth = "subscription"` | 检查 `.github/hoverstare.toml` 中是否有 `auth = "subscription"` | 一期仅支持 `auth = "api_key"`，改为 `api_key` 与 `api_key_env` |
| `@hoverstare --with claude@... review` 提示外部执行被拒 | 未显式允许外部引擎，或缺失二进制 | 运行 `hoverstare providers` 及检查 `[agents].allow_exec` | 配置 `[agents] allow_exec = true` 并确认 CI/本机已安装对应 CLI |
| Fork PR 明明带 `--with codex` 却走成了 `builtin` | 安全守卫生效：`allow_fork_external_review = false` | 查看日志 `fork PR blocked external CLI engine ... falling back to read-only builtin` | 预期安全行为；仅对完全信任环境才显式开启该开关 |
| 行内已修复问题只回 `✅ confirmed fixed` 而未自动折叠线程 | 使用的是默认 `GITHUB_TOKEN`，无 `resolveReviewThread` 权限 | 检查 Workflow 是否传了 `gh_pat` 或具备权限的 App Token | 传入具备写权限的 `GH_PAT` 或使用已授权 GitHub App |
| PR 上的提交显示 `Unverified` | 未配私钥、未将公钥加入 Committer 账号，或 Committer 为 App 机器人 | 运行 `gh api repos/<o>/<r>/commits/<sha> --jq '.commit.verification'` | 配置 `HOVERSTARE_GPG_PRIVATE_KEY` 并将 `commit_author` 设成公钥所属个人账号 |
| 出现黄色 `1 workflow awaiting approval` 横幅 | Actions 内推送提交的 Triggering Actor 被记为 `github-actions[bot]` | 检查 run 的 `conclusion == "action_required"` | 人工点 Approve，或配置协作者 PAT 作 `gh_pat`（勿使用 `pull_request_target`） |
| Develop 让 AI “自己看红了的 CI 日志”结果一直超时 | Agent 仅拥有仓库文件读写工具，无读取 GitHub Actions 日志权限 | 打开失败的 Actions Job 页面 | 复制失败的编译/格式化 diff，粘贴在 `@hoverstare ...` 评论里让 AI 修 |
| 评论 `--with` 或 `@hoverstare use ...` 没生效 | 旗标写在了子命令后面（如 `review --with ...`），或写在了代码块内 | 检查评论原文语法位置 | 将 `--with/--agent/--provider` 移到 `@hoverstare` 紧后方且勿放入代码块 |
| 本机多款引擎想先看选用情况不消耗额度 | 尚未调用只读检查与预览命令 | 依次执行 `hoverstare providers` 与 `hoverstare review ... --preview --format json` | 以上两命令均无需真 API Key 即可完整核验规则、选区与预算 |
| 任务中途 CI 超时断掉想继续 | 达到软/硬超时预算保护 | 检查评论区自动留下的失败说明与 `session/artifacts/wip-round-N.patch` | 缩小当轮提示范围（可选加 `--with` 切换更合适引擎）后重新发评论接续 |
| `--format json` 管道下游 `jq` 报错 | 把调试日志误当成 stdout 内容或旧脚本混用了流 | 运行 `hoverstare review ... --format json 2>/dev/null \| jq .` | HoverStare 强制日志走 `stderr`、结构化结果独占 `stdout`，分离重定向即可 |
| 对照文档或工作流修改在 PR 没立即反映 | `issue_comment` 事件始终运行默认分支上的 workflow 与 dogfood 行为 | 检查 `HOVERSTARE_BUILT_FROM` 日志字段 | 若为 dogfood 仓测试，临时用 `hoverstare-pin: master` 或待合并默认分支生效 |
