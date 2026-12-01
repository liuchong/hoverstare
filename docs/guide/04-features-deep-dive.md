# 第 4 章 · 核心功能逐项深解

> **本章目标**：理解 HoverStare 八大子系统的内部工作机制与工程约束，掌握多引擎混用、跨协议流式转译、沙箱防注入和断点恢复的调优方法。

---

## 4.1 仓库感知工具、文件选择与语言规则包

1. **为什么审查只配只读工具**：在 `Review` 与 `Explain` 阶段，`ToolRegistry` 仅暴露 `read_file`、`grep`、`glob`、`list_dir`、`show_base_file` 与 `git_log`。所有路径解析经词法归一化 + Canonicalize 检查严格约束在当前工作区目录之内，拒绝越出仓库根或敏感符号链接访问。
2. **文件选择与单元组织**：
   - 默认过滤常见锁文件、压缩 JS/CSS、`.map` 以及 `.github/**`。开启 `select_strict = true` 后进一步剔除密钥路径、vendor/生成产物与未知扩展名文件。
   - 当 Diff 过大时按文件优先级与 `effective_max_diff_kb` 预算裁剪（`max_diff_kb` 自动受命中 Provider 的 `context_tokens` 钳制），并在评论区如实汇报覆盖统计（`covered / total` 与被排除/截断数量）。
   - 开启 `group_units = true` 会把迁移对、国际化文件或测试伴生文件打包进同一审查单元，让模型同时看到前后配套改动。
3. **规则文件与内置语言检查包**：
   - 仓内规则文件统一**从 Base 分支读取**，优先级依次为：`hoverstare.md` / `.hoverstare.md` / `.hoverstare/*.md` / `.github/hoverstare.md` → `AGENTS.md` → `.github/copilot-instructions.md` / `CLAUDE.md` / `.cursorrules`。此举保证 PR 自身改动 `AGENTS.md` 绝不会反向注入审查提示词。
   - `rule_packs = true` 时按文件后缀与前 `4 KiB` 内容特征匹配内置语言规则包（最多 `max_rule_packs = 2` 个），补充精确的边界审查点（详细清单见 `hoverstare rules list`）。

---

## 4.2 多路并发投票、聚类与独立 Verifier

审查流水线（详契约参见 [Pipeline 专题说明](../pipeline.md)）用确定性架构压制大模型偶发幻觉：

```mermaid
flowchart TD
    D["PR Diff + Base Context"] --> L1["通道 1: Correctness (temp 0.2)"]
    D --> L2["通道 2: Concurrency & Resources (temp 0.4)"]
    D --> L3["通道 3: Security & Boundaries (temp 0.6)"]
    L1 --> J["并行 join_all + 容错聚合"]
    L2 --> J
    L3 --> J
    J --> C["同文件 · 行距<=3 · 中英分词 Jaccard>=0.5 聚类"]
    C -->|">= 2 票"| OK["直接采信发表"]
    C -->|"仅 1 票"| V["独立 Verifier (temp 0.0 · 120s · 只读工具 · verify_schema)"]
    V -->|"verdict==confirmed 且 confidence>=0.6"| OK
    V -->|"其余（拒绝/解析失败/超时）"| DROP["丢弃"]
```

- **退化保护**：小于 `50` 新增行的微小改动自动降为 `passes = 1` + `verify = true`，兼顾成本与信号密度。
- **Schema 与兜底挽救**：所有通道及 `Verifier` 均显式注入结构化 `output_schema`；若某模型仍输出畸形 JSON，自动经 `reformat_with_pass`（使用 `reformat_model`）挽救解析而不至于整轮白费。

---

## 4.3 精确行号吸附、隐藏指纹与增量闭环

- **行号验证与降级吸附**：模型回报的目标行号会对比真实 Diff Hunk 校验；若指向未变动上下文边界则吸附到最近有效行或文件顶层锚点，避免 GitHub API 因行号落出 Diff 范围返回 HTTP `422`。
- **指纹跨推送追踪**：每条行内评论在末尾写入包含 `path + line_content + title` 哈希的隐藏 HTML 注释。后续 `synchronize` 推送发生时，HoverStare 仅对**新增增量**运行审查，同时让模型对比前次尚未解决的发现列表：已修复问题自动调用 `resolveReviewThread`（或使用默认 `GITHUB_TOKEN` 时回复 `✅ confirmed fixed`），绝不反复鞭尸已修完的旧建议。

---

## 4.4 多 Provider 预配置与三层动态路由

HoverStare 在设计上将 **Engine（执行大脑，如 `builtin`/`claude`/`codex`/`agy`/`opencode`/`pi`）** 与 **Provider Profile（模型渠道与凭据槽位，如 `cc-ds`/`opencode-ds`）** 正交解耦，支持“任意引擎 × 任意 Provider”。

