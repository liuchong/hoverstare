# 第 2 章 · 高频常用命令速查

> **本章目标**：不用翻完整字典，1 分钟找到日常 80% 场景真正会敲的评论命令与 CLI 命令。每条均按“何时使用 / 直接复制 / 预期效果”组织。

---

## 2.1 PR 与 Issue 评论高频 10 条

在启用了 HoverStare 工作流的仓库里（代码块 `` ``` `` 与行内反引号内的 `@hoverstare` 会被自动忽略），协作者可直接发送以下评论：

| # | 何时使用 | 直接复制的命令 | 预期效果 |
|---|---|---|---|
| 1 | 增量推送或人工修改后强制从头重审 | `@hoverstare review` | 忽略历史增量缓存，重新审视整份 PR Diff 并更新审查结果 |
| 2 | 请 AI 用通俗语言解释某个发现与修法 | `@hoverstare explain`（或 `@hoverstare explain <追问>`） | 读取问题上下文与源码，在不修改代码的前提下发表详尽解释 |
| 3 | 就某条行内评论继续追问 | *直接在对应行内发现线程回复文字（无需 `@hoverstare`）* | 在原线程内延续讨论上下文（带历史记忆窗口） |
| 4 | 查看当前已配置哪些 Provider 与模型就绪状态 | `@hoverstare providers` | 回复只读脱敏表：列出每个 profile 名称、协议、模型、路由默认与 `ready` / `missing:<ENV>` |
| 5 | 将本 PR 后续所有回合默认切换为备援 Provider 或特定引擎 | `@hoverstare use opencode-ds`（或 `codex@cc-ds`） | 写入隐藏标记 `<!-- hoverstare-route:... -->`，此后本 PR 评论与审查默认继承新路由 |
| 6 | 结束临时切换，恢复仓库默认路由 | `@hoverstare use default` | 写入 `{"reset":true}` 标记，回归 `.github/hoverstare.toml` 默认配置 |
| 7 | 只在当前这一条指令临时指定引擎或 Provider | `@hoverstare --with claude@cc-ds review` | 仅本次任务生效（不影响后续 PR 默认路由），支持 `--with` / `--agent` / `--provider` |
| 8 | Issue 讨论成熟，正式立项开工创建 PR | `@hoverstare go` | 根据 Issue 对话方案自动新建分支、完成实现、提交推送并开出带 `Closes #N` 的 PR |
| 9 | 在 PR 内直接下达修改、修 Bug 或补测试任务 | `@hoverstare fix the empty-slice panic in utils.rs and add unit tests` | 同步远程最新分支、执行修改、提交（可选 GPG 签名）推送并回帖汇报；并行提交会自动入队 |
| 10 | 查看当前任务队列或一键检查并合并 PR | `@hoverstare queue` / `@hoverstare merge` | `queue` 输出待执行/执行中/已完成清单；`merge` 在队列空且检查全绿时 Squash 合并并删分支 |

> **两条防踩坑小规则**：
> 1. **前置旗标规则**：`--with`、`--agent`、`--provider` 必须紧跟在 `@hoverstare` 之后、真实命令之前（例如 `@hoverstare --with pi@cc-ds review` 正确；`@hoverstare review --with ...` 不被识别为路由旗标）。
> 2. **单条评论多个提及**：在 Develop 命令中如果评论里引用了过去的 `@hoverstare go`，系统总是取**最后一次**带实义内容的 `@hoverstare` 指令。

---

## 2.2 本地 CLI 高频 8 条

从源码运行（`cargo run -- ...`）或安装二进制后（`hoverstare ...`），以下是本地排查、CI 流水线集成与会话迁移最常用的 8 条命令：

1. **零凭据体检：查看有哪些 Provider 与环境秘钥就绪（不泄漏 Key 值）**
   ```bash
   hoverstare providers
   ```
   输出格式化状态表，直观显示所有 `[providers.*]`、协议类型、有效模型、默认/阶段路由及环境变量就绪情况。

2. **零凭据预览：测试语言规则包匹配与 PR 文件筛选预算**
   ```bash
   hoverstare rules list
   hoverstare rules check src/pipeline.rs
   hoverstare review --repo owner/repo --pr 123 --preview --format json
   ```
   无需配置任何 LLM API Key，即可核对哪些内置规则包命中某文件，或有哪些单元将被选中/排除/截断。

3. **Dry-Run 实测审查：指定特定引擎或路由，只打印结构化 JSON 不往 GitHub 发帖**
   ```bash
   hoverstare review --repo owner/repo --pr 31 --dry-run --route agy@cc-ds
   ```
   `--route`、`--agent`、`--provider` CLI 优先级最高，可直接覆盖线程标记与环境变量，非常适合对比不同引擎输出。

4. **输出 SARIF 接入 GitHub Code Scanning / 安全流水线**
   ```bash
   hoverstare review --repo owner/repo --pr 123 --format sarif --output out/hoverstare.sarif
   ```
   启用 `--format json` 或 `--format sarif` 时，日志严格输出到 `stderr`，确保 `stdout` 与目标文件保持纯净合法文档。

5. **本地 Develop 模式：在本机仓库试跑改代码任务（可选 `--dry-run` 不写提交）**
   ```bash
   hoverstare develop --task "修复 src/utils.rs 空切片除零并补充回归测试" --dry-run
   hoverstare develop --task "重构 foo 函数并保持向后测试通过" --route codex@cc-ds
   ```

6. **本地重放/单步驱动某个 Issue 或 PR 的 Develop 回合**
   ```bash
   hoverstare develop --repo owner/repo --pr 31 --instruction "fix lint warnings"
   hoverstare develop --repo owner/repo --issue 13 --go
   ```

7. **跨 Runner 迁移持久会话：导出脱敏会话包并在另一台机器导入**
   ```bash
   hoverstare session export --scope pr-31 --out /path/to/pr31-bundle.json
   hoverstare session import --scope pr-31 --in /path/to/pr31-bundle.json
   ```
   导出过程自动调用 `redact_secrets`，保留完整 `notebook.jsonl`、`handoff.json`、只读厂商元数据与工作补丁，剔除敏感 Token 样式。

8. **启动自托管 GitHub App Webhook 服务并开启会话持久化**
   ```bash
   hoverstare serve --port 8080 --session-dir /var/lib/hoverstare/sessions
   ```

> **下一步**：需要查精确的参数名、TOML 全字段或 9 个内置 Preset 的真实默认地址时，请直接翻阅 [第 3 章 · 完整命令与配置参考手册](03-command-and-config-reference.md)。
