<p align="center">
  <img src="../../.github/assets/logo.svg" width="128" alt="hoverstare logo" />
  <h1 align="center">HoverStare</h1>
  <p align="center">
    <b>真正会读你整个仓库的 AI 代码审查官，与驻扎在 PR 线程里的对话式开发搭档。</b>
  </p>
  <p align="center">
    <i>名字源自周星驰电影典故“凌空瞪”——一只悬浮半空的眼球，直勾勾盯着你的代码库。</i>
  </p>
  <p align="center">
    <a href="https://liuchong.org/hoverstare/"><img src="https://img.shields.io/badge/docs-GitHub%20Pages-1a7f37" alt="Website & Pages" /></a>
    <a href="../../docs/guide/README.md"><img src="https://img.shields.io/badge/handbook-7--Chapter%20Guide-0f5c28" alt="Handbook" /></a>
    <a href="https://github.com/liuchong/hoverstare/actions/workflows/ci.yml"><img src="https://github.com/liuchong/hoverstare/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/liuchong/hoverstare/releases"><img src="https://img.shields.io/github/v/release/liuchong/hoverstare" alt="release" /></a>
    <a href="https://crates.io/crates/hoverstare"><img src="https://img.shields.io/crates/v/hoverstare" alt="crates.io" /></a>
    <a href="https://license.pub/1pl/"><img src="https://img.shields.io/badge/license-1PL-green" alt="license 1PL" /></a>
  </p>
  <p align="center">
    <a href="../../README.md">English</a> ·
    <b>简体中文</b> ·
    <a href="README.ru.md">Русский</a> ·
    <a href="README.fr.md">Français</a> ·
    <a href="README.de.md">Deutsch</a> ·
    <a href="README.es.md">Español</a>
  </p>
</p>

<br/>

HoverStare 是一个用 Rust 编写、以单一静态二进制交付的仓库感知 AI 代码审查与对话式开发 Agent。它不会只把一段孤立 Diff 一次性丢给模型，而是像资深工程师那样**先翻阅整个仓库**——读上下游调用点、对照 Base 分支、多路并行投票加独立 Verifier 压制误报，并借由隐藏指纹跨提交追踪每条缺陷直到修复。

需要更高灵活性时，你可以通过进程内回环协议中转站（`127.0.0.1:0`）自由混用 **6 大引擎**（`builtin`、`claude`、`codex`、`agy`、`opencode`、`pi`）与多个命名 `[providers.*]` 配置，配合跨引擎统一上下文 `SessionHub` 与 **Issue → PR → Merge 开发模式**实现完整闭环。

---

## 为什么选择 HoverStare？

- 🔍 **仓库感知，不止看 Diff**：只读调查工具集（`read_file`、`grep`、`glob`、`list_dir`、`show_base_file`、`git_log`）能在上报前核实 Diff 之外的调用方与契约约束。
- 🗳️ **多路并发投票 + 独立 Verifier**：正确性、并发与资源、安全与边界三路并行审查并按语义聚类（支持异构 `engine@provider` 混投）；单票发现必须再过独立 Schema 强约束 `Verifier`（`confidence >= 0.6`）。
- 📌 **精确锚定 + 增量闭环**：行号自动吸附真实 Diff 锚点并附隐藏指纹，新提交到来只审增量，自动关闭或确认已修复线程。
- 🔌 **6 引擎与多 Provider 热切换**：内建原生四协议客户端 + `LoopbackRelay`，实现同协议透传、跨协议 Canonical Stream IR 双向流式转译与首字节前自动 Failover。
- 🛠️ **Issue / PR 即工作台**：Issue 中论证方案、`@hoverstare go` 自动开 PR、任务排队序列化执行、支持 GPG 签名与 `@hoverstare merge` 一键合并。
- 🛡️ **Fail-open 默认安全契约**：配置错误秒级 exit `1`，临时网络/上游故障不阻塞 CI（默认 exit `0`）；外部子进程全程 `env_clear()`，Fork PR 自动降级为只读 `builtin`。

---

## 工作原理

