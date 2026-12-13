# NextEDA Agent Runtime（L2 · TS / Node）

本目录承载 NextEDA v2 的 **L2 AI 硬件研发团队编排运行时**（详见 [docs/架构设计.md](../../docs/架构设计.md)）：

- **多模型直连**：采用 Anthropic（Claude）、OpenAI、Google（Gemini）官方 TypeScript SDK 与自定义兼容端点，用户自带 API Key。
- **主程负责制 + 按需独立复核**：默认一位项目主程扛全程，加载 Layer 1 硬件工程 Skills；高风险或可并行查证时自主拉起干净上下文的独立子 Agent（可选第二家厂商模型）直读原生文件挑错。
- **本机脚本执行 + 四类副作用闸口**：项目目录内高自由度执行 Python/命令复算；凡修改原生 EDA 工程、联网外发、破坏性删改、下单付款强制交由桌面决策取舍卡审批。
- **标准 MCP 客户端**：经统一 MCP 网关连接 Rust 薄工程宿主（`crates/nexteda-host`）。

> 当前状态：v2 骨架目录（尚未接入 npm 依赖与真实模型调用，将在垂直切片 1 中实现）。
