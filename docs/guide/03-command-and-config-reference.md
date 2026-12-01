# 第 3 章 · 完整命令与配置参考手册

> **本章定位**：零遗漏权威字典。以下全部子命令、开关、配置文件字段、Preset 端点、环境变量与退出码均逐行对照 `src/cli.rs`、`src/config.rs`、`src/provider.rs`、`src/routing.rs`、`src/mention.rs`、`src/devagent.rs` 及 `action.yml` 实测实现撰写。

---

## 3.1 PR 与 Issue 交互命令全表

所有评论指令触发前先剥离围栏代码块 ```` ```...``` ```` 与行内代码 `` `...` ``，避免文档/引用示例误触发。

| 命令形式 | 适用对象 | 前置路由旗标 | 行为说明 |
|---|---|---|---|
| `@hoverstare review` | PR | 支持 `--with/--agent/--provider` | 无视上轮增量断点，执行全量并行复审并更新行内/总结评论 |
| `@hoverstare explain [补充说明]` | PR（或行内线程） | 支持 `--with/--agent/--provider` | 调用只读调查工具核实代码，在所在评审线程或 PR 评论区回复白话解释 |
| *直接回复行内发现评论* | PR 行内线程 | — | 无需 `@hoverstare` 前缀（在工作流配置下触发），带近 `20` 条 / `8 KiB` 线程历史继续回答 |
| `@hoverstare providers` | PR / Issue | — | 仅读取当前 `[providers.*]` 与路由状态，回帖只读脱敏就绪表（绝不读取/回显 Key 原文） |
| `@hoverstare use <target>` | PR | — | 校验并持久化本 PR 线程路由标记 `<!-- hoverstare-route:... -->`；支持 `engine@provider`、`provider`、`engine` |
| `@hoverstare use default` | PR | — | 发表 `<!-- hoverstare-route:{"reset":true} -->`，清除本 PR 粘性路由切换 |
| `@hoverstare help` / `@hoverstare /help` / 裸 `@hoverstare` | PR / Issue | — | 按 `language` 输出本地化帮助文本（零 LLM 凭据要求） |
| `@hoverstare <讨论内容>` | Issue | 支持前置旗标 | 仅调研仓库并回复分析计划（不写文件、不开 PR） |
| `@hoverstare go` | Issue | 支持前置旗标 | 读取最新讨论共识，新建分支并执行开发，提交推送并自动创建带 `Closes #N` 的 PR |
| `@hoverstare <开发指令>` | PR | 支持前置旗标 | 写入排队状态并在轮到当前任务时修改仓库、提交推送；支持自动自继续（每 PR 上限 `10` 轮） |
| `@hoverstare continue` | PR | — | 系统预算耗尽后自动评论触发续轮的内部约定入口（受每 PR 最大轮次保护） |
| `@hoverstare queue` | PR | — | 仅输出当前 PR 上所有人类/继续任务队列的状态视图 |
| `@hoverstare merge` | PR | — | 检查无冲突、必需检查通过且任务队列无未完成项后，Squash 合并并删除源分支 |
| `@hoverstare merge force` | PR | — | 丢弃队列中剩余未执行项并在检查满足条件后执行 Squash 合并与删分支 |
| `hoverstare-pin: <ref>` | PR 正文 / 评论 | — | 将后续 comment 触发的构建二进制固定到指定 `<ref>`（仅允许 `master`、release tag 或默认分支可达提交，拒绝任意外部 PR 分支名以防提权注入） |

> **单次前置旗标语法**：紧跟 `@hoverstare` 之后可加 `--with <engine@provider|provider|engine>`、`--agent <engine>`、`--provider <profile>`（空格或 `=` 连接均可，可同时组合 `--agent` + `--provider`）。

---

## 3.2 CLI 子命令与参数参考

二进制名称同时提供 `hoverstare`（及兼容别名入口），全局支持 `--verbose` / `-v`（将 `stderr` 过滤器提升至 `hoverstare=debug`）。

