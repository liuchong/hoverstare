# 第 6 章 · 经典技术案例剖析

> **本章目标**：拆解 HoverStare 在工程落地与全引擎真实 CI 验收中亲历的六个代表性技术难题，帮助你在接入或自研多模型、多 Agent 系统时少走弯路。

---

## 案例 1 · 跨协议流式转译陷阱：`role: "model"` 里的工具回包与 SSE 工具名保真

### 现象
在真实 PR 上执行 `@hoverstare --with agy@cc-ds review`（使用 `agy` CLI 通过 Loopback Relay 转译调 `commandcode` OpenAI Chat 模型）时，Agent 卡在连续两轮重复工具调用后异常退出，无法进入总结阶段。

### 根因
按标准多轮直觉，解码器默认只会在 `role == "user"` 或 `"tool"` 的消息数组里寻找 `functionResponse`（工具执行结果），而不会去翻 `"role": "model"`（助手角色）。但真实运行中的 `agy` 客户端在多轮工具回调序列化时，把 `functionResponse` 放在了 `"role": "model"`（`assistant`）的消息块内部，导致转译后的上游 OpenAI Chat 请求丢掉了全部工具结果，模型误以为工具没执行过。此外，Gemini 流式 `SseEncoder` 在增量输出时未将已收集的真实工具名透传回上层，加剧了状态断层。

### 解法
1. 在 `src/protocol/gemini.rs` 的 `decode_request` 中将工具回包解析抽取为共享辅助函数 `decode_function_response`，**在 `model/assistant` 与 `user/tool` 分支均尝试提取工具结果**，再按顺序归并入 Canonical IR 的 `CanonicalMessage::ToolResult`。
2. 在 `gemini::SseEncoder::encode` 中显式保留非空函数名并补全集成单测锁定边界。

### 启示
协议转译不能只看公开文档的“理想角色分布”，必须按真实主流客户端抓取的线上线帧行为做兼容校验，以 Canonical IR 对真实语义归类，而非死卡外层 `role` 标签。

---

## 案例 2 · 大模型工具方言泄漏：单竖线 DeepSeek DSML 的双防线拦截

### 现象
在真实 PR `#31` 执行 `@hoverstare use opencode-ds` 后继续执行 `@hoverstare explain` 时，Actions 运行日志显示 exit `0` 且输出 `✅ explain replied`，但贴到 PR 上的实际评论内容竟是一段裸文本标签：

```text
<｜DSML｜ calls>
<｜DSML｜ invoke name="grep">
...
</｜DSML｜ calls>
```

### 根因
当部分上游 OpenAI 兼容网关偶发未将模型内部的原生工具标记拦截转化成标准 JSON `tool_calls` 时，DeepSeek v4.1 型号直接把单全角竖线带空格格式的标签（`<｜DSML｜ calls>`，U+FF5C 单竖线而非早期双竖线 `｜｜DSML｜｜`，且标签名前多了一个空格）当作纯文本吐在了 `message.content` 中。由于原先 `tools::looks_like_tool_markup` 和 `sanitize::strip_dsml` 都只识别双全角竖线且关闭标签不允许空格，导致标签既逃过了 Agent 循环的“工具方言拒收重试”，又逃过了发表前的文本净化。

### 解法
1. **循环前门拦截（`src/agent/tools.rs` + `src/agent/agent_loop.rs`）**：将判定收口为兼容单/多全角竖线的 `"\u{ff5c}DSML\u{ff5c}"` 与 `"|DSML|"`；同时当工具菜单非空时，给出准确提示引导模型改用结构化工具调用 API 或直接用白话作答。
2. **发表后门净化（`src/sanitize.rs` + `src/mention.rs`）**：重写 `strip_dsml` 解析器以匹配 `1+` 根全角竖线及标志后可选水平空白字符，对未闭合末尾标签自动安全截断，并在 `do_explain` 两条回复出口（评审线程回复 & PR 普通评论）统一经 `model_text` 清洗。

### 启示
外部模型的 `content` 输出永远不可信；任何面向终端用户的回复出口都需要独立于循环之外的出口净化器（Defense in Depth），否则一次上游网关解析瑕疵就会直接把原始 XML/DSML 贴到客户 PR 上。

---

## 案例 3 · 外部 Coding Agent 的零信任沙箱与防注入隔离

### 现象
如果为了图省事，直接 `Command::new("claude")` 继承父进程环境变量去审查一个任意外部 PR，后果会有多严重？外部 PR 完全可以在自己分支里改写 `CLAUDE.md`、`AGENTS.md`、`.claude/settings.json` hook 或 MCP server 配置，让外部 CLI 在执行“只读代码审查”期间读取子进程里的 `GITHUB_TOKEN`、GPG 密钥或真实 LLM API Key 并向外发送！

