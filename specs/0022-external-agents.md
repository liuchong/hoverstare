# 22 — 可拔插外部 Agent 引擎与驱动规范

## 目标

在保留自建 `builtin`（`AgentLoop` + `NativeChatClient`）为默认零依赖主路径的基础上，通过统一的 `AgentBackend` / `AgentFactory` 接口可选插拔外部命令行 agent（`claude`、`codex`、`agy`、`opencode`、`pi`），支持按阶段与多 pass 任意自由混用，同时在无头环境中严格锁定安全边界与进程组超时回收。

## 核心抽象扩展（`src/agent/`）

- `TaskKind` 枚举：`Review`、`Discuss`、`Develop`、`Reformat`。
- `ReviewRequest` 扩展：`task_kind: TaskKind`、`workspace: Option<PathBuf>`、`base_ref: Option<String>`、`output_schema: Option<serde_json::Value>`、`session_context: Option<SessionRunContext>`、`ci_budget: Option<CiTimeBudget>`。
- `ReviewRun` 扩展：`budget_exhausted: bool`、`active_engine: String`、`active_provider: String`、`vendor_session_id: Option<String>`、`vendor_session_dir: Option<PathBuf>`。
- **`AgentFactory`**：按路由配置构建 `BuiltinBackend` 或 `CliBackend<Driver>`；在 `pipeline::run` 支持针对每个 pass 分别解析后端（`routing.review_passes` 异构投票）；启动外部驱动前先校验目标二进制存在，缺失则配置错误 fail-fast。
- `[agents]` 可选路径配置：`claude_bin`、`codex_bin`、`agy_bin`、`opencode_bin`、`pi_bin`、`agy_model`、`allow_fork_external_review`。

## 五款外部驱动契约（`src/agent/drivers/`）

| 驱动 | 原生协议 | 非交互调用与隔离措施 | 只读与写边界 |
|---|---|---|---|
| `claude` | `anthropic` | `-p --bare --strict-mcp-config --disable-slash-commands --no-session-persistence --output-format stream-json --verbose`；隔离 `CLAUDE_CONFIG_DIR`；`ANTHROPIC_BASE_URL` / `ANTHROPIC_API_KEY` 指向 Relay | `Review`/`Discuss`：`--restricted --tools Read,Grep,Glob --permission-mode dontAsk --permission-prompts none`；`Develop`：`--permission-mode bypassPermissions` + `--disallowedTools` 禁 `git commit/push/reset/rebase/checkout` |
| `codex` | `openai-responses` | `exec --json --ephemeral --ignore-rules -C <ws> --skip-git-repo-check -o <last_msg> -`（stdin 传 prompt）；写入隔离 `CODEX_HOME/config.toml`（`project_doc_max_bytes = 0`、`supports_websockets = false`、`wire_api = "responses"`；**绝对禁止 `fast_mode` 或 `service_tier = "fast"`**） | `Review`/`Discuss`：`-s read-only -a never`；`Develop`：`-s workspace-write -a never` |
| `agy` | `gemini` | `--output-format json --disable-slash-commands --sandbox --settings <temp.json> --print-timeout <secs>s`；大于 64 KiB 的 prompt 落盘到隔离目录 `agy-prompt.md` + `--add-dir <dir>` 并以短 `--print=<pointer>` 指向文件；隔离 `settings.json` 写入 `customModelsConfig.customModels` 指向 Relay（`GOOGLE_GEMINI_BASE_URL` / `GEMINI_API_KEY`）且严格解析 `structured_output` 与 `ERROR` 状态 | `settings.json` 写入 `allowNonWorkspaceAccess: false`、`enableTerminalSandbox: true` 与官方 `action(target)` 格式 `permissions` 规则（如 `read_file(*)` / `write_file(*)` / `command(*)`）区分读写 |
| `opencode` | `openai-chat` | `run --format json -m hoverstare/hoverstare-model`（按 `run --help` 自动兼容探测 `--standalone`/`--archived`/`--pure`，`Develop` 加 `--auto`，stdin 传 prompt）；写入隔离 `OPENCODE_CONFIG`（`@ai-sdk/openai-compatible` 指向 Relay `/v1`，凭据经 `{env:HOVERSTARE_RELAY_TOKEN}` 注入），设置 `OPENCODE_CONFIG_PROJECT_DISABLE=1`、`OPENCODE_DISABLE_PROJECT_CONFIG=1`、`OPENCODE_DISABLE_CLAUDE_CODE_SKILLS=1`、`OPENCODE_DISABLE_AUTOUPDATE=1`、`OPENCODE_DISABLE_MODELS_FETCH=1`、`OPENCODE_DISABLE_FREE_MODELS=1`、`OPENCODE_FILEWATCHER_DISABLE=1` | `opencode.json` 内置通用 `permission` 映射：`Review`/`Discuss` 仅允许只读检查并拒绝写与终端；`Develop` 允许工作区读写与命令执行（禁 `git commit/push/reset/rebase/checkout`） |
| `pi` | `openai-chat` | `-p --mode json --no-session --no-extensions --no-skills --no-prompt-templates --no-themes --no-context-files --no-approve --offline --provider hoverstare --model hoverstare-model --tools <csv>`（stdin 传 prompt）；隔离 `PI_CODING_AGENT_DIR/models.json` 指向 Relay `/v1` 并注入一次性 Relay token，`PI_OFFLINE=1`、`PI_TELEMETRY=0` | `Review`/`Discuss`：`--tools read,grep,find,ls`（机器层无写/无 shell 工具）；`Develop`：`--tools read,edit,write,grep,find,ls,bash` |

