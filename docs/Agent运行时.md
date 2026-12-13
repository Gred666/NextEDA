# TS / Node Agent 编排运行时（`packages/agent-runtime`）

> 对应 [NextEDA v2 架构设计](架构设计.md) L2：多模型直连、主程负责制与干净上下文独立复核、项目目录本机脚本执行 + 四类副作用闸口、标准 MCP 客户端。

## 调研

2026-12-14 在 Windows x64、Node `24.10.0`、pnpm `10.30.3`、TypeScript `7.0.2` 下核对候选依赖的版本、许可证与能力边界（核心许可证为 Apache-2.0）：

| 能力 | 候选 | 实装版本 | 许可证 | 结论与理由 |
| --- | --- | --- | --- | --- |
| Anthropic 接入 | [`@anthropic-ai/sdk`](https://github.com/anthropics/anthropic-sdk-typescript) | `1.20.0` | Apache-2.0 | **采用**：官方 SDK，原生支持 Messages API、`thinking: { type: "adaptive" }`、`redacted_thinking` 与 `output_config.effort` |
| OpenAI / 自定义兼容端点 | [`openai`](https://github.com/openai/openai-node) | `7.74.0` | Apache-2.0 | **采用**：官方 SDK，直接走 Responses API（`store: false`、`reasoning.encrypted_content`），且可通过 `baseURL` 接入第三方 OpenAI 兼容端点 |
| Gemini 接入 | [`@google/genai`](https://github.com/googleapis/js-genai) | `3.9.0` | Apache-2.0 | **采用**：Google 官方新一代 SDK，直接支持 `generateContent`、`thinkingConfig.thinkingLevel` 与 part 级 `thoughtSignature` |
| 标准 MCP 客户端 | [`@modelcontextprotocol/sdk`](https://github.com/modelcontextprotocol/typescript-sdk) | `1.32.2` | MIT | **采用**：官方 TypeScript MCP SDK，`Client` + `StdioClientTransport` 直接对接 Rust 宿主 `nexteda-host mcp` |
| 统一模型封装框架（Vercel AI SDK / LangChain） | — | — | Apache-2.0 | **不采用**：在多厂商思考签名回放（Anthropic `redacted_thinking`、OpenAI `encrypted_content`、Gemini part 级 `thoughtSignature` 与跨厂商占位签名）上容易隐藏或改写字段；改由官方 SDK + 经 T1 校验器验证的薄编解码层直通，既不锁死新模型特性又能 100% 通过不变量回归 |

## 模块结构

- `src/models/types.ts` 与 `src/models/codec.ts`：中立多轮对话格式与三家（Anthropic / OpenAI / Gemini）请求编码及响应解码，严格守住 T1 全部不变量（C1–C6、A1–A3、O1–O3、G1–G3），跨厂商切换时丢弃别家思考产物并为 Gemini 首个非本家 `functionCall` 补 `skip_thought_signature_validator`。
- `src/models/client.ts`：`OfficialSdkTransport`，用户自带 API Key 直连三家官方 SDK 及自定义 OpenAI 兼容端点。
- `src/policy.ts` 与 `src/exec.ts`：项目目录本机命令执行器（校验工作目录不逃逸出项目根、限超时与输出字节）+ 四类副作用强制决策取舍卡闸口（`native_eda_write`、`external_network_upload`、`destructive_file_op`、`account_order_payment`）+ 「只读/不可信工程模式」一键封锁开关。
- `src/mcp-client.ts`：`StdioMcpClient`，通过标准 MCP stdio 对接 `nexteda-host`。
- `src/agent.ts`：`LeadEngineerAgent`（主程多轮工具循环、注入 Layer 1 Skill、输出事件流）与 `runIndependentReview`（零主程对话历史、干净上下文、可选第二家厂商模型直读原始文件找反例）。

## 验证命令与已/未验证边界

```powershell
pnpm install --frozen-lockfile
pnpm -C packages/agent-runtime lint
pnpm -C packages/agent-runtime typecheck
pnpm -C packages/agent-runtime build
pnpm -C packages/agent-runtime test
```

- **已验证（离线与真实进程）**：
  - `tests/t1-adapter.test.ts` 对 `testcases/t1-model-adapter/cases/T1-*.json` 全部 6 组用例 × 3 家厂商调用 `encodeProviderRequest` 与 `decodeProviderResponse`，并直接拉起 `python -I testcases/t1-model-adapter/check.py verify` 全部 0 处违反。
  - `tests/policy-exec-agent.test.ts` 验证四类副作用分类与审批拦截、不可信只读模式封锁、工作目录越界拒绝、真实本机子进程执行、主程多轮工具循环以及独立复核上下文隔离。
  - `tests/mcp-client.test.ts` 拉起真实 Node MCP stdio 子进程验证 `StdioMcpClient` 跨进程 `listTools` / `callTool` / `listResources` / `readResource` 与干净关闭。
- **未验证**：
  - 真实 API Key 在线调用 Anthropic / OpenAI / Gemini 线上的思考续接与缓存命中（需由用户提供真实密钥并在后续实跑留证）。
  - 与 Rust `nexteda-host` 二进制的跨语言联调（待 PR #222 合入主干后补充端到端联调用例）。