- **静态预配置层**：`.github/hoverstare.toml` 内配置 `[providers.<name>]`（只写 `api_key_env` 变量名），再通过 `[routing]` 为 `default`、`review`、`develop`、`explain`、`reformat` 以及多路投票 `review_passes` 绑定各自路由。
- **PR 线程粘性层**：评论 `@hoverstare use <target>` 后，HoverStare 校验目标存在且合法并回帖写入 `<!-- hoverstare-route:... -->`；后续该 PR 上的所有 `review`/`explain`/`develop` 自动继承该路由，直至 `@hoverstare use default` 重置。
- **单次瞬时覆盖层**：评论开头附加 `--with <target>`、`--agent <engine>`、`--provider <profile>`（或本地 CLI 加同名 flag）只在当前任务生效；即使排队多条任务，每条任务都会独立锁定触发当时解析好的路由。

---

## 4.5 原生四协议客户端与进程内 Loopback Protocol Relay

过去单一客户端很难同时支持 DeepSeek、Anthropic、OpenAI Responses 与 Gemini 四种主流端点，也无法让只讲 Claude 协议的 `claude` CLI 直接跑在只开放 OpenAI Chat 的三方 Provider 上。HoverStare 为此实现两层原生基础设施：

1. **统一原生协议层 `NativeChatClient`（零重型外部框架耦合）**：
   - 原生直连 `openai-chat`（`/v1/chat/completions`）、`openai-responses`（`/v1/responses`）、`anthropic`（`/v1/messages`）与 `gemini`（`v1beta` `generateContent` / `streamGenerateContent`）。
   - 统一提取文本块、工具调用、思维链摘要以及 Cached Input / Prompt Tokens 计量。
2. **进程内回环中转站 `LoopbackRelay`（`src/relay/`）**：
   - 每次外部引擎任务启动时在宿主进程内临时绑定 `127.0.0.1:0`（零外网暴露、任务结束即关闭），生成一次性的动态 Bearer Token（`hs-relay-<random>`）。
   - 对每款外部 CLI 暴露其原生习惯的本地入口前缀（例如 `claude` 走 `/anthropic/...`、`codex` 走 `/openai/...`、`agy` 走 `/gemini/...`、`opencode`/`pi` 走 `/openai-chat/...`）。
   - **同协议零损 Pass-through**：当 CLI 协议与上游 Provider 协议一致时直接流式透传，仅重写鉴权头与目标 `model` 名，并统一处理如 Gemini SSE 等细节。
   - **跨协议 Canonical Stream IR 双向转译**：例如让只说 Gemini 协议的 `agy` 或只说 Anthropic 协议的 `claude`，无缝对接只提供 OpenAI Chat 协议的 `commandcode` / `opencode-go`！请求端解码为 `CanonicalRequest`（含工具定义清理与 schema 适配），响应 SSE 事件实时翻译为目标 CLI 期待的增量帧与停止原因。
   - **首字节前无感 Failover**：当配置了 `routing.fallback` 且主 Provider 在**发出第一个响应字节之前**连接失败或遇到 `429`/`502`/`503`/`504` 时，Relay 自动透明切换到备援 Provider 重试一次；一旦开始吐出内容则不再回退以保持流一致性。

---

## 4.6 六大可拔插外部引擎与零信任隔离边界

除了零外部依赖的内置 `builtin` 引擎外，HoverStare 还支持 `claude`、`codex`、`agy`、`opencode`、`pi` 五大行业主流 CLI 驱动（需 `[agents].allow_exec = true`）：

| 引擎 | 驱动模块 | 接入 Relay 入口协议 | 关键隔离与防坑工程特性 |
|---|---|---|---|
| `builtin` | `NativeChatClient` | 直连上游或 Relay | 零外部进程；内置单/双竖线 DSML 方言拦阻与 `model_text` 出口剥离 |
| `claude` | `ClaudeDriver` | Anthropic (`/v1/messages`) | 强制 `--setting-sources ""` / `--strict-mcp-config` 禁用 PR 仓内 hook，透传结构化 Schema |
| `codex` | `CodexDriver` | OpenAI Responses | 强制 `--skip-git-repo-check`，显式**禁止 fast mode**，屏蔽用户全局 `~/.codex` 配置污染 |
| `agy` | `AgyDriver` | Gemini (`/v1beta/...`) | 生成隔离 `customModelsConfig` 与严格 `action(target)` 权限规则；超过 `64 KiB` 提示词自动溢出写入隔离 `agy-prompt.md` + `--add-dir` |
| `opencode` | `OpencodeDriver` | OpenAI Chat | 运行前探测 `opencode run --help`（自动适配 `1.x` 与 `2.x` `--standalone`/`--archived`/`--pure` 旗标差异），隔离状态目录 |
| `pi` | `PiDriver` | OpenAI Chat | 以无界面模式挂载临时 `models.json` 指向 Relay，限定工具权限仅放行阶段所需最小集合 |

