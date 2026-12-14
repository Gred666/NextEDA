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
| **Roo Code + CCR + OpenClaw** | **按任意角色/场景名覆写路由**：`default`（主力默认）+ `overrides: Record<string, RouteTarget>`（按角色名或场景名按需覆写，未配自动继承 `default`）+ 可选 `longContext` 阈值路由 | 不在代码里写死 4 个固定角色枚举，也不把硬件主程静默降级成弱模型 |
| **Magpie / OrcaRouter / LiteLLM / T3 Code** | 通过内置预设与 `allowEmptyKey` + 自定义 `baseUrl` / `headers` **直接兼容**本机或云端网关（`magpie` `127.0.0.1:3425`、`orcarouter`、`openrouter`、`ollama` 及任意企业中转） | 不自研网页订阅抓包代理，不做硬件关键环节的黑盒自动省钱降级（预算控制走用量统计 + 用户决策卡） |

### 3. 开放角色与子 Agent 调研（Claude Code / OpenCode v2 / Codex CLI / Anthropic 多 Agent 实践）

2026-12-14 对照 4 家一线架构结论：

- **Claude Code（`.claude/agents/*.md`）**：纯 Markdown + YAML Frontmatter 声明任意自定义子 Agent（`name`、`description`、`model`、`tools` / `disallowedTools`、`skills`、`maxTurns`），空白上下文单向阀（只把精简结论回传主程），覆盖优先级 `项目 > 用户 > 插件`。
- **OpenCode v2（`.opencode/agents/*.md`）**：`mode: primary | subagent`、内联模型规格 `provider/model#effort`、子目录自动命名空间及细粒度权限收敛。
- **OpenAI Codex CLI（`config.toml` + `agents/*.toml`）**：极简内置默认角色可全量覆写，强制 `max_depth = 1` 防子 Agent 套娃递归，按角色设置 `sandbox_mode = "read-only"`。
- **Anthropic 多 Agent 实践**：默认单主循环 + 按需 Skills；明确避免写死固定部门人设树，仅在「上下文隔离压缩」和「独立盲审 / 并行核查」时派发自包含 brief 的一次性子 Agent。

据此，`packages/agent-runtime` 采用**零硬编码角色枚举**设计：内置仅留 2 个可覆写保底（`lead`、`reviewer`），支持从 `Layer 1 pack` → `用户全局目录` → `项目目录` 三层加载任意 Markdown 角色定义并由 `runSubAgent` 强制空白上下文、只读收敛与 `maxDepth = 1`。

## 模块结构

- `src/models/types.ts` 与 `src/models/codec.ts`：中立多轮对话格式、`ToolAnnotations` 与 **4 条线路协议**（Anthropic Messages、OpenAI Responses、OpenAI Chat Completions 含 `reasoning_content` 回放与 `extraBody`、Gemini `generateContent`），守住 T1 全部不变量（C1–C6、A1–A3、O1–O3、G1–G3）、空工具列表省略、匿名 Gemini 调用 ID 兜底及跨厂商思考块隔离。
- `src/models/registry.ts`：`ProviderRegistry` 与 15 组内置预设（`anthropic`、`openai`、`gemini`、`deepseek` / `deepseek-anthropic`、`qwen` / `qwen-anthropic`、`kimi` / `kimi-anthropic`、`minimax` / `minimax-anthropic`、`magpie`、`orcarouter`、`openrouter`、`ollama`），支持用户注册任意自定义 Provider、`$ENV_VAR` 展开、多 Key 轮询、本地网关免密占位及 `GET {baseUrl}/models` 自动拉取。
- `src/models/router.ts`：`ModelRouter`，开放 `default` + `overrides: Record<string, RouteTarget>` + `parseModelSpec("provider/model#effort")` 路由，执行「同厂商多 Key 轮询 → 有序回退链」两级容错且严格隔离跨厂商凭据/端点/头，多模态上下文长度按块估算不误算 base64 图片。
- `src/profiles.ts`：`AgentProfileRegistry` 与 Markdown/YAML Frontmatter 解析器（兼容 EOF 结束符，拒绝符号链接/Junction 逃逸），按 `project > user > pack > builtin` 发现任意自定义角色。
- `src/models/client.ts`：`OfficialSdkTransport`，按 `wireApi` 直连官方 SDK 并做有界客户端缓存复用 HTTP 连接。
- `src/policy.ts` 与 `src/exec.ts`：项目目录本机命令执行器（路径防逃逸结构化拦截、UTF-8 码点边界字节上限、超时整棵进程树清理）+ 四类副作用强制决策卡闸口（基于 MCP `ToolAnnotations` 与引号感知命令分类）+ 「只读/不可信工程模式」开关。
- `src/mcp-client.ts`：`StdioMcpClient`，通过标准 MCP stdio 对接 `nexteda-host` 并透传工具 `annotations`。
- `src/agent.ts`：`LeadEngineerAgent`（接入 `ModelRouter`、强制执行 `disallowedTools`、支持 `resolveSkill` 加载角色技能与失败回滚/异常兜底、通过 `delegate_subagent` 动态委派任意自定义子 Agent）、通用空白上下文执行器 `runSubAgent`（含 `maxDepth`、只读收敛与单向阀）及保底包装 `runIndependentReview`。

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
  - `tests/providers-routing.test.ts`：覆盖全部内置预设与自定义 Provider 注册、`reasoning_content` 同厂商回放与跨厂商剥离、空工具省略与匿名 Gemini 调用 ID 兜底、4 条官方 SDK 线路（Anthropic Messages / OpenAI Responses / OpenAI Chat Completions / Gemini `generateContent`）真实本地 HTTP 端到端往返、多 Key 轮询与 429 回退（不泄露主厂凭据）、400 硬错立即停止、以及角色路由与多模态长度估算。
  - `tests/profiles-subagent.test.ts`：Markdown 角色解析（含 EOF `---` 与符号链接/Junction 拒绝）、跨厂商委派凭据隔离、主程接入 `ModelRouter` 容错与 `disallowedTools` 拦截、`skills` 技能加载、空白上下文与 `maxDepth` 防递归。
  - `tests/policy-exec-agent.test.ts`：四类副作用分类与审批拦截（含单文件删除、重定向、内联联网且不误伤 `git checkout` / 引号内比较）、MCP `ToolAnnotations` 驱动的只读/破坏性/联网门禁、UTF-8 字节上限与超时进程树清理、首步失败历史回滚与工具异常安全转 `tool_result`、主程多轮工具循环与独立复核上下文隔离。
  - `tests/mcp-client.test.ts`：真实 Node MCP stdio 子进程跨进程 `listTools`（含 `annotations`）/ `callTool` / `listResources` / `readResource` 与干净关闭；另已本机实测直连 Rust `nexteda-host` 二进制完成 10 工具与 `ToolAnnotations` 策略联调（详见 `docs/REVIEWS/2026-12-14-agent-runtime.md`）。
- **未验证**：
  - 真实云端 API Key（Anthropic / OpenAI / Gemini / DeepSeek / Qwen / Kimi / MiniMax）或本机真实运行的 Magpie 实例的在线联调（待提供真实密钥或本地网关后实测留证）。
  - 与 Rust `nexteda-host` 二进制合并入主干后的 CI 自动化跨语言联调用例。
