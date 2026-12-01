# HoverStare 完全使用指南

> **会读你整个仓库的 AI 代码审查官，与驻扎在 Issue 和 PR 里的全自动开发搭档。**

本手册按“从认识模型 → 日常速查 → 完整参考字典 → 核心机制深解 → In Action 实战 → 经典案例 → 团队配方与排障”七层递进结构编写，既可直接作为入门读本顺序阅读，也可当作资深维护者的案头参考手册随时检索。

- **项目主页与交互体验**：[https://liuchong.org/hoverstare/](https://liuchong.org/hoverstare/)（[浏览器内交互指南](../pages/guide.html)）
- **仓库首页**：[README](../../README.md) · [简体中文 README](../readme/README.zh-CN.md)
- **底层设计契约**：[架构设计](../DESIGN.md) · [威胁模型与信任边界](../threat-model.md) · [规格索引](../../specs/0018-index.md)

---

## 全书目录

| 章节 | 标题 | 你将掌握 |
|---|---|---|
| [第 1 章](01-introduction.md) | **认识 HoverStare：仓库感知审查与对话式开发** | Diff-only 工具为何误报高；只读调查工具集、多路投票、指纹追踪、六大引擎与两分钟极速接入 |
| [第 2 章](02-common-commands.md) | **高频常用命令速查** | 覆盖日常 80% 场景的 PR/Issue `@hoverstare` 评论指令与本地 CLI 命令模板 |
| [第 3 章](03-command-and-config-reference.md) | **完整命令与配置参考手册** | 全部子命令开关、`.github/hoverstare.toml` 全字段、九大内置 Preset、全量环境变量、`action.yml` 与退出码契约 |
| [第 4 章](04-features-deep-dive.md) | **核心功能逐项深解** | 文件分组与语言规则包、多路投票与 Verifier、三层动态路由、Loopback 四协议中转、`env_clear()` 零信任隔离、跨引擎会话 `SessionHub` |
| [第 5 章](05-in-action.md) | **HoverStare in Action：端到端实战演练** | 五场真实完整工作流：PR 审查修复闭环、多 Provider 热切换容灾、6 引擎混用与异构投票、Issue→PR→Merge 全流程、超时断点续接与会话迁移 |
| [第 6 章](06-case-studies.md) | **经典技术案例剖析** | 六个真实工程难题复盘：跨协议角色与 SSE 桥接、单竖线 DSML 方言泄漏防线、外部 CLI 零信任隔离、跨版本 CLI 旗标漂移、异构 Verifier 契约对齐、GitHub Actions 身份门禁 |
| [第 7 章](07-scenarios-and-troubleshooting.md) | **常见场景配方与排障手册** | 五套开箱即用团队配置模板 + 十四项高频故障“症状 → 根因 → 排查 → 修复”诊断矩阵 |

---

## 推荐阅读路线

1. **第一次接入（10 分钟）**：顺序阅读 [第 1 章](01-introduction.md) → [第 2 章](02-common-commands.md)，完成首个仓库的 Workflow 接入与 PR 自动审查。
2. **团队工程负责人（30 分钟）**：精读 [第 3 章](03-command-and-config-reference.md) 配置全表与 [第 7 章](07-scenarios-and-troubleshooting.md) 团队配方，配置多 Provider 主备容灾、细粒度权限与 GPG 签名。
3. **多引擎架构师 / 自托管运维（完整阅读）**：深入 [第 4 章](04-features-deep-dive.md)、[第 5 章](05-in-action.md) 与 [第 6 章](06-case-studies.md)，掌握 Loopback 协议中转、`SessionHub` 跨引擎上下文接力以及 [自部署 `hoverstare serve`](../deploy.md)。
