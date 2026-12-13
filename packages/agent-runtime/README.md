# NextEDA Agent Runtime（`@nexteda/agent-runtime` · L2）

NextEDA v2 的 **L2 AI 硬件研发团队编排运行时**（详见 [docs/架构设计.md](../../docs/架构设计.md) 与 [docs/Agent运行时.md](../../docs/Agent运行时.md)）：

- **4 条官方线路协议 + 声明式自定义 Provider**：覆盖 `anthropic-messages`、`openai-responses`、`openai-chat-completions`（含 `reasoning_content` 回放与 `enable_thinking` 等兼容参数）、`gemini-generate-content`（支持自定义 `baseUrl`）；内置 Anthropic / OpenAI / Gemini / DeepSeek / Qwen / Kimi / MiniMax / Magpie / OrcaRouter / OpenRouter / Ollama 预设，并支持用户注册任意自定义中转或网关及 `GET /models` 动态发现。
- **T1 离线不变量全过**：Anthropic / OpenAI / Gemini 三家编码与解码已通过 `testcases/t1-model-adapter/check.py verify` 全部 6 组 × 3 厂商（42 份请求 + 42 份解码 0 处违反）。
- **角色路由与两级容错**：`ModelRouter` 支持 `lead` / `reviewer` / `longContext` / `utility` 分流、同厂商多 Key 轮询与 429/5xx 有序回退（400 硬错立即停止，绝不静默将主程降级为弱模型）。
- **主程负责制 + 独立复核 + 四类副作用闸口**：`LeadEngineerAgent`、`runIndependentReview`、`execProjectCommand` + `PolicyEngine` 与 `StdioMcpClient`（`@modelcontextprotocol/sdk`）。

## 本地验证

```powershell
pnpm install --frozen-lockfile
pnpm -C packages/agent-runtime lint
pnpm -C packages/agent-runtime typecheck
pnpm -C packages/agent-runtime build
pnpm -C packages/agent-runtime test
```
