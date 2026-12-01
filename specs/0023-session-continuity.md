# 23 — 跨引擎统一会话上下文、CI 感知与失败断点续接

## 目标

解决多个可拔插 agent 自由混用时的上下文连续性、无状态 GitHub Actions 运行环境约束，以及任何异常中断/超时后人类重启时"保留已有进度、明确失败教训、不从零重来"的断点续接问题。

## 统一会话目录布局（位于 git 工作区外）

每个任务作用域（`pr-<N>` / `issue-<N>` / `local-<hash>`）拥有独立的持久化目录 `<session_root>/<scope>/`：

```text
<session_root>/<scope>/
├── notebook.jsonl            # 追加式统一工作日志（绝不含内部版本号或明文凭据）
├── handoff.json              # 多 worker 归属图与最近未结清失败检查点
├── context-packet.md         # 按当前目标模型窗口裁剪生成的交接上下文包
├── artifacts/
│   ├── wip-round-<r>.patch   # 失败或超时轮的工作区未提交补丁（上限 256 KiB）
│   └── last-error.txt        # 脱敏后的结构化失败诊断
└── vendors/
    ├── builtin/
    ├── claude/
    ├── codex/
    └── agy/
```

## 核心机制

### 1. 统一七字段 Identity 与跨引擎交接

每次运行时登记规范化的 `WorkerIdentity`（固定 7 个基础字段 + 非秘密扩展定位字段）：

```markdown
# Identity

- program: HoverStare / <engine>
- model: <model>
- reasoning: <effort_or_default>
- context: <window_or_unknown>
- session: <repo>#<number>
- session_id: "<run_or_vendor_session_id>"
- session_log: "<session_root>/<scope>/notebook.jsonl"
- provider_profile: <profile_name>
- protocol: <protocol_kind>
- vendor_session_dir: "<session_root>/<scope>/vendors/<engine>/"
- workspace: "<workspace_path>"
```

- **私有 ID 不互传**：绝不把工具 A 的私有 session ID 交给工具 B 作为 resume 参数；
- **原生目录只读共享**：在受控范围内向外部 CLI 开放 `<session_root>/<scope>/` 只读访问，使其既能读取精简的 `context-packet.md`，也能按需查阅 `notebook.jsonl`、`handoff.json` 与前置引擎留下的 `vendors/<prev>/` 原始会话目录；
- **脱敏强制**：写入 `notebook.jsonl`、`handoff.json`、`context-packet.md`、`artifacts/` 与外部回帖前必须经 `sanitize::redact_secrets` 过滤。

### 2. GitHub CI 环境契约与两段超时

- 当运行于 GitHub Actions（或 `runtime.mode = "ci"`）时，自动向提示注入 CI 运行环境前导，明确告知本轮时间预算上限与切片交付原则（禁止无界长任务、常驻服务或等待人工交互）。
- 基于有效时间窗口衍生 `CiTimeBudget { soft_deadline (80%), hard_deadline (100%) }`，确保到达软截止即启动收尾，到达硬截止可靠中止并留足落盘与回帖时间。

### 3. 失败现场保全、必回帖与重启教训注入

任何轮次失败（软/硬超时、预算耗尽、provider 全挂、CLI 异常、git 冲突、`HEAD` 篡改）必须执行以下收尾闭环：

1. 若工作区存在未提交改动，导出 `git diff --stat` 与补丁到 `artifacts/wip-round-<r>.patch`（截断至 256 KiB）；
2. 向 `notebook.jsonl` 追加 `round_failure` 事件，并更新 `handoff.json.last_failure`；
3. 在 PR/Issue **必须发出一条经过脱敏的结构化失败评论**（含本轮使用的 `engine@provider`、已完成动作/改动文件、失败原因分类、保留补丁路径提示与建议的重启指令），附带 `<!-- hoverstare-dev:{...,"st":"failed"} -->`；
4. **重启续接**：人类再次评论触发（无论是否换用引擎或 Provider）时，`context-packet.md` 顶部自动生成 `[PREVIOUS RUN STATE & LESSONS LEARNED]` 段落，展示已提交/WIP 进度、失败归因与明确避坑纪律（禁止重跑导致失败的同一做法）。成功后清除未结清失败点。

### 4. 跨 Runner 持久化出口

提供 `hoverstare session export --scope <scope> --out <file>` 与 `hoverstare session import --scope <scope> --in <file>`：导入导出校验安全相对路径（防路径逃逸），导出时对文本类记录二次脱敏，供 workflow 通过 `actions/cache`（`if: always()`）跨 runner 恢复与保存会话。

## 测试要点

- 7 字段 Identity 格式、`notebook.jsonl` 与 `handoff.json` 读写及秘密脱敏；
- 跨引擎切换不混用私有 session ID 且开放只读 `vendors/` 目录；
- 失败 WIP patch 导出上限、PR/Issue 必发脱敏失败评论、重启后 `[PREVIOUS RUN STATE & LESSONS LEARNED]` 自动注入；
- `session export | import` 无损往返与路径遍历拒绝。