### 安全强制约束（`CliBackend`）

1. **环境变量白名单净化**：子进程启动必先 `env_clear()`，严禁继承 `GITHUB_TOKEN`、`GH_PAT`、GPG 私钥或真实上游 LLM API Key；仅注入 `PATH`、隔离 `HOME`、`TMPDIR`、`LANG`、`NO_PROXY=127.0.0.1,localhost,::1`、`no_proxy=127.0.0.1,localhost,::1` 与 Relay 一次性地址/token。
2. **工作区自动配置/Hook 隔离与 Fork PR 门禁**：
   - `claude`、`codex`、`opencode` 与 `pi` 在隔离模式下均显式禁用工作区规则/Hook/扩展自动加载；
   - 部分无头驱动（如 `agy`）仍可能读取工作区文档，因此非同仓 fork PR 审查在 `agents.allow_fork_external_review = false`（默认）时机械拦截外部 CLI，强制回落至机器层只读的 `builtin` 引擎。
3. **开发模式 `HEAD` 不可变守卫**：`develop::run` 在调用任何 backend 前记录 `before_sha = git.head_sha()`，返回后校验 `HEAD == before_sha`；若外部 CLI 越权提交或改写分支历史，立即判定失败（`HeadTampered`）并禁止推送，提交身份与 GPG 签名权永远归 HoverStare 主进程持有。
4. **两段式超时与进程组强杀**：以 `process_group(0)` 创建独立进程组；到达 80% 软截止时发送 `SIGTERM`（或自建循环停止提供工具催促收尾）；到达 100% 硬截止或 future 被取消时通过 `killpg(SIGKILL)` 回收整棵子进程树。

## 测试要点

- 假 CLI 可执行桩覆盖 `claude` / `codex` / `agy` / `opencode` / `pi` 流解析、`budget_exhausted` 上报与 `review_passes` 异构投票；
- `env_clear()` 零敏感变量泄漏、`NO_PROXY` 注入、恶意工作区 `CLAUDE.md`/`AGENTS.md`/hook 零执行、fork PR 拦截、`develop` `HEAD` 篡改阻断、忽略 `SIGTERM` 子进程组 `SIGKILL` 零残留、Codex 配置绝无 fast mode。
