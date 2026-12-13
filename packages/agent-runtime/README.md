# NextEDA Agent Runtime（`@nexteda/agent-runtime` · L2）

NextEDA v2 的 **L2 AI 硬件研发团队编排运行时**（详见 [docs/架构设计.md](../../docs/架构设计.md) 与 [docs/Agent运行时.md](../../docs/Agent运行时.md)）：

- **多模型直连**：官方 `@anthropic-ai/sdk`、`openai`、`@google/genai` SDK 及自定义 OpenAI 兼容端点，用户自带 API Key；编码与解码已通过 `testcases/t1-model-adapter/check.py verify` 全部 6 组 × 3 厂商离线不变量回归。
- **主程负责制 + 干净上下文独立复核**：`LeadEngineerAgent` 注入 Layer 1 硬件交付 Skills 运行多轮工具循环；`runIndependentReview` 以零共享上下文、可选第二家厂商模型直读原始文件找反例。
- **本机脚本 + 四类副作用闸口**：`execProjectCommand` + `PolicyEngine` 允许项目目录内自由运行分析/复算脚本，强制拦截四类副作用（原生 EDA 写入、联网外发、破坏性删改、登录下单付款）并支持 `untrustedReadonlyMode` 一键收紧。
- **标准 MCP 客户端**：`StdioMcpClient`（基于 `@modelcontextprotocol/sdk`）直连 Rust 宿主 `nexteda-host mcp`。

## 本地验证

```powershell
pnpm install --frozen-lockfile
pnpm -C packages/agent-runtime lint
pnpm -C packages/agent-runtime typecheck
pnpm -C packages/agent-runtime build
pnpm -C packages/agent-runtime test
```
