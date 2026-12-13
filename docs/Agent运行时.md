# TS / Node Agent 编排运行时（`packages/agent-runtime`）

> 对应 [NextEDA v2 架构设计](架构设计.md) L2：多模型直连、声明式自定义 Provider 与角色路由、主程负责制与干净上下文独立复核、项目目录本机脚本执行 + 四类副作用闸口、标准 MCP 客户端。

## 调研

### 1. 官方 SDK 选型（2026-12-14，Windows x64 / Node `24.10.0` / pnpm `10.30.3` / TS `7.0.2`）

| 能力 | 候选 | 实装版本 | 许可证 | 结论与理由 |
| --- | --- | --- | --- | --- |
| Anthropic 线路 | [`@anthropic-ai/sdk`](https://github.com/anthropics/anthropic-sdk-typescript) | `1.20.0` | Apache-2.0 | **采用**：原生支持 Messages API、`thinking: { type: "adaptive" }`、`redacted_thinking`、`output_config.effort`，以及 DeepSeek / Qwen / Kimi / MiniMax / Magpie 的 Anthropic 兼容端点 |
| OpenAI 两条线路（Responses + Chat Completions） | [`openai`](https://github.com/openai/openai-node) | `7.74.0` | Apache-2.0 | **采用**：官方 SDK 同时覆盖 OpenAI Responses（`store: false`、`reasoning.encrypted_content`）与 OpenAI Chat Completions（DeepSeek / Qwen / Kimi / MiniMax / Magpie / OrcaRouter / OpenRouter / Ollama 的 `reasoning_content` 往返） |
| Gemini 线路 | [`@google/genai`](https://github.com/googleapis/js-genai) | `3.9.0` | Apache-2.0 | **采用**：Google 官方新一代 SDK，直接支持 `generateContent`、`thinkingConfig.thinkingLevel`、part 级 `thoughtSignature` 与自定义 `httpOptions.baseUrl` |
| 标准 MCP 客户端 | [`@modelcontextprotocol/sdk`](https://github.com/modelcontextprotocol/typescript-sdk) | `1.32.2` | MIT | **采用**：官方 TypeScript MCP SDK，`Client` + `StdioClientTransport` 直接对接 Rust 宿主 `nexteda-host mcp` |
| 统一模型封装框架（Vercel AI SDK / LangChain） | — | — | Apache-2.0 | **不采用**：在多厂商思考签名回放（Anthropic `redacted_thinking`、OpenAI `encrypted_content`、Gemini part 级 `thoughtSignature`、Chat Completions `reasoning_content` 与跨厂商剥离）上容易隐藏或改写字段；由官方 SDK + 经 T1 校验器验证的薄编解码层直通，既不锁死新模型又能守住不变量 |

### 2. 多厂商自定义与模型路由调研（横向对照 10 家开源方案）

2026-12-14 调研 **Pi（`pi-ai` / `pi-coding-agent`）、OpenCode、Cline / Roo Code、Cherry Studio、OpenClaw、Claude Code Router（CCR v3）、Orca / OrcaRouter（含 Lite）、Bifrost / LiteLLM / OpenRouter、Magpie（`yetone/magpie`）、T3 Code（`pingdotgg/t3code`）**，总结 4 类主流路由模式并落地最适合 NextEDA 的极简组合：

| 借鉴来源 | 采纳做法 | 明确不照搬的部分与理由 |
| --- | --- | --- |
| **Pi + OpenCode** | **线路协议与厂商解耦**：底层只维护 4 条线路协议（`anthropic-messages`、`openai-responses`、`openai-chat-completions`、`gemini-generate-content`），厂商、端点、自定义头、`compat` 开关全部声明式配置，支持 `$ENV_VAR` 与 `GET {baseUrl}/models` 动态发现模型 | 不引入重型插件包管理器来托管模型适配 |
| **Cherry Studio + OpenClaw** | **两级故障恢复**：先在同一 Provider 多个 `apiKeys` 间轮询，再沿有序 `fallbacks` 回退；严格区分 429 / 5xx / 超时才回退，400 / 401 / 403 / 422 立即停止不烧链；跨厂商自动剥离别家思考块 | 不把 API Key 明文写死在代码里 |
| **Roo Code + CCR + OpenClaw** | **按硬件研发角色显式路由**：`lead`（主程）、`reviewer`（独立复核，同厂时暴露告警提示换异厂）、`longContext`（超字符阈值切长窗）、`utility`（轻量非关键任务） | 不允许把硬件主程静默降级成 `utility` 弱模型 |
| **Magpie / OrcaRouter / LiteLLM / T3 Code** | 通过内置预设与 `allowEmptyKey` + 自定义 `baseUrl` / `headers` **直接兼容**本机或云端网关（`magpie` `127.0.0.1:3425`、`orcarouter`、`openrouter`、`ollama` 及任意企业中转） | 不自研网页订阅抓包代理，不做硬件关键环节的黑盒自动省钱降级（预算控制走用量统计 + 用户决策卡） |

## 模块结构

- `src/models/types.ts` 与 `src/models/codec.ts`：中立多轮对话格式与 **4 条线路协议**（Anthropic Messages、OpenAI Responses、OpenAI Chat Completions 含 `reasoning_content` 回放与 `extraBody`、Gemini `generateContent`），守住 T1 全部不变量（C1–C6、A1–A3、O1–O3、G1–G3）及跨厂商思考块隔离。
- `src/models/registry.ts`：`ProviderRegistry` 与 15 组内置预设（`anthropic`、`openai`、`gemini`、`deepseek` / `deepseek-anthropic`、`qwen` / `qwen-anthropic`、`kimi` / `kimi-anthropic`、`minimax` / `minimax-anthropic`、`magpie`、`orcarouter`、`openrouter`、`ollama`），支持用户注册任意自定义 Provider、`$ENV_VAR` 展开、多 Key 轮询、本地网关免密占位及 `GET {baseUrl}/models` 自动拉取。
- `src/models/router.ts`：`ModelRouter`，按角色（`lead` / `reviewer` / `longContext` / `utility`）分流并执行「同厂商多 Key 轮询 → 有序回退链」两级容错。
- `src/models/client.ts`：`OfficialSdkTransport`，按 `wireApi` 直连官方 SDK。
- `src/policy.ts` 与 `src/exec.ts`：项目目录本机命令执行器（路径防逃逸、超时与输出上限）+ 四类副作用强制决策卡闸口 + 「只读/不可信工程模式」开关。
- `src/mcp-client.ts`：`StdioMcpClient`，通过标准 MCP stdio 对接 `nexteda-host`。
- `src/agent.ts`：`LeadEngineerAgent` 与零共享上下文的 `runIndependentReview`。

## 验证命令与已/未验证边界

```powershell
pnpm install --frozen-lockfile
pnpm -C packages/agent-runtime lint
pnpm -C packages/agent-runtime typecheck
pnpm -C packages/agent-runtime build
pnpm -C packages/agent-runtime test
```

- **已验证（离线与真实本地进程/HTTP）**：
  - `tests/t1-adapter.test.ts`：`testcases/t1-model-adapter/cases/T1-*.json` 全部 6 组用例 × 3 厂商 42 份出站请求与响应解码经 `python -I testcases/t1-model-adapter/check.py verify` 全部 0 处违反。
  - `tests/providers-routing.test.ts`：覆盖全部内置预设（DeepSeek / Qwen / Kimi / MiniMax / Magpie / OrcaRouter / OpenRouter / Ollama）与自定义 Provider 注册、`reasoning_content` 同厂商回放与跨厂商剥离、真实本地 HTTP `/v1/models` 动态发现与 `/v1/chat/completions` 端到端往返、多 Key 轮询与 429 回退、400 硬错立即停止、以及角色路由与同厂复核告警。
  - `tests/policy-exec-agent.test.ts`：四类副作用分类与审批拦截、不可信只读模式封锁、工作目录越界拒绝、真实本机子进程执行、主程多轮工具循环与独立复核上下文隔离。
  - `tests/mcp-client.test.ts`：真实 Node MCP stdio 子进程跨进程 `listTools` / `callTool` / `listResources` / `readResource` 与干净关闭。
- **未验证**：
  - 真实云端 API Key（Anthropic / OpenAI / Gemini / DeepSeek / Qwen / Kimi / MiniMax）或本机真实运行的 Magpie 实例的在线联调（待提供真实密钥或本地网关后实测留证）。
  - 与 Rust `nexteda-host` 二进制合并入主干后的 CI 自动化跨语言联调用例。