所有外部子进程统一遵守六条安全铁律：
1. **`env_clear()`**：完全清空父进程环境变量，仅白名单注入 `PATH`、隔离 `HOME`、Relay Loopback URL 与一次性 `hs-relay-*` Token；`GITHUB_TOKEN`、`GH_PAT`、GPG 私钥与真实大模型 API Key **永远不进入外部 CLI 进程环境**。
2. **Fork PR 门禁**：当 `allow_fork_external_review = false`（默认）且事件来自外部 Fork PR 时，自动阻断外部 CLI 执行并安全回退到只读 `builtin` 审查。
3. **PR 侧规则零执行**：隔离配置根目录使外部 CLI 绝不加载当前 PR 分支中可能被篡改的 Hook、MCP 服务器或项目级执行脚本。
4. **`HEAD` 不可变守卫**：Develop 阶段禁止外部引擎自己偷跑 `git commit`/`git push` 或篡改 Git `HEAD`，变更收敛后统一由 HoverStare 控制签名提交。
5. **两段式 CI 超时收尾与进程组回收**：当运行耗时达到预设 `CiTimeBudget` 的 **80% 软截止**时向任务发出收尾提醒；若触及 **100% 硬截止**，通过 `killpg` 整组强杀，杜绝任何后台孙子进程残留拖挂 Runner。

---

## 4.7 跨引擎统一上下文 `SessionHub` 与断点续接

当你第 1 轮使用 `claude` 探索失败、第 2 轮改用 `codex` 或 `builtin` 接续修复时，为什么后者能瞬间接上工作进度而不会混淆两家私有 Session 格式？核心在于 `src/session/` 实现的双层架构：

```
<session_dir>/<scope>/                  # 如 pr-31 或 local-dev
├── notebook.jsonl                      # 跨引擎追加式规范时间线（每轮决策、文件改动、失败记录）
├── handoff.json                        # 最新轮次指针、活跃 Provider/引擎、上轮失败摘要
├── context-packet.md                   # 按上下文窗口预算编译的精简交接包（注入新轮次首部）
├── vendors/<engine>/                   # 按引擎隔离存放的私有状态（严禁跨工具混用私有 ID）
└── artifacts/wip-round-N.patch         # 失败/超时当下自动抓取的工作区未提交补丁现场
```

- **七字段统一身份（`WorkerIdentity`）**：每轮运行都显式标注 `{agent, model, thinking, max_context_tokens, source_session, actor_id, log_pointer}` 等结构化元信息，写入每轮起点上下文。
- **失败必保全现场 + 人类重启教训注入**：无论因为 CI 超时还是模型连续失败中断，HoverStare 必先将未提交改动导为 `artifacts/wip-round-N.patch`，记录 `round_failure` 到 `notebook.jsonl`，并**必向 PR/Issue 发表脱敏情况说明**；当开发者回复 `@hoverstare`（即使同时切换了引擎或 Provider）重启下一轮时，`handoff.last_failure` 自动生成 `[PREVIOUS RUN STATE & LESSONS LEARNED]` 提示块注入首轮上下文，告知新引擎不要重蹈上一轮失败原因。

---

## 4.8 Develop 模式：Issue → PR → Merge 全流程

在 `develop` 模式下，HoverStare 坚持“人类掌舵方向与最终交付，AI 承担代码调研、修改、提交与排队协调”原则（详阅 [Web IDE 实战笔记](../web-ide.md)）：

- **双令牌分工**：评论身份优先使用 GitHub App Token（`hoverstare[bot]`）；写操作（Git Push、`merge`、`resolveReviewThread`）优先使用 `GH_PAT` / `HOVERSTARE_DEV_TOKEN`，从而让 Bot 推送的新提交能够正常触发仓库后续的 `pull_request` CI。
- **可追溯提交署名与 GPG 签名**：通过 `commit_identity`（默认 `coauthor`）与 `commit_author` 控制署名对象，并在配置了 `HOVERSTARE_GPG_PRIVATE_KEY` 时每轮启动先用空提交校验签名闭环，保证历史绿标 `Verified`。
- **序列化任务队列**：同 PR 上连续发来多个 `@hoverstare` 修改请求时，工作流采用排队并发组与评论内嵌队列状态标记（`<!-- hoverstare-queue:... -->`）依次有序落地，任何中途人类直接推向该分支的提交均会在下一轮开始前自动 `pull --rebase` / 同步，永不覆盖人类修改。