```mermaid
flowchart LR
    A[PR 事件 / 评论 / CLI] --> B[三层动态路由与配置]
    B -->|builtin| C[原生四协议客户端]
    B -->|claude / codex / agy / opencode / pi| D["Loopback Relay (127.0.0.1:0)<br/>同协议透传 / Stream IR 转译 + Failover"]
    D --> E["隔离外部 CLI (env_clear + killpg 超时)"]
    C --> F[多路投票 / 复核 / Develop 循环]
    E --> F
    F --> G["SessionHub (notebook.jsonl · wip 补丁)<br/>+ 精确行内评论 / 签名提交"]
```

---

## 快速开始（2 分钟）

**1. 添加 `.github/workflows/hoverstare.yml`**

```yaml
name: HoverStare
on:
  pull_request:
    types: [opened, reopened, synchronize]
  issue_comment:
    types: [created]
  pull_request_review_comment:
    types: [created]

permissions:
  contents: read
  pull-requests: write
  statuses: write

concurrency:
  group: >-
    hoverstare-${{
      (github.event_name == 'issue_comment' || github.event_name == 'pull_request_review_comment')
      && !contains(github.event.comment.body, '@hoverstare')
      && format('noop-{0}', github.event.comment.id)
      || (github.event.pull_request.number || github.event.issue.number)
    }}
  cancel-in-progress: true

jobs:
  hoverstare:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: liuchong/hoverstare@v0.1.2
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
          OPENAI_API_KEY: ${{ secrets.HOVERSTARE_LLM_KEY }}
          OPENAI_BASE_URL: ${{ vars.HOVERSTARE_LLM_BASE_URL }}
          HOVERSTARE_MODEL: ${{ vars.HOVERSTARE_MODEL }}
```

**2. 配置模型凭据**

- **Anthropic**：设置 Secret `ANTHROPIC_API_KEY`（默认模型 `claude-sonnet-4-6`）。
- **OpenAI 兼容（DeepSeek、Kimi、OpenRouter、Command Code、OpenCode Go 等）**：配置 `OPENAI_API_KEY`、`OPENAI_BASE_URL` 与 `HOVERSTARE_MODEL`，或在 `.github/hoverstare.toml` 声明多个 `[providers.*]`。

> ⚠️ 完整 TOML 全字段、9 大内置 Preset 与环境变量总表请查阅 [第 3 章 · 完整命令与配置参考手册](../../docs/guide/03-command-and-config-reference.md)。

---

## 高频常用命令速查

涵盖日常 80% 场景（完整用法见 [第 2 章](../../docs/guide/02-common-commands.md) 与 [第 3 章](../../docs/guide/03-command-and-config-reference.md)）：

| 命令 | 场景 | 作用 |
|---|---|---|
| `@hoverstare review` | PR | 强制执行完整全量重审 |
| `@hoverstare explain` | PR / 发现线程 | 结合只读工具用白话解释问题触发与修法 |
| *直接在发现线程回复* | PR 行内线程 | 原线程继续多轮探讨（无需加 `@hoverstare`） |
| `@hoverstare providers` | PR / Issue | 回复只读脱敏表，列出所有 Provider 就绪状态 |
| `@hoverstare use <target>` / `use default` | PR | 切换并持久化当前 PR 默认路由 / 复位回默认 |
| `@hoverstare --with claude@main review` | PR / Issue | 单次前置覆盖路由（支持 `--with`/`--agent`/`--provider`） |
| `@hoverstare go` | Issue | 依据共识计划新建分支、实现、推送并开启 PR |
| `@hoverstare <开发指令>` | PR | 排队并在 PR 分支完成修改、提交推送 |
| `@hoverstare queue` / `@hoverstare merge` | PR | 查看队列进度 / 检查全绿且队列为空时 Squash 合并 |

常用本地 CLI 命令：

```bash
hoverstare providers                                              # 检查已配置 Provider（不泄漏 Key）
hoverstare rules check src/pipeline.rs                            # 检查文件命中哪些内置语言规则包
hoverstare review --repo owner/repo --pr 123 --preview            # 零 API Key 预览选区与 Diff 预算
hoverstare review --repo owner/repo --pr 123 --dry-run --route agy@main
hoverstare develop --task "修复空切片除零并补单测" --dry-run
hoverstare session export --scope pr-31 --out pr31-bundle.json
```

