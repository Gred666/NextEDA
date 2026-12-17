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

### 4. 核心可靠性、成本与会话持久化调研（2026-12-14 深度重审 E7 / E8）

| 能力 | 候选 / 文献依据 | 实测对比 | 结论 |
| --- | --- | --- | --- |
| 运行时底座 | `@mariozechner/pi-ai + pi-agent-core 0.73.1`（MIT） vs `@anthropic-ai/claude-agent-sdk` vs 自研薄底座 | 实装 `pi-ai + pi-agent-core` 共 `128 包 / 85.8 MiB`（不含 MCP SDK，锁旧版官方 SDK 且引入 AWS Bedrock / Mistral，不含 JSONL 会话与压缩）；`claude-agent-sdk` 为专有协议；我方薄自研 `140 包 / 91.8 MiB`（含最新官方 SDK + MCP SDK + T1 42/42 全过） | **保留薄自研底座**，直接补齐 `usage` / Prompt Cache / 流式 / `AbortSignal` / Doom-Loop / 会话与压缩 |
| 跨天会话存储 | 追加式 `.nexteda/sessions/<id>.jsonl` vs `node:sqlite` | Node `24.10.0` 同机实测 500 轮（`454 KiB`）JSONL 全量重载仅 **`2.10 ms`**，零外部依赖、零警告；`node:sqlite` 会触发 `ExperimentalWarning` | **采用追加式 JSONL**（防符号链接与路径穿越，只读模式下严禁落盘） |
| 提示缓存与上下文压缩 | Anthropic [*Effective Context Engineering*](https://www.anthropic.com/engineering/effective-context-engineering) | 此前 Anthropic 请求含 `0` 个 `cache_control` 断点（长对话冷缓存单次可达 10× 成本）、4 家解码器全部丢弃 `usage`、Doom-Loop 空转耗尽 12/12 步 | **采用**：① 4 家全量保留 `usage`；② `promptCache: true` 时在 `system` / 末尾 `tool` / 末尾用户消息打 `ephemeral` 断点（默认关，零破坏 T1）；③ 两阶段压缩（Tool-Result Clearing + 摘要 Compaction，严守 C1 配对）；④ 连续 3 次同参同错 Doom-Loop 熔断 |
| 本机命令安全边界 | Claude Code `sandbox-runtime` / Codex CLI / E7 对抗复现 | E7 实测 8 条单行绕过正则（`iwr`/`irm`/`ri`/`sc`/`pathlib.unlink`/`http.client`/`fs.writeFileSync`）与 1 条引号内误报（`print('check payment rail')`） | **诚实定性**：正则仅作受信任仓库下的防误触护栏（修掉引号误报并补常见别名），绝不冒充安全边界；不可信/只读模式直接从工具列表移除 `exec_project_command`；执行前联动查询宿主 `workspace_status`，`user_editing` / `readonly` 直接拦截；Windows 侧纯 Node 暂以 `AbortSignal` + 等待 `taskkill /t /f` 回收进程树（Win32 Job Object 需原生 FFI，留待 Rust 宿主层按需承载） |

### 5. 角色文件 Frontmatter 解析（2026-12-15 审查补充）

| 候选 | 版本 / 许可证 | 实测 | 结论 |
| --- | --- | --- | --- |
| 手写逐行解析（初版） | — | `readOnly: true # must never write` 解析成 `readOnly=false`，子 Agent 因此拿到本机 shell 与可写宿主工具；`description: >` 多行块解析成字面量 `">"`，块内的 `Use when:` 被当成新键 | 不采用 |
| [`yaml`](https://github.com/eemeli/yaml) | `2.9.1`，ISC，零运行时依赖，2026-09 仍在发版 | 上述两例分别得到 `true` 与折叠后的整句；Claude Code / OpenCode 的角色文件本身就是标准 YAML | **采用**；Frontmatter 不是 YAML 映射或语法错误时，抛出带角色名的错误，不静默丢字段 |

## 模块结构

- `src/models/types.ts` 与 `src/models/codec.ts`：中立多轮对话格式、`TokenUsage`、`StreamDelta`、`ToolAnnotations` 与 **4 条线路协议**（Anthropic Messages 含可选 `promptCache` 断点、OpenAI Responses、OpenAI Chat Completions 含 `reasoning_content` 回放与 `extraBody`、Gemini `generateContent`），4 家解码器完整提取 `usage` / `usageMetadata` 并归一口径（`inputTokens` 为全部提示 token，含缓存读写；`outputTokens` 为全部生成 token，含推理；Anthropic 的 `input_tokens` 只算最后一个缓存断点之后的部分，Gemini 的 `thoughtsTokenCount`、`toolUsePromptTokenCount` 与提示、候选分开报，解码时相加），并守住 T1 全部不变量。
- `src/models/registry.ts`：`ProviderRegistry` 与 15 组内置预设，支持任意自定义 Provider、`$ENV_VAR` 展开、多 Key 轮询、本地网关免密占位及 `GET {baseUrl}/models` 自动拉取。
- `src/models/router.ts`：`ModelRouter`，开放 `default` + `overrides` + `parseModelSpec("provider/model#effort")` 路由，执行「同厂商多 Key 轮询 → 有序回退链」两级容错（遇到 `AbortError` 立即停止不烧链；流式已有增量推给调用方后不再换 Key 或回退，避免同一回复出现两遍），严格隔离跨厂商凭据/端点/头，多模态长度按块估算。
- `src/profiles.ts`：`AgentProfileRegistry` 与 Markdown/YAML Frontmatter 解析器，按 `project > user > pack > builtin` 发现任意自定义角色。
- `src/models/client.ts`：`OfficialSdkTransport`，按 `wireApi` 直连 4 条官方 SDK，完整支持原生 SSE 流式（`onDelta`）与 `AbortSignal` 取消。
- `src/session.ts`：`JsonlSessionStore`（追加式 `.nexteda/sessions/<id>.jsonl`，500 轮重载 `< 5 ms`；追加中途崩溃留下的未换行末行在读取时跳过，本实例第一次追加前截掉（完整记录只补换行），文件中间的坏行仍报错）与两阶段上下文压缩 `compactHistory`（Tool-Result Clearing + Summary Compaction）。
- `src/policy.ts` 与 `src/exec.ts`：项目目录本机命令执行器（路径防逃逸、UTF-8 边界字节上限、`AbortSignal` 与超时等待进程树回收；子进程设 `PYTHONIOENCODING=utf-8`，Windows 上输出不是合法 UTF-8 时按 `chcp` 报告的控制台代码页解码，中文系统下 `dir`、`echo`、PowerShell 输出不再乱码）+ 四类副作用护栏（诚实定位为防误触护栏，去引号防误报）+ 只读/不可信模式彻底停用本机 shell。
- `src/mcp-client.ts`：`StdioMcpClient`，通过标准 MCP stdio 对接 `nexteda-host` 并透传工具 `annotations`。传入 `onResourceUpdated` 时，`subscribeResource(uri)` / `unsubscribeResource(uri)`（`resources/subscribe`）订阅的资源变化会回调该函数（只带 URI，内容要再 `readResource`；本机实测直连真实宿主：建副本后收到 `nexteda://workspace/state` 的更新）。传入 `onConfirmationRequest` 时声明 elicitation（form）能力，宿主发来的确认（只认单个布尔字段 `approve` 的表单，URL 模式和其它表单一律 decline）交给该回调，通常接 `PolicyEngine.confirmHostRequest`，即现有决策卡；回调的第二个参数 `context.signal` 在宿主撤回问题时（它等人的时间到了、发问的调用被取消、连接断开）中止，`confirmHostRequest(request, { signal })` 再原样交给审批回调（`ApprovalHandler` 的可选第二参数），界面据此把卡标成失效；SDK 自带的取消处理会跳过请求编号 0（宿主一次会话里的第一个问题正是 0），所以客户端自己按请求编号记着每个没答完的问题；确认文字是宿主按真实改动生成的，只给人看，不回传模型。工具 `_meta` 带 `io.nexteda/humanConfirmation: "elicitation"` 且本客户端能答时，`hostConfirmsCall` 为真：这类调用的请求超时放宽到 15 分钟（宿主等人 10 分钟，SDK 默认 60 s 会在决策卡还开着时就取消），`AbortSignal` 透传给 SDK，取消时宿主收到 `notifications/cancelled` 不写（见 [#243](https://github.com/Gred666/NextEDA/issues/243)）。宿主现在对转正、收回交接权、钉住工具三项都自己问人；连的宿主不支持时，`PolicyEngine` 仍把 `workspace_reclaim_from_user` 和转正一样按 `native_eda_write` 拦下要审批（收回后 Agent 可覆盖用户手改）。
- `src/agent.ts`：`LeadEngineerAgent`（接入 `ModelRouter`、累计 `TokenUsage`、流式与 `AbortSignal` 取消且保持 C1 配对、Doom-Loop 熔断、JSONL 跨天会话与自动压缩、只读模式隐藏 shell、执行前查询宿主球权：只有宿主明确报告 `host_controlled` 才放行脚本，`workspace_status` 报错、抛异常或缺 `handoverMode` 一律拦截、动态委派子 Agent，子 Agent 的 token 用量计入主程累计与会话记录；宿主工具的审批卡带上调用参数；宿主自己经 elicitation 问人的工具（`hostConfirmsCall`）不再弹运行时自己的卡，避免一次决定问两遍，只读模式仍照常拦截）与通用空白上下文执行器 `runSubAgent`。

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
  - `tests/policy-exec-agent.test.ts`：四类副作用分类与审批拦截（含单文件删除、重定向、内联联网且不误伤 `git checkout` / 引号内比较）、MCP `ToolAnnotations` 驱动的只读/破坏性/联网门禁、UTF-8 字节上限与超时进程树清理、首步失败历史回滚与工具异常安全转 `tool_result`、主程多轮工具循环与独立复核上下文隔离、宿主自行确认的工具不重复弹卡（只读模式仍拦截）。
  - `tests/mcp-client.test.ts`：真实 Node MCP stdio 子进程跨进程 `listTools`（含 `annotations`）/ `callTool` / `listResources` / `readResource` 与干净关闭；宿主确认（elicitation）经 `PolicyEngine.confirmHostRequest` 进决策卡、拒绝不写、不传回调时不声明能力且服务端失败关闭、`AbortSignal` 与确认超时都让服务端收到取消；另已本机实测 `StdioMcpClient` 直连真实 `nexteda-host` 转正：同意写入、人审期间调包被拒、拒绝不写，决策卡只弹一次；收回交接权、首次钉住工具同样同意后成功、各弹一张卡；另已本机实测直连 Rust `nexteda-host` 二进制完成 10 工具与 `ToolAnnotations` 策略联调（详见 `docs/REVIEWS/2026-12-14-agent-runtime.md`）。
  - `tests/reliability-streaming-sessions.test.ts`：覆盖 4 厂商 `usage` 解码（含 0 值/缺字段/非法值边界）、Anthropic 可选 Prompt Cache 断点（含空 `system`/空文本尾块保护）、全部 4 条官方 SDK（Anthropic Messages / OpenAI Responses / Chat Completions / Gemini）真实本地 HTTP SSE 流式往返与流式中途 `AbortSignal` 取消（含 `response.failed`、省略 `index` 的 `tool_calls` 分片、Gemini `thought` 隔离与 `thoughtSignature`）、`AbortSignal` 取消不触发回退且保持 C1 配对、`AbortSignal` 中断本机长命令及异步审批后取消、Doom-Loop 熔断边界（并发一成一败进展不误熔断、键序无关与 `undefined` 规范化）、500 轮 JSONL 持久化高速重载（含父目录符号链接/Junction 与悬空链接拒绝、结构校验与精确行号、首步压缩失败回滚与中断续聊防双写）及两阶段上下文压缩（含混合 `[tool_result, text]` 不拆散 C1）、只读模式隐藏 shell、宿主 `user_editing`/`readonly`（含纯文本 JSON 降级）球权阻断脚本与硬件术语误报/ReDoS 治理。
- **未验证**：
  - 真实云端 API Key（Anthropic / OpenAI / Gemini / DeepSeek / Qwen / Kimi / MiniMax）或本机真实运行的 Magpie 实例的在线联调（待提供真实密钥或本地网关后实测留证）。
  - Windows 原生 Win32 Job Object（纯 Node 无原生 FFI 依赖，后续若需 OS 级孤儿进程强约束交由 Rust 宿主承载）。
