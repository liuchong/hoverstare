# 第 1 章 · 认识 HoverStare：会读仓库的 AI 代码审查与对话式开发

> **本章目标**：理解 HoverStare 解决的根本问题、整体架构心智模型、三大运行形态，并在 2 分钟内让你的仓库跑通第一次 AI 代码审查。

---

## 1.1 为什么“只看 Diff 的 AI 审查”总让人想关掉它？

把一段 `git diff` 一次性扔给大模型看似简单，但在真实仓库里几乎必然退化成两类噪声：

1. **上下文截断导致误报（False Positives）**：模型看不到被修改函数在两个文件之外的所有调用方，于是把合理的契约变更猜成“未处理空值”，或者凭空指责一个其实在同目录另一个文件已处理的检查。
2. **缺乏二次核验且跨推送失忆**：同一条过时的评论会在开发者连续推送 `fix` 提交后反复被重新发表，而真正修复的线程却永远无人标记关闭。

HoverStare（取名自周星驰电影典故“凌空瞪”）的设计出发点很朴素：**让 AI 像一位真正的资深工程师一样审查代码，而不是盲人摸象式地评论一段孤立 Diff**。

---

## 1.2 核心心智模型

HoverStare 把每次审查或开发变成一个受控的、可验证的工程闭环：

- **仓库感知（Repo-aware）**：内置 Agent 并非闭眼看文本，而是拥有只读仓库工具集（`read_file`、`grep`、`glob`、`list_dir`、`show_base_file`、`git_log`），可以在下结论前主动去翻调用点与 Base 分支对照。
- **多路并发投票 + 独立 Verifier**：默认并行开启多路不同关注焦点的审查通道（正确性 / 并发与资源 / 安全与边界），先对发现做指纹与标题语义聚类，超过半数直接采信；单票发现必须再经过一道带只读工具的独立 `Verifier` 复核（要求 `verdict == "confirmed"` 且 `confidence >= 0.6`）才允许上浮。
- **精确行号吸附 + 隐藏指纹增量闭环**：每条行内评论发出前都会校验并吸附到真实 Diff 锚点，并附带隐藏哈希指纹（`path + code line + title`）。后续新提交到来时，HoverStare 只审增量变更并核对旧问题是否已被修复，自动关闭（或回复确认修复）已解决线程。
- **Fail-open 默认契约**：网络波动、上游模型限流或输出异常属于分析失败，审查命令默认退出码 `0` 而不阻塞团队 CI；真正需要人为立刻修的配置/凭据错误则显式快速失败（退出码 `1`）。
- **不止于审查——Issue 到 PR 的对话式开发（Develop Mode）**：在 Issue 中 `@hoverstare` 调研并打磨方案，一句话 `@hoverstare go` 自动建分支开 PR；在 PR 评论区直接用 `@hoverstare <任务>` 分步写代码、排队执行、保留署名甚至按你或维护者的 GPG 私钥签名推送，直到 `@hoverstare merge` 收口。
- **多 Provider 与 6 引擎自由混用**：内建 `NativeChatClient`（原生兼容 `openai-chat`、`openai-responses`、`anthropic`、`gemini` 四协议），并通过进程内回环中转服务（Loopback Protocol Relay）安全纳管 `builtin`、`claude`、`codex`、`agy`、`opencode`、`pi` 六大引擎与任意多个 `[providers.*]` 配置，支持按阶段混用、评论内热切换与首字节前故障转移。

---

## 1.3 全景架构图

```mermaid
flowchart LR
    T["触发入口<br/>GitHub Action / Webhook serve / 本地 CLI"] --> C["Config + 三层动态路由<br/>CLI / --with / 标记 / ENV / TOML"]
    C -->|"内置 builtin"| N["NativeChatClient<br/>openai-chat · responses · anthropic · gemini"]
    C -->|"外部 claude/codex/agy/opencode/pi"| R["Loopback Protocol Relay (127.0.0.1:0)<br/>一次性 Bearer Token + Canonical Stream IR 互转 + Failover"]
    R --> E["CliBackend (env_clear + 隔离 Home + killpg 两段超时)"]
    N --> S["SessionHub 跨引擎统一上下文<br/>7字段 Identity · notebook.jsonl · handoff.json · wip-round-N.patch"]
    E --> S
    S --> O["GitHub 评论/行内审查/提交 或 json / sarif 输出"]
```

---

## 1.4 三种运行形态怎么选？

| 运行形态 | 典型场景 | 身份与权限特征 | 详细参考 |
|---|---|---|---|
| **GitHub Actions 模式（推荐）** | 绝大多数开源与团队仓库零运维接入 | 使用 `GITHUB_TOKEN`（默认 `github-actions[bot]`）或传入 `app_id`/`app_private_key` 呈示 `hoverstare[bot]` 品牌身份 | 本章 §1.5 与 [第 3 章](03-command-and-config-reference.md) |
| **自托管 `hoverstare serve`** | 多仓库免配置 Webhook 统一托管、统一会话持久化与内网模型接入 | GitHub App Webhook 验签后拉取临时工作区并驱动编排，支持 `--session-dir` 持久化 | [自部署文档](../deploy.md) |
| **本地 CLI（`hoverstare review` / `develop`）** | 本地离线排查、PR 预览选区、生成 `json`/`sarif` 接入流水线或直接本地领任务写代码 | 复用本机仓库与凭据环境变量；支持 `--preview`（零 LLM 调用）与 `--dry-run`（不回帖/不提交） | [第 2 章](02-common-commands.md) |

---

## 1.5 两分钟跑通第一次审查

只需在目标仓库放入一个 Workflow 文件并添加至少一个模型 API Key：

**第 1 步：创建 `.github/workflows/hoverstare.yml`**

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
  # 不含 @hoverstare 的普通评论给独立组名，避免无意义取消正在运行的审查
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
      - uses: liuchong/hoverstare@v0.1.1
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
          OPENAI_API_KEY: ${{ secrets.HOVERSTARE_LLM_KEY }}
          OPENAI_BASE_URL: ${{ vars.HOVERSTARE_LLM_BASE_URL }}
          HOVERSTARE_MODEL: ${{ vars.HOVERSTARE_MODEL }}
```

**第 2 步：配置凭据（Repository Secrets & Variables）**

- **使用 Anthropic 原生**：仅需 Secret `ANTHROPIC_API_KEY`（内置默认模型 `claude-sonnet-4-6`）。
- **使用 OpenAI 兼容端点（DeepSeek、Kimi、OpenRouter、Command Code、OpenCode Go 等）**：配置 Secret `HOVERSTARE_LLM_KEY`、Variable `HOVERSTARE_LLM_BASE_URL` 与 `HOVERSTARE_MODEL`；若需要多个 Provider 随时切换，直接在 `.github/hoverstare.toml` 中声明 `[providers.<name>]`（见 [第 3 章](03-command-and-config-reference.md)）。

**第 3 步：打开一个测试 PR**

Workflow 跑通后，你将看到：
1. PR 下自动出现按 `severity_threshold` 分级的总览评论与精准锚定在代码行上的审查意见（每条附有覆盖率统计 `units covered`）；
2. 在任一条行内评论下方直接回复“为什么会触发？”，HoverStare 会在同一线程用纯工具核查后的事实作答；
3. 如需全量复审，直接评论 `@hoverstare review`。

> **下一步**：继续阅读 [第 2 章 · 高频常用命令速查](02-common-commands.md)，掌握日常 80% 场景的评论指令与本地命令行用法。