---

## 可拔插引擎、多 Provider 路由与跨引擎会话连续性

### 命名 Provider 与三层动态路由

可在 `.github/hoverstare.toml` 使用 9 大预设（`openai`、`openai-chat`、`anthropic`、`gemini`、`deepseek`、`kimi`、`openrouter`、`commandcode`、`opencode-go`）预配置多个模型源——配置中只写 `api_key_env` 变量名（一期强制 `auth = "api_key"`）：

```toml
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

解析优先级由高到低：**CLI 参数**（`--route`/`--agent`/`--provider`）→ **单次评论前置旗标**（`--with`/`--agent`/`--provider`）→ **PR 线程粘性标记**（`@hoverstare use`）→ **环境变量**（`HOVERSTARE_ROUTE`/`AGENT`/`PROVIDER`）→ **TOML 配置文件**。

### 可拔插外部 CLI 与进程内 Loopback 中转站

配置 `[agents] allow_exec = true` 后，即可按阶段或三路投票（`routing.review_passes`）自由组合 `builtin`、`claude`、`codex`、`agy`、`opencode`、`pi`。所有外部引擎全部以 `env_clear()`、隔离 Home、禁用 PR 侧 Hook、Fork PR 回退只读 `builtin`、禁用 Codex Fast mode 及两段 `killpg` 超时启动，仅连接进程内回环中转（`127.0.0.1:0`），享受一次性 Token 隔离、Canonical Stream IR 双向流式转译与首字节前自动 Failover。

### 跨引擎会话 `SessionHub` 与断点续接

`SessionHub` 在 `<session_dir>/<scope>/` 持久维护 `notebook.jsonl`、`handoff.json`、`context-packet.md`、只读隔离 `vendors/<tool>/` 与 `artifacts/wip-round-N.patch`，每轮携带七字段 `WorkerIdentity`。一旦发生 CI 超时或运行中断，系统自动留存 WIP 补丁并回帖汇报；人类切换引擎或重新触发重启时，会自动注入 `[PREVIOUS RUN STATE & LESSONS LEARNED]` 吸取上轮教训继续推进，并支持 `hoverstare session export|import` 跨机迁移。

---

## Develop 模式：把 Issue 与 PR 当成你的 AI IDE

### 功能推进流

1. **Issue 主线**：提及 `@hoverstare` 调研并打磨方案，确认后 `@hoverstare go` 自动开分支并建立链接该 Issue 的 PR。
2. **PR 主线**：通过 `@hoverstare <任务>` 排队执行多轮修改（支持预算耗尽自继续，上限 `10` 轮）；下一轮开始前始终先同步远程 `HEAD`，永不覆盖人类新推提交。
3. **交付收口**：队列清零且 CI 绿灯后 `@hoverstare merge`（或 `merge force` 放弃余下队列）完成 Squash 合并并删除分支。

### 工作流配置与品牌身份

工作流开启 `contents: write` 与 `issues: write`（详见 `.github/workflows/hoverstare.yml`）。传入 GitHub App（`app_id` / `app_private_key`）呈现 `hoverstare[bot]` 身份并解锁自动折叠已修复线程；搭配协作者 `GH_PAT` 让 Bot 推送能够正常触发下游 `pull_request` 检查。参考 [docs/web-ide.md](../../docs/web-ide.md) 与 [docs/deploy.md](../../docs/deploy.md)。

### 权限边界与 GPG 签名

仅仓库协作者可使用指令，Fork PR 不可写入。支持通过 `commit_identity`（默认 `coauthor`）、`commit_author` 与 `HOVERSTARE_GPG_PRIVATE_KEY` 实现 GitHub `Verified` 绿标签名验证，详见 [`docs/web-ide.md#commits-identity-and-signing`](../../docs/web-ide.md#commits-identity-and-signing)。

---

## HoverStare in Action

完整端到端演练剧本请阅读 [第 5 章 · HoverStare in Action](../../docs/guide/05-in-action.md)：

