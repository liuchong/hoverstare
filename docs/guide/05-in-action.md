# 第 5 章 · HoverStare in Action：端到端实战演练

> **本章目标**：通过五个完整的真实工作流剧本，把零碎命令串联成连贯的日常工程肌肉记忆。

---

## 实战 1 · 从零接入到 PR 审查自动收口闭环

**场景**：一个 Rust/TypeScript 服务仓库想在不增加人工运维的前提下，让每次 PR 打开与推送都自动接受深度上下文审查。

### 1. 准备配置

在 `.github/workflows/hoverstare.yml` 接入 `liuchong/hoverstare@v0.1.1`（见 [第 1 章 §1.5](01-introduction.md#15-两分钟跑通第一次审查)），并在 `.github/hoverstare.toml` 声明仓库级审查规则（可选）：

```toml
language = "zh-CN"
passes = 3
verify = true
severity_threshold = "medium"
report_coverage = true
rule_packs = true
```

### 2. 触发与第一轮反馈

开发者提交带有空切片除零与下溢风险的函数，打开 PR 后几分钟内，HoverStare 自动发表 Review：

1. 在出事行下方精准锚定两条行内评论（附隐藏指纹 `<!-- hoverstare:... -->`）；
2. 在 PR 总结中如实汇报 `coverage: 1/1 unit(s) covered (terminal=ok)`。

### 3. 在线程追问 & 修复消解

开发者若对某条建议触发条件有疑虑，无需重新召唤整轮审查，直接在行内发现下面回复：

```text
@hoverstare explain 为什么 samples 为空会在这里 panic？调用方是不是已经做了守卫？
```

HoverStare 用只读工具打开调用链并确认调用方并无前置长度检查后，在同一评论线程输出白话推导与修法示例。开发者推送修复提交后，HoverStare 运行增量审查，核实问题已消除并自动关闭（或回复 `✅ confirmed fixed` 确认）原线程。

---

## 实战 2 · 多 Provider 预配置、按需热切换与主备容灾

**场景**：团队同时配置了主力通道（Command Code）与备援通道（OpenCode Go），希望平时默认跑主力，遇到限流时自动顶上，并且随时可在某个 PR 内人工切换。

### 1. 配置 `.github/hoverstare.toml`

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

在仓库 Settings → Secrets 中分别存入 `HOVERSTARE_COMMANDCODE_API_KEY` 与 `HOVERSTARE_OPENCODE_GO_API_KEY`（配置文件只写变量名）。

### 2. 巡检 → 切换 → 单次覆盖 → 复位

```text
# 1. 只读确认密钥就绪（不泄漏任何密钥）
@hoverstare providers
# ↳ 回复表格：cc-ds (openai-chat, deepseek/deepseek-v4.1-flash, ready) / opencode-ds (ready)

# 2. 将当前 PR 后续所有指令切换为备援 Provider
@hoverstare use opencode-ds
# ↳ 回复：已切换本 PR 后续任务默认路由为 `opencode-ds` + <!-- hoverstare-route:{"provider":"opencode-ds"} -->

# 3. 紧接着提问，自动继承 sticky 路由 opencode-ds
@hoverstare explain

# 4. 本次想单独切回主力复审，但不改变 PR 的粘性选择
@hoverstare --with builtin@cc-ds review

# 5. 测试结束，复位为仓库默认路由
@hoverstare use default
# ↳ 回复：<!-- hoverstare-route:{"reset":true} -->
```

若 `cc-ds` 在某轮发出首字节前返回 `429`/`503` 或建连超时，Loopback Relay 与原生客户端还会沿 `fallback = ["opencode-ds"]` 自动完成单轮无感容灾转移。

---

## 实战 3 · 六大引擎自由混用与三路异构投票

**场景**：同一仓库中，不同阶段适合不同“大脑”——审查想让内置引擎与外部 CLI 组成“三路异构陪审团”，平时微调代码想点名 `codex` 或 `claude`，个别 PR 想试用 `agy`、`opencode`、`pi`。

### 1. 静态分阶段与异构多路投票配置

```toml
[agents]
allow_exec = true
allow_fork_external_review = false

[routing]
default = "builtin@cc-ds"
develop = "codex@cc-ds"
explain = "builtin@opencode-ds"
review_passes = [
  "builtin@cc-ds",
  "claude@cc-ds",
  "codex@cc-ds",
]
```

开启上述配置后：
- 常规审查自动同时拉起 `builtin`（进程内原生）、`claude`（通过 Relay Anthropic 接口）与 `codex`（通过 Relay Responses 接口）三路并行分析、投票聚类；
- 外部 Fork PR 来袭时，`allow_fork_external_review = false` 自动将外部审查通道安全降级为只读 `builtin`；
- 在任意同仓 PR 上，仍然随时可以通过前置 `--with` 点名全套 6 款引擎中的任意一款单次出战：

```text
@hoverstare --with claude@cc-ds review
@hoverstare --with codex@cc-ds review
@hoverstare --with agy@cc-ds review
@hoverstare --with opencode@cc-ds review
@hoverstare --with pi@cc-ds review
```

底层即使目标 Provider 只暴露 `openai-chat`，`claude`（Anthropic）、`codex`（OpenAI Responses）与 `agy`（Gemini）也会经由进程内 `127.0.0.1:0` Loopback Relay 实时完成双向流式转译与一次性 Token 鉴权，真实 Key 绝不进入外部 CLI 环境。

---

## 实战 4 · GitHub 即 IDE：Issue → `go` → 队列 → Merge 完整闭环

**场景**：从零在 GitHub 网页上完成一个中小型功能的立项、编码、人类修正、签名提交与合并收口。

1. **在 Issue 中立项调研**：打开 Issue `#13`，正文写入需求并 `@hoverstare 请梳理 src/router.rs 的路由解析路径，给出重构方案（先不改代码）`。Bot 自动调研仓内上下文后回复分步方案。
2. **来回打磨后一键建 PR**：人类补充两句约束并评论 `@hoverstare go`。Bot 新建特性分支，落盘首个提交，推到远端后自动开启链接 `Closes #13` 的 PR `#14`。
3. **连续下达修改指令（队列化执行）**：在 PR `#14` 依次留下三条评论：
   - `@hoverstare 实现空切片边界校验并补全单测`
   - `@hoverstare 补充一份简明变更说明到 CHANGELOG`
   Workflow 通过 PR 级排队并发组与评论中隐藏 `hoverstare-queue` 状态按先来后到串行落盘；随时发送 `@hoverstare queue` 可查看队列进展。
4. **人类中途直接 Push**：如果人类维护者自己在本地改了一行并推上该 PR 分支，下一轮 Bot 启动前必先 `fetch` 同步远端最新提交，绝不会强推覆盖人类成果；若配置了 `HOVERSTARE_GPG_PRIVATE_KEY` 与匹配 `commit_author`，Bot 提交也会带绿色 `Verified` 签名。
5. **检查全绿一键收口**：待 CI Checks 绿灯且队列清空后，发送 `@hoverstare merge`（若要丢弃剩余排队任务则用 `@hoverstare merge force`），HoverStare 自动执行 Squash 合并并删除特性分支。

---

## 实战 5 · 超时现场保全、断点续接与跨机器会话迁移

**场景**：大型 Develop 任务在 GitHub CI 上遭遇超时中断，人类希望“换更强引擎从断点继续”，或将现场拉回本地电脑继续排查。

1. **两段式超时与现场抢救**：当 CI 运行达到 `timeout_secs` 的 **80% 软截止**时，引擎收到收尾指令优先收敛；若仍触及 **100% 硬截止**，`killpg` 立即清场整棵进程树，随后系统：
   - 将当前工作区未提交修改完整保存至 `session/artifacts/wip-round-N.patch`；
   - 向 `notebook.jsonl` 追加 `round_failure` 记录并更新 `handoff.json`；
   - **必然向 PR/Issue 发表脱敏情况报告**，附明失败摘要与避坑建议。
2. **换引擎/换 Provider 断点重启**：人类根据回复调整提示词范围，同时点名切换引擎再发一条评论：
   ```text
   @hoverstare --with claude@cc-ds 先仅修复 src/parser.rs，暂不改动测试夹具
   ```
   `SessionHub` 在新一轮启动时自动构建 `context-packet.md` 并注入 `[PREVIOUS RUN STATE & LESSONS LEARNED]` 上下文（含 `wip-round-N.patch` 摘要、`handoff.json` 指针与只读 `vendors/` 参考），使新引擎直接站在前人成果之上推进而不会重复踩坑。
3. **跨机器 / 本地接手会话**：使用 GitHub Actions 会话缓存或执行导出命令迁移现场：
   ```bash
   # 在原环境导出已脱敏会话包
   hoverstare session export --scope pr-31 --out pr31-handoff.json

   # 在本地开发机或自托管 serve 实例导入继续
   hoverstare session import --scope pr-31 --in pr31-handoff.json
   ```