### `hoverstare review`
| 参数 | 类型 / 默认值 | 说明 |
|---|---|---|
| `--pr <u64>` | 可选 | 覆盖来自事件 JSON 的 PR 编号（本地调试常用） |
| `--repo <owner/repo>` | 可选 | 覆盖目标仓库（本地调试必填） |
| `--dry-run` | `false` | 运行完整审查并将结果 JSON 打到 `stdout`，**不向 GitHub 回帖** |
| `--preview` | `false` | 不调用任何模型、**不需要 LLM API Key**，报告选中单元、排除单元与 Diff 截断预算 |
| `--format <human\|json\|sarif>` | `human` | 输出格式。为 `json` 或 `sarif` 时 `stdout` 保持纯净结构化文档，日志固定走 `stderr` |
| `--output <workspace-relative-path>` | 可选 | 将结构化输出写入工作区相对路径文件（受路径沙箱保护）而非 `stdout` |
| `--route <target>` | 可选 | CLI 级路由覆盖（优先级最高）：`engine@provider`、`engine` 或 `provider` |
| `--agent <engine>` | 可选 | 指定引擎：`builtin`、`claude`、`codex`、`agy`、`opencode`、`pi` |
| `--provider <profile>` | 可选 | 指定已配置 Provider profile 名称 |

### `hoverstare develop`
| 参数 | 类型 | 说明 |
|---|---|---|
| `--task <TEXT>` | 可选 | 本地任务模式（不经过 GitHub 事件，直接在当前工作区编码与提交） |
| `--dry-run` | `false` | 只在本地 `--task` 模式下生效：执行改动汇报而不写 Git 提交 |
| `--repo <owner/repo>` | 可选 | 模拟 GitHub 事件或本地远程驱动时的目标仓库 |
| `--issue <u64>` | 可选 | 本地驱动指定 Issue 的讨论或执行 `--go` |
| `--pr <u64>` | 可选 | 本地驱动指定 PR 的开发或执行 `--merge` |
| `--instruction <TEXT>` | 可选 | 与 `--issue` / `--pr` 配合传入的自然语言指令（`--pr` 缺省时为 `continue`） |
| `--go` | `false` | 配合 `--issue` 触发 Issue → PR 实现流 |
| `--merge` | `false` | 配合 `--pr` 触发 PR 校验与合并流 |
| `--route` / `--agent` / `--provider` | 可选 | 同 `review`，按最高优先级覆盖本次引擎或 Provider |

### 其他子命令
- `hoverstare mention`：GitHub Actions `issue_comment` / `pull_request_review_comment` mention 入口。
- `hoverstare serve [--port <u16>] [--session-dir <PATH>]`：启动内置 HTTP Webhook 服务（监听 `PORT` 或 `--port`，默认 `8080`）。
- `hoverstare rules list`：只读列出所有内置语言规则包 ID、版本、语言与匹配 glob。
- `hoverstare rules check <PATH>`：只读检测工作区某路径文件命中哪些语言规则包（含内容嗅探消歧标注）。
- `hoverstare providers`：只读输出 `[providers.*]`、协议、模型、路由默认及凭据环境变量状态表。
- `hoverstare session export --scope <SCOPE> --out <FILE> [--session-dir <DIR>]`：将持久化会话目录打包为经密钥脱敏的可移植归档文件。
- `hoverstare session import --scope <SCOPE> --in <FILE> [--session-dir <DIR>]`：校验并还原导出的脱敏会话目录。
- `hoverstare help`：根据 `HOVERSTARE_LANGUAGE` 打印本地化帮助后以状态码 `0` 退出。

---

## 3.3 `.github/hoverstare.toml` 完整配置字典

文件位于工作区根目录 `.github/hoverstare.toml`，全部字段均为可选，解析采用严格字段校验（`deny_unknown_fields`，拼错键名会以 exit `1` 快速报错）。