1. **零配置 PR 自动审查 → 行内追问 → 增量消解闭环**
2. **多 Provider 预配置（`cc-ds` / `opencode-ds`）、热切换与自动容灾**
3. **三路异构陪审团（`builtin` + `claude` + `codex`）与 6 引擎点名实测**
4. **纯浏览器 Issue → `go` → 队列开发 → 签名 `merge` 全程**
5. **CI 超时现场保全、跨引擎重启接力与 `session export/import`**

配合 6 个真实踩坑与机制拆解案例，见 [第 6 章 · 经典技术案例剖析](../../docs/guide/06-case-studies.md)。

---

## 仓库级指令

HoverStare 严格**仅从 Base 分支读取**仓内规则文件（优先级：`hoverstare.md` / `.hoverstare.md` / `.hoverstare/*.md` / `.github/hoverstare.md` → `AGENTS.md` → `.github/copilot-instructions.md` / `CLAUDE.md` / `.cursorrules`），杜绝 PR 分支自带规则反向注入。

---

## 完整手册书目

像技术书一样逐章精读（[在线交互版指南](https://liuchong.org/hoverstare/pages/guide.html) · [全书总目录](../../docs/guide/README.md)）：

| 阅读阶梯 | 对应章节 | 关联技术专题 |
|---|---|---|
| 认识与 2 分钟快启 | [第 1 章 · 认识 HoverStare](../../docs/guide/01-introduction.md) | [架构设计](../../docs/DESIGN.md) |
| 高频 80% 速查 | [第 2 章 · 高频常用命令速查](../../docs/guide/02-common-commands.md) | — |
| 零遗漏全量字典 | [第 3 章 · 完整命令与配置参考手册](../../docs/guide/03-command-and-config-reference.md) | [规格索引](../../specs/0018-index.md) |
| 核心子系统机制 | [第 4 章 · 核心功能逐项深解](../../docs/guide/04-features-deep-dive.md) | [审查流水线](../../docs/pipeline.md) · [威胁模型](../../docs/threat-model.md) |
| 实战工作流演练 | [第 5 章 · HoverStare in Action](../../docs/guide/05-in-action.md) | [Web IDE 笔记](../../docs/web-ide.md) |
| 真实踩坑与权衡 | [第 6 章 · 经典技术案例剖析](../../docs/guide/06-case-studies.md) | — |
| 团队配方与排障 | [第 7 章 · 常见场景配方与排障手册](../../docs/guide/07-scenarios-and-troubleshooting.md) | [自部署 `serve`](../../docs/deploy.md) |

---

## 常见问题

- **提示 `model not found`？** OpenAI 兼容端点必须显式指定模型名，详见 [第 3 章 §3.4](../../docs/guide/03-command-and-config-reference.md)。
- **报错 `400 invalid temperature`？** 部分思考端点不接收自定义温度，配置 `set_temperature = false`。
- **继续轮推提交后出现黄色 `1 workflow awaiting approval`？** Actions 推送记账为 `github-actions[bot]`，传入协作者 PAT 作为 `gh_pat` 即可，原理详见 [案例 6](../../docs/guide/06-case-studies.md)。
- **更多疑难排查？** 参见 [第 7 章 §7.2 排障矩阵](../../docs/guide/07-scenarios-and-troubleshooting.md)。

---

## 本地开发与验证

```bash
cargo run -- review --repo owner/repo --pr 123 --preview --format json
cargo run -- review --repo owner/repo --pr 123 --dry-run
cargo test
cargo clippy --workspace --all-targets -- -D warnings
./scripts/verify-all.sh --strict
```

---

## 参与贡献

质量门禁、提交规范与 Spec-First 流程请查阅 [`CONTRIBUTING.md`](../../CONTRIBUTING.md)。

---

## Star 历史与贡献者

由 [RepoScope](https://github.com/liuchong/reposcope) 每日自动更新到独立孤立分支 `reposcope`。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history-dark.svg">
  <img alt="Star History" src="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history.svg">
</picture>

![Contributors](https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/contributors.svg)

---

## 许可证

[1PL — One Public License](https://license.pub/1pl/)