### 解法
HoverStare 在 `CliBackend` 与 `AgentFactory` 中落地五重纵深隔离：
1. **`env_clear()` 白名单重建**：完全剥离母进程所有凭据环境变量；真 API Key 仅驻留母进程内存中的 Provider 目录，外部子进程拿到的永远是只认本地 `127.0.0.1:0` 的一次性 `hs-relay-*` 会话 Token。
2. **隔离 Home / Config 根**：为每个外部引擎构造临时独立配置根目录并显式禁用项目级外部规则与 Hook（如 `claude --setting-sources "" --strict-mcp-config`、`codex` 独立 `HOME` 且强制禁用 fast mode）。
3. **规则读取锚定 Base 分支**：仓内规则只允许从可信 Base 分支读取。
4. **Fork PR 强制降级门禁**：`allow_fork_external_review = false` 时任何来自外部 Fork 的 PR 在进外部驱动前即被降级至只读 `builtin`。
5. **`HEAD` 不可变守卫**：Develop 回合后校验外部 CLI 是否偷改过分支 `HEAD`，一旦发现即刻阻断推进并留存现场。

---

## 案例 4 · 外部 CLI 跨版本契约漂移：从硬编码旗标到运行时能力探测

### 现象
在 macOS 本机（`opencode 2.3.0`）全部通过的隔离参数 `--standalone --archived --pure`，部署到 GitHub Actions `ubuntu-latest` 拉取到的上游 `opencode 1.19.6` 上立即报 `unknown argument: --standalone` 退出。

### 解法
在 `src/agent/drivers/opencode.rs` 中引入运行时轻量探测 `probe_opencode_run_flags`：在执行任务前调用一次 `opencode run --help`，仅当帮助输出中真实声明了对应旗标才拼装 `--standalone` / `--archived` / `--pure`，同时配置文件切换为同时兼容 `1.x` 与 `2.x` 的通用 `"permission"` 映射表。

### 启示
驱动频繁迭代的第三方 CLI 时，绝不能假设本机开发者安装的版本等于远端 CI 包管理器实时装到的最新版本；按特征/能力探测（Capability Probing）永远比按静态版本号猜测更稳健。

---

## 案例 5 · 异构 Verifier 结构化契约失配

### 现象
切换 `codex` 审查真实 PR 时，前几轮正常产出 JSON 发现，但到单票 `Verifier` 复核环节，模型突然回复一大段流畅的英文确认说明文字而没按 JSON `{ "verdict": "confirmed", ... }` 格式作答，结果本来抓出来的真 Bug 在最后一步因为 JSON 解析失败被 Verifier 当场丢弃（误杀有效发现）。

### 解法
1. 在 `src/pipeline.rs` 的 `verify_finding` 明确附带 `Some(verify_schema())`，让支持 Responses / 结构化输出的驱动在协议层直接约束回包格式；
2. 对 `single_shot` 与各类不严格遵从 Schema 的输出统一增加 `reformat_with_pass` 挽救通路并累加 Token 用量统计。

---

## 案例 6 · GitHub Actions 的双面身份：`hoverstare[bot]` 为何推送仍卡 `action_required`？

### 现象
配置了 GitHub App 后，PR 创建者、评论者与 Git 提交里全都漂亮地写着 `hoverstare[bot]`，甚至同仓之前已经合并过 Bot 的 PR；但只要 Bot 在后续 Develop 回合里推了一个新提交，Actions 页面的 `pull_request` 工作流却依旧弹出黄色横幅 **1 workflow awaiting approval**。

### 根因
GitHub 对工作流首跑门禁同时校验 **PR 作者** 和 **本次推送事件的 Triggering Actor**。在 Actions 环境内部哪怕用 GitHub App Installation Token 执行 `git push`，GitHub 平台记账的 Triggering Actor 依然是 `github-actions[bot]`（而 `github-actions[bot]` 本身永不可能作为人去合并 PR 建立首次信任）；并且 `GITHUB_TOKEN` 或默认 `actions/checkout` 遗留的 `http.https://github.com/.extraheader` 还会干扰 PAT 认证与触发下一轮 CI，而 GPG 签名的验证对象又是提交里的 `committer`（App 账号无法托管个人 GPG 公钥）。

### 解法
建立清晰的三权分立模型（见 [Web IDE 笔记](../web-ide.md)）：
1. **评论 / 开 PR 身份** → 交给 App Installation Token（展示 `hoverstare[bot]`）；
2. **写入 `git push` / 合并 / Resolve** → 关闭 `actions/checkout` 的 `persist-credentials: false` 并清除 `.extraheader`，使用协作者 PAT（`GH_PAT`）；
3. **Committer 与签名** → 配置 `commit_author = "Name <email>"` 与匹配密钥秘密 `HOVERSTARE_GPG_PRIVATE_KEY`（必要时配 `HOVERSTARE_GPG_PASSPHRASE`），让 GitHub 在 Committer 维度稳定给出绿色 `Verified`。