### 顶层基础与审查配置
| 字段 | 类型 | 默认值 / 约束 | 说明 |
|---|---|---|---|
| `model` | `string` | `"claude-sonnet-4-6"`（非空） | 主审模型名（被命中 Provider 的自身 `model` 优先使用） |
| `reformat_model` | `string` | `"claude-haiku-4-5"` | 畸形 JSON / 非结构化输出挽救模型；若 Provider 单独指定 `model` 且未设 `reformat_model`，自动回退到该 Provider 的 `model` |
| `passes` | `u8` | `3`（必须 `>= 1`） | 并行审查通道数（当前最多 `3` 路透镜；`1` 且 `verify=false` 时直通单次通道；小于 50 新增行的 Diff 自动退化为 `1` 路 + `verify=true`） |
| `verify` | `bool` | `true` | 是否对仅获 `1` 票的发现开启独立工具 `Verifier` 复核 |
| `severity_threshold` | `string` | `"medium"` | 可选 `low` / `medium` / `high` / `critical`；低于阈值的发现只收入摘要 Nitpicks，不发独立行内评论 |
| `ignore` | `string[]` | `[]` | 额外 glob 忽略规则（与内置忽略表 `.github/**`、`*.lock`、`*.min.{js,css}`、`*.map` 合并） |
| `max_diff_kb` | `usize` | `400`（必须 `>= 50`） | 传入审查的 Diff 上限（KB），会根据解析到 Provider 的 `context_tokens` 按 `tokens * 4 / 2 / 1024` 自动向下钳制 |
| `max_tool_calls` | `u32` | `20` | 单次审查 agent loop 最多可调用的只读工具次数；`Verifier` 与 `explain` 自动按其半数分配，`develop` 至少保证安全下限 |
| `timeout_secs` | `u64` | `900` | 单次运行超时（秒）；在 GitHub Actions CI 下同时自动驱动 80% 软截止收尾 + 100% 硬截止 `killpg` |
| `review_drafts` | `bool` | `false` | 是否对 Draft PR 执行自动审查 |
| `fail_closed` | `bool` | `false` | `false` 时分析失败不阻塞 CI（exit `0`）；改为 `true` 则分析失败返回非 `0` |
| `status_checks` | `bool` | `false` | 是否同时写入 GitHub Check / Commit Status 状态反馈 |
| `report_coverage` | `bool` | `true` | 是否在审查总结里附带单元覆盖率统计（如 `coverage: N/M unit(s) covered`） |
| `select_strict` | `bool` | `false` | 启用更严格的候选单元过滤，跳过疑似密钥路径、vendor/生成目录与未知类型文件 |
| `group_units` | `bool` | `false` | 将同一模块的关联文件（如多语言包、迁移对、同组测试）合并为一个审查单元 |
| `rule_packs` | `bool` | `true` | 是否按文件扩展名/内容特征自动注入内置语言检查要点 |
| `max_rule_packs` | `usize` | `2` | 单个审查单元最多注入的语言规则包个数 |
| `instructions` | `string` | `""` | 附加在系统提示词末尾的团队专属审查关注点（可与仓内规则文件叠加） |
| `language` | `string` | `"en"` | 评论与总结输出语言：`en`、`zh-CN`、`ru`、`fr`、`de`、`es` |
| `set_temperature` | `bool` | `true` | 是否随请求发送 `temperature` 字段（部分只接受默认温度的思考模型/端点需设 `false`） |
| `thinking` | `string` | `None` | 可选 `"enabled"` / `"disabled"`（发送给支持的 OpenAI 兼容思考模型） |
| `reasoning_effort` | `string` | `None` | 可选 `none` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max`；设 `none` 等效于关闭思考 |
| `context_tokens` | `u64` | `None`（若设须 `>= 4096`） | 全局模型上下文窗口 token 预算，用于计算 Diff 上限、输出上限与自动压缩阈值 |
| `compaction` | `bool` | `true` | 是否在长对话逼近窗口比例时开启上下文压缩（可通过 `HOVERSTARE_COMPACTION` 覆盖） |
| `compaction_threshold_ratio` | `f64` | `0.75` | 估算输入 token 占上下文窗口比例达到该阈值即触发历史压缩 |
| `compaction_keep_ratio` | `f64` | `0.25` | 压缩时保留最近轮次占窗口的比例 |
| `summary_max_chars` | `usize` | `4000` | 上下文压缩摘要最大字符数 |
| `max_rounds` | `u32` | `0` | 单次 run 模型往返轮次硬上限；`0` 表示由工具预算与状态机自动推导 |
| `max_output_tokens` | `u64` | `0` | 单次模型调用输出预算（计入推理 token）；`0` 时按 `clamp(window / 16, 4096, 65536)` 自动推导 |
| `commit_identity` | `string` | `"coauthor"` | Develop 提交署名身份：`author`（人类触发者）、`bot`（`hoverstare[bot]`）、`coauthor`（人类作者 + `Co-authored-by: hoverstare[bot]`） |
| `commit_author` | `string` | `None` | 显式覆盖 `"Name <email>"`（自触发继续轮、本地 `--task` 与启用 GPG 签名对齐 committer 时常用） |

### 多 Provider：`[providers.<profile_name>]`
| 字段 | 类型 | 说明 |
|---|---|---|
| `preset` | `string` | 九大预设之一（见 §3.4），决定其余字段的合理默认值 |
| `protocol` | `string` | 覆盖协议：`openai-chat`、`openai-responses`、`anthropic`、`gemini` |
| `base_url` | `string` | 覆盖上游 API 根 URL |
| `api_key_env` | `string` | **仅存放环境变量名**（如 `HOVERSTARE_COMMANDCODE_API_KEY`），配置文件绝不放密钥值 |
| `auth` | `string` | 一期固定且仅支持 `"api_key"`；配置 `"subscription"` 会在启动阶段 fail-fast 拦截并退出 `1` |
| `auth_header` | `string` | 鉴权请求头：`bearer`、`x-api-key`、`x-goog-api-key` |
| `model` / `reformat_model` | `string` | 该 Provider 使用的主模型与修复模型 |
| `context_tokens` | `u64` | 该 Provider 上下文窗口大小（自动用于 Diff 与输出预算钳制） |
| `set_temperature` / `thinking` / `reasoning_effort` | `bool` / `string` | 按 Provider 独立覆写思考参数与温度策略 |

### 多层路由：`[routing]`
| 字段 | 类型 | 说明 |
|---|---|---|
| `default` | `string` | 默认路由，形式可为 `<engine>@<provider>`、`<provider>`（隐含 `builtin`）或 `<engine>`（缺省取目录首个 profile） |
| `fallback` | `string[]` | 同一引擎下的有序备援 Provider 列表；仅在连接失败或 **首字节输出前** 发生 HTTP `429`/`502`/`503`/`504`/网络错时触发切换 |
| `review` / `develop` / `explain` / `reformat` | `string` | 按任务阶段分别指定专用 `engine@provider`（互不串扰） |
| `review_passes` | `string[]` | 为多路投票分别指定最多 `3` 路异构引擎与 Provider（如 `["builtin@cc-ds", "claude@cc-ds", "codex@cc-ds"]`） |

### 外部引擎与安全护栏：`[agents]` 与 `[runtime]` 与 `[permissions]`
- `[agents]`：
  - `claude_bin` (`"claude"`), `codex_bin` (`"codex"`), `agy_bin` (`"agy"`), `opencode_bin` (`"opencode"`), `pi_bin` (`"pi"`)
  - `agy_model` (`None`)：覆盖传给 `agy` 驱动的模型标识
  - `allow_exec` (`false`)：必须显式设为 `true` 才允许实例化外部 CLI 引擎，否则配置报错拦截
  - `allow_fork_external_review` (`false`)：为 `false` 时，来自 Fork 的 PR 若命中外部 CLI 审查会自动降级回只读 `builtin`，避免外部工具触碰不可信代码
- `[runtime]`：
  - `mode` (`"auto"` / `"ci"` / `"local"`)：`auto` 根据 `GITHUB_ACTIONS` 非空自动判断 CI 环境预算
  - `session_dir` (`None`)：自定义持久化跨引擎会话根目录
- `[permissions]`：
  - `auto_review` (`["anyone"]`), `review` (`["collaborator"]`), `develop` (`["collaborator"]`), `merge` (`["write"]`)
  - 支持 GitHub `author_association`（`anyone`/`contributor`/`collaborator`/`member`/`owner`）、协作权限级别（`read`/`triage`/`write`/`maintain`/`admin`）、`@user` 与 `@org/team`。

---

## 3.4 九大内置 Provider Preset 对照表

在 `[providers.<name>]` 中配置 `preset = "<name>"` 即可自动填充以下经过验证的默认参数：

| Preset | Wire 协议 | 默认 Base URL | 鉴权头 | 默认 Key 环境变量 | 默认模型 | `set_temperature` | 默认上下文 |
|---|---|---|---|---|---|---|---|
| `openai` | `openai-responses` | `https://api.openai.com/v1` | `bearer` | `OPENAI_API_KEY` | `gpt-5` | `true` | `200,000` |
| `openai-chat` | `openai-chat` | `https://api.openai.com/v1` | `bearer` | `OPENAI_API_KEY` | `gpt-4.1` | `true` | `128,000` |
| `anthropic` | `anthropic` | `https://api.anthropic.com` | `x-api-key` | `ANTHROPIC_API_KEY` | `claude-sonnet-4-6` | `true` | `200,000` |
| `gemini` | `gemini` | `https://generativelanguage.googleapis.com` | `x-goog-api-key` | `GEMINI_API_KEY` | `gemini-2.5-pro` | `true` | `1,000,000` |
| `deepseek` | `openai-chat` | `https://api.deepseek.com` | `bearer` | `DEEPSEEK_API_KEY` | `deepseek-flash` | `true` | `1,000,000` |
| `kimi` | `openai-chat` | `https://api.kimi.com/coding/v1` | `bearer` | `KIMI_API_KEY` | `kimi-for-coding` | `false` | `256,000` |
| `openrouter` | `openai-chat` | `https://openrouter.ai/api/v1` | `bearer` | `OPENROUTER_API_KEY` | *无（需显式指定）* | `true` | `200,000` |
| `commandcode` | `openai-chat` | `https://api.commandcode.ai/provider/v1` | `bearer` | `HOVERSTARE_COMMANDCODE_API_KEY` | `deepseek/deepseek-v4.1-flash` | `false` | `1,000,000` |
| `opencode-go` | `openai-chat` | `https://opencode.ai/inference/go/v1` | `bearer` | `HOVERSTARE_OPENCODE_GO_API_KEY` | `deepseek-v4.1-flash` | `false` | `1,000,000` |

> **向后兼容合成逻辑**：若 `.github/hoverstare.toml` 中没有定义任何 `[providers.*]` 块，启动时按 `OPENAI_API_KEY` → `ANTHROPIC_API_KEY` → `GEMINI_API_KEY` 顺序自动合成名为 `"default"` 的兼容 profile（分别读取可选 `OPENAI_BASE_URL`、`ANTHROPIC_BASE_URL`、`GOOGLE_GEMINI_BASE_URL`）。

---

## 3.5 路由优先级与环境变量全表

### 路由解析五层优先级（由高到低）
1. **CLI 标志**：`--route` / `--agent` / `--provider`
2. **单条评论前置覆盖**：`@hoverstare --with` / `--agent` / `--provider`
3. **PR 线程持久化路由标记**：`<!-- hoverstare-route:{"provider":...,"engine":...} -->`（被 `{"reset":true}` 清除）
4. **环境变量**：`HOVERSTARE_ROUTE`、`HOVERSTARE_AGENT`、`HOVERSTARE_PROVIDER`
5. **配置文件静态定义**：`[routing].<stage>` → `[routing].default` → 首个已配置 profile

### 环境变量与 Action 输入总表
| 变量 / 输入 | 所属场景 | 作用说明 |
|---|---|---|
| `HOVERSTARE_MODEL` / `HOVERSTARE_REFORMAT_MODEL` | 全局 | 覆盖默认主模型 / 格式化修复模型 |
| `HOVERSTARE_ROUTE` / `HOVERSTARE_AGENT` / `HOVERSTARE_PROVIDER` | 全局 | 环境变量层动态路由覆盖 |
| `HOVERSTARE_LANGUAGE` | 全局 | 覆盖输出语言（高于 TOML `language`） |
| `HOVERSTARE_THINKING` / `HOVERSTARE_REASONING_EFFORT` / `HOVERSTARE_CONTEXT_TOKENS` | 全局 | 思考模式、强度档位与窗口大小覆盖 |
| `HOVERSTARE_COMPACTION` / `HOVERSTARE_COMPACTION_THRESHOLD_RATIO` / `HOVERSTARE_COMPACTION_KEEP_RATIO` / `HOVERSTARE_SUMMARY_MAX_CHARS` | 长对话 | 上下文压缩开关、阈值比例（`0.75`）、保留比例（`0.25`）与摘要字数（`4000`） |
| `HOVERSTARE_MAX_ROUNDS` / `HOVERSTARE_MAX_OUTPUT_TOKENS` | 预算 | 单次 run 模型调用次数上限 / 单次调用输出上限 |
| `HOVERSTARE_COMMIT_IDENTITY` / `HOVERSTARE_COMMIT_AUTHOR` / `HOVERSTARE_DEV_TOKEN` | Develop | 开发模式署名模式、覆盖作者与 Git Push 写入 PAT |
| `HOVERSTARE_SESSION_DIR` / `GITHUB_WORKSPACE` | 运行时 | 会话目录根路径 / 工作区路径 |
| `GITHUB_TOKEN` / `GH_PAT` / `GITHUB_API_URL` | GitHub API | API 评论身份令牌、解决线程/Push PAT、GitHub Enterprise API 根地址 |
| `PORT` / `HOVERSTARE_APP_ID` / `HOVERSTARE_APP_PRIVATE_KEY_PATH` / `HOVERSTARE_WEBHOOK_SECRET` / `HOVERSTARE_SERVE_MAX_JOBS` | Serve 模式 | Webhook 服务端口、GitHub App ID、私钥路径、验签密钥与并发作业数（默认 `4`） |
| `action.yml` inputs: `version`, `app_id`, `app_private_key`, `gh_pat` | GitHub Action | 指定下载 release 版本（默认 `v0.1.1`）、可选品牌 App ID/私钥与写入 PAT |

---

## 3.6 输出契约与退出码约定

- **配置或非法路由错误 → 立即退出 `1`**：缺 LLM 秘钥（非只读命令时）、未知引擎/Profile 名、配置 `"subscription"`（一期拒绝）、`[agents].allow_exec = false` 却路由到外部 CLI、TOML 字段拼写错误等情况均 fail-fast 返回退出码 `1`，且错误信息统一经脱敏器过滤，绝不打印环境变量中的真实 Key。
- **分析与审查通道失败 → 默认 Fail-Open 退出 `0`**：当且仅当核心工作流的审查/mention 分析因上游超时、限流、非预期响应等失败且 `fail_closed = false`（默认）时，日志记警告但以 `0` 退出，不阻塞正常开发 CI（设为 `fail_closed = true` 时改为非 `0`）。
- **`--format json | sarif` 标准流契约**：进程日志（`tracing`）严格绑死到 `stderr`；若未指定 `--output`，结构化 JSON / SARIF 文档独占 `stdout`；指定 `--output` 时写入工作区相对路径文件且同样不混入日志污染。
