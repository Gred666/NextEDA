# TS / Node Agent 编排运行时（`packages/agent-runtime`）

> 对应 [NextEDA v2 架构设计](架构设计.md) L2：多模型直连、声明式自定义 Provider 与角色路由、主程负责制与干净上下文独立复核、项目目录本机脚本执行 + 副作用先问人、标准 MCP 客户端。

## 调研

### 1. 官方 SDK 选型（2026-12-14，Windows x64 / Node `24.10.0` / pnpm `10.30.3` / TS `7.0.2`）

| 能力 | 候选 | 实装版本 | 许可证 | 结论与理由 |
| --- | --- | --- | --- | --- |
| Anthropic 线路 | [`@anthropic-ai/sdk`](https://github.com/anthropics/anthropic-sdk-typescript) | `1.20.0` | Apache-2.0 | **采用**：原生支持 Messages API、`thinking: { type: "adaptive" }`、`redacted_thinking`、`output_config.effort`，以及 DeepSeek / Qwen / Kimi / MiniMax / Magpie 的 Anthropic 兼容端点 |
| OpenAI 两条线路（Responses + Chat Completions） | [`openai`](https://github.com/openai/openai-node) | `7.74.0` | Apache-2.0 | **采用**：官方 SDK 同时覆盖 OpenAI Responses（`store: false`、`reasoning.encrypted_content`）与 OpenAI Chat Completions（DeepSeek / Qwen / Kimi / MiniMax / Magpie / OrcaRouter / OpenRouter 的 `reasoning_content` 往返；`ollama` 预设走自己的原生线路，见「Ollama 原生线路」） |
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
| **Magpie / OrcaRouter / LiteLLM / T3 Code** | 通过内置预设与 `allowEmptyKey` + 自定义 `baseUrl` / `headers` **直接兼容**本机或云端网关（`magpie` `127.0.0.1:3425` 及其 Anthropic 端点 `magpie-anthropic`、`orcarouter` 云端与 `orcarouter-local`、`openrouter`、`ollama` 及任意企业中转） | 不自研网页订阅抓包代理，不做硬件关键环节的黑盒自动省钱降级（预算控制走用量统计 + 用户决策卡） |

### 3. 开放角色与子 Agent 调研（Claude Code / OpenCode v2 / Codex CLI / Anthropic 多 Agent 实践）

2026-12-14 对照 4 家一线架构结论：

- **Claude Code（`.claude/agents/*.md`）**：纯 Markdown + YAML Frontmatter 声明任意自定义子 Agent（`name`、`description`、`model`、`tools` / `disallowedTools`、`skills`、`maxTurns`），空白上下文单向阀（只把精简结论回传主程），覆盖优先级 `项目 > 用户 > 插件`。
- **OpenCode v2（`.opencode/agents/*.md`）**：`mode: primary | subagent`、内联模型规格 `provider/model#effort`、子目录自动命名空间及细粒度权限收敛。
- **OpenAI Codex CLI（`config.toml` + `agents/*.toml`）**：极简内置默认角色可全量覆写，强制 `max_depth = 1` 防子 Agent 套娃递归，按角色设置 `sandbox_mode = "read-only"`。
- **Anthropic 多 Agent 实践**：默认单主循环 + 按需 Skills；明确避免写死固定部门人设树，仅在「上下文隔离压缩」和「独立盲审 / 并行核查」时派发自包含 brief 的一次性子 Agent。

据此，`packages/agent-runtime` 采用**零硬编码角色枚举**设计：内置仅留 2 个（`lead`、`reviewer`，文件不能顶替，#546），支持从 `Layer 1 pack` → `用户全局目录` → `项目目录` 三层加载任意 Markdown 角色定义并由 `runSubAgent` 强制空白上下文、只读收敛与 `maxDepth = 1`。

### 4. 核心可靠性、成本与会话持久化调研（2026-12-14 深度重审 E7 / E8）

| 能力 | 候选 / 文献依据 | 实测对比 | 结论 |
| --- | --- | --- | --- |
| 运行时底座 | `@mariozechner/pi-ai + pi-agent-core 0.73.1`（MIT） vs `@anthropic-ai/claude-agent-sdk` vs 自研薄底座 | 实装 `pi-ai + pi-agent-core` 共 `128 包 / 85.8 MiB`（不含 MCP SDK，锁旧版官方 SDK 且引入 AWS Bedrock / Mistral，不含 JSONL 会话与压缩）；`claude-agent-sdk` 为专有协议；我方薄自研 `140 包 / 91.8 MiB`（含最新官方 SDK + MCP SDK + T1 42/42 全过） | **保留薄自研底座**，直接补齐 `usage` / Prompt Cache / 流式 / `AbortSignal` / Doom-Loop / 会话与压缩 |
| 跨天会话存储 | 追加式 `.nexteda/sessions/<id>.jsonl` vs `node:sqlite` | Node `24.10.0` 同机实测 500 轮（`454 KiB`）JSONL 全量重载仅 **`2.10 ms`**，零外部依赖、零警告；`node:sqlite` 会触发 `ExperimentalWarning` | **采用追加式 JSONL**（防符号链接与路径穿越，只读模式下严禁落盘） |
| 提示缓存与上下文压缩 | Anthropic [*Effective Context Engineering*](https://www.anthropic.com/engineering/effective-context-engineering) | 此前 Anthropic 请求含 `0` 个 `cache_control` 断点（长对话冷缓存单次可达 10× 成本）、4 家解码器全部丢弃 `usage`、Doom-Loop 空转耗尽 12/12 步 | **采用**：① 4 家全量保留 `usage`；② 在 `system` / 末尾 `tool` / 末尾用户消息打 `ephemeral` 断点（#237 起默认开、可 `promptCache: false` 关闭，TTL 见「上下文与缓存引擎」；T1 夹具显式关闭它）；③ 两阶段压缩（Tool-Result Clearing + 摘要 Compaction，严守 C1 配对）；④ 连续 3 次同参同错 Doom-Loop 熔断 |
| 本机命令安全边界 | Claude Code `sandbox-runtime` / Codex CLI / E7 对抗复现 | E7 实测 8 条单行绕过正则（`iwr`/`irm`/`ri`/`sc`/`pathlib.unlink`/`http.client`/`fs.writeFileSync`）与 1 条引号内误报（`print('check payment rail')`） | **诚实定性**：正则仅作受信任仓库下的防误触护栏（修掉引号误报并补常见别名），绝不冒充安全边界；不可信/只读模式直接从工具列表移除 `exec_project_command`；执行前联动查询宿主 `workspace_status`，`user_editing` / `readonly` 直接拦截；Windows 侧纯 Node 暂以 `AbortSignal` + 等待 `taskkill /t /f` 回收进程树（Win32 Job Object 需原生 FFI，留待 Rust 宿主层按需承载） |

### 5. 角色文件 Frontmatter 解析（2026-12-15 审查补充）

| 候选 | 版本 / 许可证 | 实测 | 结论 |
| --- | --- | --- | --- |
| 手写逐行解析（初版） | — | `readOnly: true # must never write` 解析成 `readOnly=false`，子 Agent 因此拿到本机 shell 与可写宿主工具；`description: >` 多行块解析成字面量 `">"`，块内的 `Use when:` 被当成新键 | 不采用 |
| [`yaml`](https://github.com/eemeli/yaml) | `2.9.1`，ISC，零运行时依赖，2026-09 仍在发版 | 上述两例分别得到 `true` 与折叠后的整句；Claude Code / OpenCode 的角色文件本身就是标准 YAML | **采用**；Frontmatter 不是 YAML 映射或语法错误时说明第几行、怎么改，不静默丢字段；一个文件写坏只停它自己（#546） |

## 模块结构

- `src/models/types.ts` 与 `src/models/codec.ts`：中立多轮对话格式、`TokenUsage`、`StreamDelta`、`ToolAnnotations` 与 **4 条线路协议**（Anthropic Messages 含可选 `promptCache` 断点、OpenAI Responses、OpenAI Chat Completions 含 `reasoning_content` 回放与 `extraBody`、Gemini `generateContent`），4 家解码器完整提取 `usage` / `usageMetadata` 并归一口径（`inputTokens` 为全部提示 token，含缓存读写；`outputTokens` 为全部生成 token，含推理；Anthropic 的 `input_tokens` 只算最后一个缓存断点之后的部分，Gemini 的 `thoughtsTokenCount`、`toolUsePromptTokenCount` 与提示、候选分开报，解码时相加），并守住 T1 全部不变量。
- `src/models/registry.ts`：`ProviderRegistry` 与 17 组内置预设，支持任意自定义 Provider、`$ENV_VAR` 展开、多 Key 轮询、本地网关免密占位及 `GET {baseUrl}/models` 自动拉取。
- `src/models/router.ts`：`ModelRouter`，开放 `default` + `overrides` + `parseModelSpec("provider/model#effort")` 路由，执行「同厂商多 Key 轮询 → 有序回退链」两级容错（遇到 `AbortError` 立即停止不烧链；流式已有增量推给调用方后不再换 Key 或回退，避免同一回复出现两遍），严格隔离跨厂商凭据/端点/头，多模态长度按块估算。
- `src/profiles.ts`：`AgentProfileRegistry` 与 Markdown/YAML Frontmatter 解析器，按 `project > user` 发现任意自定义角色，内置的不能顶替；有问题的文件记进 `problems()`。
- `src/models/client.ts`：`OfficialSdkTransport`，按 `wireApi` 直连 4 条官方 SDK，完整支持原生 SSE 流式（`onDelta`）与 `AbortSignal` 取消。
- `src/pinned-contract.ts`：把项目根的 `project.md`、`decisions.md`、`verification.md` 锚定进系统提示（见「上下文与缓存引擎」）。
- `src/compaction.ts`：按水位的上下文折叠 `compactHistory`（见「上下文与缓存引擎」）。
- `src/session.ts`：`JsonlSessionStore`（追加式 `.nexteda/sessions/<id>.jsonl`，500 轮重载 `< 5 ms`；追加中途崩溃留下的未换行末行在读取时跳过，本实例第一次追加前截掉（完整记录只补换行），文件中间的坏行仍报错；并行步骤的结果先逐条记 `tool_result`，没返回的调用在载入时补上结果，见文末）（压缩已移到 `compaction.ts`）。
- `src/policy.ts` 与 `src/exec.ts`：项目目录本机命令执行器（路径防逃逸、UTF-8 边界字节上限、`AbortSignal` 与超时等待进程树回收；子进程设 `PYTHONIOENCODING=utf-8`，Windows 上输出不是合法 UTF-8 时按 `chcp` 报告的控制台代码页解码，中文系统下 `dir`、`echo`、PowerShell 输出不再乱码）+ 副作用先问人（诚实定位为防误触护栏，去引号防误报；Windows 上有护栏的命令改普通文件不问，见 [命令护栏](命令护栏.md)「哪些命令先问」）+ 只读/不可信模式彻底停用本机 shell。
- `src/tool-output.ts`：`ToolOutputGate` 与内置只读工具 `read_tool_output`，超过阈值的工具结果落盘，对话里只留结构摘要（见「上下文与缓存引擎」）。
- `src/mcp-client.ts`：`StdioMcpClient`，通过标准 MCP stdio 对接 `nexteda-host` 并透传工具 `annotations`。传入 `onResourceUpdated` 时，`subscribeResource(uri)` / `unsubscribeResource(uri)`（`resources/subscribe`）订阅的资源变化会回调该函数（只带 URI，内容要再 `readResource`；本机实测直连真实宿主：建副本后收到 `nexteda://workspace/state` 的更新）。传入 `onConfirmationRequest` 时声明 elicitation（form）能力，宿主发来的确认（只认单个布尔字段 `approve` 的表单，URL 模式和其它表单一律 decline）交给该回调，通常接 `PolicyEngine.confirmHostRequest`，即现有决策卡；回调的第二个参数 `context.signal` 在宿主撤回问题时（它等人的时间到了、发问的调用被取消、连接断开）中止，`confirmHostRequest(request, { signal })` 再原样交给审批回调（`ApprovalHandler` 的可选第二参数），界面据此把卡标成失效；SDK 自带的取消处理会跳过请求编号 0（宿主一次会话里的第一个问题正是 0），所以客户端自己按请求编号记着每个没答完的问题；确认文字是宿主按真实改动生成的，只给人看，不回传模型。工具 `_meta` 带 `io.nexteda/humanConfirmation: "elicitation"` 且本客户端能答时，`hostConfirmsCall` 为真：所有宿主工具调用的请求超时都是 15 分钟（宿主自己限着：等人 10 分钟、等插件回答 10 分钟；SDK 默认的 60 s 会在决策卡还开着、或嘉立创冷启动读器件时就取消），`AbortSignal` 透传给 SDK，取消时宿主收到 `notifications/cancelled` 不写（见 [#243](https://github.com/Gred666/NextEDA/issues/243)）。宿主现在对转正、收回交接权、钉住工具三项都自己问人；连的宿主不支持时，`PolicyEngine` 仍把 `workspace_reclaim_from_user` 和转正一样按 `native_eda_write` 拦下要审批（收回后 Agent 可覆盖用户手改）。
- `src/agent.ts`：`LeadEngineerAgent`（接入 `ModelRouter`、累计 `TokenUsage`、流式与 `AbortSignal` 取消且保持 C1 配对、Doom-Loop 熔断、JSONL 跨天会话与自动压缩、只读模式隐藏 shell、执行前查询宿主球权：只有宿主明确报告 `host_controlled` 才放行脚本，`workspace_status` 报错、抛异常或缺 `handoverMode` 一律拦截、动态委派子 Agent，子 Agent 的 token 用量计入主程累计与会话记录；宿主工具的审批卡带上调用参数；宿主自己经 elicitation 问人的工具（`hostConfirmsCall`）不再弹运行时自己的卡，避免一次决定问两遍，只读模式仍照常拦截）。
- 从 `agent.ts` 拆出来的（2027-01-01，原来 3002 行，只搬家）：`src/sub-agent.ts` 子 Agent 和独立复核的一次运行（`runSubAgent`，从空白上下文开始）；`src/tool-step.ts` 一次工具调用由谁执行、结果怎么交回；`src/own-tools.ts` 运行时自带的工具、哪个角色看得到哪些；`src/loop-parts.ts` 主程和子 Agent 两个循环共用的；`src/agent-events.ts` 报出去的事件。
- `src/workflow/`：用户自己定的流程（#546）。`format.ts`、`write.ts`、`discover.ts`、`preflight.ts` 读写和启动前检查，`runner.ts` 按顺序跑、过关卡、关掉再接着跑。每一步用 `runSubAgent`，不经过主循环；接口和规则见 [编排流程](编排流程.md#9-实现记录执行引擎阶段-2-的运行时部分2027-01-01)。
- 一步里的只读调用并行（2026-12-23，#238）：主程一步发出多个调用时，相邻的「委派给只读子 Agent」（`readOnly: true` 的 subagent 角色）和「标了 `readOnlyHint: true` 的工具」一起跑，最多 `maxConcurrentSubagents` 个（默认 4，给 1 就全部依次跑）；其余调用（会写的子 Agent、写类工具、没标只读的工具、本机命令）单独跑、留在原位，它前面的只读调用全部结束才开始，后面的等它结束才开始。结果按模型发出的顺序回给模型。停止时同一个 `AbortSignal` 传给所有在跑的调用，一起取消。子 Agent 自己的工具调用仍依次跑。验证：`tests/parallel-tools.test.ts`（三个各 300 ms 的只读子 Agent 同时在跑、总耗时低于 600 ms；上限 2 与 1；读、写、读的顺序；停止时三个一起取消；宿主只读工具并行、写类和未标的单独跑）。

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
  - `tests/policy-guarded.test.ts`：同一批命令在 Windows 有护栏、没护栏、macOS、Linux 上各问不问；`tests/policy-exec-agent.test.ts`：没有护栏时的四类副作用分类与审批拦截（含单文件删除、重定向、内联联网且不误伤 `git checkout` / 引号内比较）、MCP `ToolAnnotations` 驱动的只读/破坏性/联网门禁、UTF-8 字节上限与超时进程树清理、首步失败历史回滚与工具异常安全转 `tool_result`、主程多轮工具循环与独立复核上下文隔离、宿主自行确认的工具不重复弹卡（只读模式仍拦截）。
  - `tests/mcp-client.test.ts`：真实 Node MCP stdio 子进程跨进程 `listTools`（含 `annotations`）/ `callTool` / `listResources` / `readResource` 与干净关闭；宿主确认（elicitation）经 `PolicyEngine.confirmHostRequest` 进决策卡、拒绝不写、不传回调时不声明能力且服务端失败关闭、`AbortSignal` 与确认超时都让服务端收到取消；另已本机实测 `StdioMcpClient` 直连真实 `nexteda-host` 转正：同意写入、人审期间调包被拒、拒绝不写，决策卡只弹一次；收回交接权、首次钉住工具同样同意后成功、各弹一张卡；另已本机实测直连 Rust `nexteda-host` 二进制完成 10 工具与 `ToolAnnotations` 策略联调（详见 `docs/REVIEWS/2026-12-14-agent-runtime.md`）。
  - `tests/reliability-streaming-sessions.test.ts`：覆盖 4 厂商 `usage` 解码（含 0 值/缺字段/非法值边界）、Anthropic 可选 Prompt Cache 断点（含空 `system`/空文本尾块保护）、全部 4 条官方 SDK（Anthropic Messages / OpenAI Responses / Chat Completions / Gemini）真实本地 HTTP SSE 流式往返与流式中途 `AbortSignal` 取消（含 `response.failed`、省略 `index` 的 `tool_calls` 分片、Gemini `thought` 隔离与 `thoughtSignature`）、`AbortSignal` 取消不触发回退且保持 C1 配对、`AbortSignal` 中断本机长命令及异步审批后取消、Doom-Loop 熔断边界（并发一成一败进展不误熔断、键序无关与 `undefined` 规范化）、500 轮 JSONL 持久化高速重载（含父目录符号链接/Junction 与悬空链接拒绝、结构校验与精确行号、首步压缩失败回滚与中断续聊防双写）及两阶段上下文压缩（含混合 `[tool_result, text]` 不拆散 C1）、只读模式隐藏 shell、宿主 `user_editing`/`readonly`（含纯文本 JSON 降级）球权阻断脚本与硬件术语误报/ReDoS 治理。
  - `tests/china-vendors.test.ts`（#258）：`deepseek`、`qwen` 两个内置预设打本机假服务端，流式思考加分片工具调用、第二轮带回 `reasoning_content`（假服务端照 DeepSeek 的规矩，没带回就回 400）、两家的缓存命中字段、`reasoning_effort` 只发给文档写明的型号。
- **DeepSeek / 通义千问的线路依据（2026-12-22 查官方文档，真实服务端未验证）**：
  - DeepSeek（[思考模式](https://api-docs.deepseek.com/guides/thinking_mode)）：默认开思考；`reasoning_effort` 接受 low / high / max，medium 由服务端映射为 high；带过 `reasoning_content` 的历史要原样回传，否则 400。内置端点改用文档写的 `https://api.deepseek.com`。
  - 通义千问（[Chat Completions 参数](https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions)、[qwen4-max](https://help.aliyun.com/zh/model-studio/qwen4-max)）：`enable_thinking` 开思考；`reasoning_effort` 只写明 Qwen3.8 和 Qwen4（4-max 上 medium 按 high，3.8 上 high 按 xhigh），所以只给这两个系列发，`qwen3.7-plus` 等不发；不能和 `thinking_budget` 同时发。
  - 之前 Chat Completions 线路不发任何强度字段，设置里的「思考强度」对这两家不起作用；现在由 `compat.reasoningEffortModels`（型号前缀）决定发不发。
  - `tests/workflow-runner.test.ts`、`tests/workflow-resume.test.ts`（#546）：流程的先后与并行、复核和工具关卡、退回、预算、确认、手改检测、中断后续跑、项目流程的同意；假模型加模拟宿主。
- **未验证**：
  - 真实云端 API Key（Anthropic / OpenAI / Gemini / DeepSeek / Qwen / Kimi / MiniMax）或本机真实运行的 Magpie 实例的在线联调（待提供真实密钥或本地网关后实测留证）。
  - Windows 原生 Win32 Job Object（纯 Node 无原生 FFI 依赖，后续若需 OS 级孤儿进程强约束交由 Rust 宿主承载）。

## 上下文与缓存引擎（[#237](https://github.com/Gred666/NextEDA/issues/237)）

目标：复杂硬件工程（多页原理图、百级器件 PCB、多轮 ERC/DRC、人工审批停顿）下，让历史前缀逐字节稳定（KV-Cache 命中）、巨型工具输出不灌进对话、压缩后不丢硬约束。2026-12-16 起按 PR 逐步落地，本节随每个 PR 更新「实现记录」。

### 调研（2026-12-16）

资料：Anthropic 现行 Prompt Caching 文档（`claude-api` 技能内置副本，价格表缓存于 2026-11-03）与 [*Effective context engineering*](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents)；OpenAI [Prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching)；Google [Gemini caching](https://aistudio.google.com/docs/caching)；DeepSeek [KV cache](https://api-docs.deepseek.com/guides/kv_cache) 与 [thinking mode](https://api-docs.deepseek.com/guides/thinking_mode)；阿里云 Model Studio 显式缓存（只读到搜索摘要，未读全文，标「待核」）。

| 厂商 | 官方现行做法（已读文档） | 对本实现的含义 |
| --- | --- | --- |
| Anthropic | 前缀顺序 `tools → system → messages`；任一字节变化使其后全部失效；最多 4 个断点；`ttl` 为 `5m`（写 1.25×）或 `1h`（写 2×），**长 TTL 必须排在短 TTL 之前**；读命中 Sonnet 5.5 为 0.05×、多数模型 0.1×；最小可缓存前缀随模型 512 / 1024 / 2048 / 4096 token，不足不报错只是不缓存；每个断点最多回看 20 个位置；`usage.cache_read_input_tokens` 与 `cache_creation_input_tokens` 是唯一实证；官方建议「固定 system、工具按名称排序、不要中途换工具或模型」 | 断点已有（system 末块、最后一个工具、末条用户消息）；缺 `ttl`；`tools` 未排序；`promptCache` 默认关 |
| OpenAI（Responses） | 整个渲染前缀必须一致；`usage.input_tokens_details.cached_tokens` 报命中；GPT-5.6 之前 `prompt_cache_key` 影响路由（每 key 约 15 次/分钟以内），`prompt_cache_retention` 取 `in_memory` / `24h`（GPT-5.5 只认 `24h`）；**GPT-5.6 及以后**改用 `prompt_cache_options.ttl`（`30m` 默认、`12h` 仅 Responses），`prompt_cache_key` 变成可选（分账用），另有显式 `prompt_cache_breakpoint`；GPT-6.2 起顶层 `instructions` 排在 `input` 之后且每次按未缓存计价，可复用指令应放进 `input` 首条 `developer` 消息；改工具列表或顺序会改前缀 | 目前请求不带 `prompt_cache_key`；`instructions` 放系统提示在 GPT-6.2+ 上永远按未缓存价，需另议（见留待） |
| Gemini | 2.5 及以上默认隐式缓存；最小输入 2048（2.5）/ 4096（3 及以上）token；官方要求「静态在前、动态在后、工具与 system 不变、JSON 键顺序一致」；`usageMetadata.cachedContentTokenCount`；Gemini 4 与 Interactions API 不支持显式 `cachedContent`；免费档是否隐式缓存文档未说 | 无需缓存标记，只要前缀稳定；「预留 `cachedContent` 透传」价值低，列为不做 |
| DeepSeek | 默认磁盘缓存，必须整块前缀单元命中，字段 `prompt_cache_hit_tokens` / `prompt_cache_miss_tokens`，无最小长度说明，保留数小时到数天（尽力而为）。thinking 文档：**带 `tools` 的请求，此前所有轮次的 `reasoning_content` 都必须原样回传，否则 400** | 现有编码（同厂商一律回放）正确；见下方对 #237 的更正 |
| Qwen / Kimi / MiniMax | Qwen 显式缓存：`cache_control: {type: ephemeral}` 标在 message content 上，最少 1024 token，TTL 5 分钟命中续期，最多 4 个标记，写 1.25× 读 0.1×；`prompt_tokens_details.cached_tokens`；Kimi、MiniMax 为隐式（本轮未读文档，待核） | Qwen 显式缓存列 P1，先看 Anthropic 兼容端点是否直接吃 `cache_control`（2026-12-22 已做，见实现记录「Qwen 显式缓存」） |
| 学术与工程 | Anthropic 的 *Effective context engineering*：压缩要先追求召回再提精度；清理旧工具结果是「最安全、最轻」的压缩；结构化笔记写到上下文外；子 Agent 只回传浓缩摘要（1000 至 2000 token）。Chroma *Context Rot*、JetBrains *Complexity Trap*、Manus 等来自 issue 正文，本轮未逐篇复读，仅作旁证 | 工具输出落盘 + 返回摘要与路径，与「观测外部化」一致 |

### 对 #237 正文的核实

逐条对照当前 `main`（`c09f0dd`）源码；「模拟实测表」本次未复现，下面凡写「实测」的数字都是本轮自己跑的。

| #237 的说法 | 核实 | 结论 |
| --- | --- | --- |
| `compactHistory` 原地改写、Stage 2 截 220 字、`promptCache` / `compaction` 默认关、Anthropic 仅 `ephemeral`、OpenAI `store: false` 且无 `prompt_cache_key`、`collectTools()` 未排序、`estimateHistoryChars` 漏算工具 schema 且图片按 1000 字符 | 读 `session.ts`、`codec.ts`、`agent.ts`、`router.ts` 全部属实 | 成立（套娃失忆、击穿次数的数字待 PR 3 自己复现） |
| 第 8 条「子 Agent 用量未汇入主程」 | **不成立**：`handleDelegation` 的 `onEvent` 已把子 Agent 的 `usage` 累加进 `totalUsage` 并 `persistUsage`，`profiles-subagent.test.ts` 有断言 | 只剩「`runSubAgent` 无压缩」成立 |
| 落盘后可「用 `workspace_read_file` 分片读取」 | **不成立**：宿主的文件列表与读取一律拒绝 `.nexteda`（`workspace/paths.rs` 的路径检查），工具说明里也写明「skips .git/.nexteda」；只读模式的落盘目录更在应用缓存里 | 运行时必须自带读回工具（本期 `read_tool_output`） |
| 「跨用户轮次丢弃旧 `reasoning_content`」 | **与现行文档相反**：DeepSeek 带 `tools` 的请求必须回传此前全部 `reasoning_content`，否则 400 | 不改编码，留言更正 |
| 「挂起等待人工决策卡前显式把消息尾断点提升为 `1h`」 | **做不到**：断点写在已经发出的那次请求上，发出时还不知道随后要等人；能做的是默认 `1h` 尾断点，或停顿前发 `max_tokens: 0` 保活（文档推荐的做法） | 方案改为可配置 TTL，见下 |
| 「`Tools` 与 `System` 用 `1h`、`Messages` 尾用 `5m`」能防 5 至 15 分钟停顿 | 只保住几千 token 的静态前缀；停顿后整段对话历史（几万 token）仍按 1.25× 重写 | 是否把消息尾也设 `1h` 是预算取舍，见「决定」 |
| OpenAI 缓存参数 | 比三级评论更新：GPT-5.6+ 为 `prompt_cache_options.ttl`（`30m` / `12h`）与 `prompt_cache_breakpoint` | 先只发 `prompt_cache_key`，保留期参数按用户配置才发，不在代码里猜模型版本 |
| 真实 API 命中率 | 本轮环境只有 Gemini 的 Key（只检查了变量是否存在） | 见各 PR 的「在线实测」 |

### 方案与 PR 拆分

| PR | 范围（一件事） | 验收 |
| --- | --- | --- |
| 1 `feat(agent): spill oversized tool output to disk` | 工具输出闸门：超过阈值（默认 8 KiB）的 `tool_result` 原文落盘，历史里只留「确定性结构摘要 + 路径 + 读回指引」；新增内置只读工具 `read_tool_output`（按字符区间、可选 JSON Pointer 读回）；只读/不可信模式落到调用方给的应用缓存目录，没有就内联截断，绝不写项目目录 | 单测：阈值边界、落盘位置、符号链接与路径穿越、只读模式、摘要确定性、读回、子 Agent；变异对照 |
| 2 `perf(agent): keep the request prefix byte-stable and cache by default` | 工具按名称排序且 schema 键规范化；`promptCache` 默认开；Anthropic `ttl`（只对官方端点发，兼容端点不发）；OpenAI `prompt_cache_key`；前缀稳定性单测（同会话多轮请求逐字节前缀不变） | 单测：1h 在 5m 之前、断点数 ≤ 4、同输入同字节；在线实测命中字段 |
| 3 `feat(agent): compact with hysteresis and a pinned design contract` | 双水位批压缩（未到高水位严格只追加）、真实 `usage` 驱动、结构化交接摘要不套娃、`project.md` / `decisions.md` 锚定契约（改了只在下一句话后面补上）、`runSubAgent` 也压缩；自己复现套娃与击穿 | 单测 + 30/60 步前缀回归基准（本轮自己跑） |
| 4（视额度）P1 | `ModelRouter.longContext` 粘性、MCP 图片块与 JSONL 只存路径与摘要 | 与 #238 的路由改动协调，先读 #238 |

通用验收：每个新检查做变异对照（临时去掉，必有测试失败，再改回）；`typecheck`、`lint`、`test` 全绿；改动只在 `packages/agent-runtime` 与文档。

### 决定

- **前缀字节稳定是缓存的前提**：不做任何轮间原地改写历史（PR 3 的压缩只在越过高水位时整批发生）。
- **断点 TTL 默认 `mixed`**（`tools` 与 `system` 为 `1h`，消息尾 `5m`），可配置为 `5m` 或 `1h`。Sonnet 5.5 的价目（输入 $2、缓存读 $0.10、5 分钟写 $2.50、1 小时写 $4 每百万 token，价目取自技能内置表）上的算术：消息尾设 `1h` 每轮多付新增 token 的 0.75 倍输入价（每轮新增约 2K token 时约 $0.003），一次超过 5 分钟的停顿则要把全部历史（6 万 token 时约 $0.14）重写一遍；约每 48 轮出现一次停顿就回本。这是预算取舍，**交用户定**；有人工审批卡的会话建议用 `1h`。
- **Qwen 显式缓存、Gemini `cachedContent`**：前者列 P1（2026-12-22 已做，#315），后者不做（官方新模型已不支持显式句柄）。

### 实现记录

**PR 1：工具输出落盘闸门**（`src/tool-output.ts`）

- `ToolOutputGate.apply`：结果超过 8 KiB（按 UTF-8 字节，不按字符；`toolOutput.thresholdBytes` 可调，最小 1 KiB）时，原文逐字节写入 `<项目>/.nexteda/tool-outputs/<会话>/<call_id>-<sha256 前 12 位>.json|txt`（`wx` 创建，同名同内容不重写；`call_id` 只留 `[A-Za-z0-9_-]`），对话里只留确定性摘要：JSON 给键、类型、数组长度与首元素形状（最多 3 层、24 键、1800 字符），纯文本给行数与首尾预览，外加 id 与读回指引。同一输入两次得到逐字节相同的文本，历史前缀因此稳定。
- 内置只读工具 `read_tool_output`（`id`、可选 RFC 6901 `pointer`、`offset`、`limit`，默认 8000、上限 32000 字符）。只认本会话的 id，拒绝其它会话、`..`、绝对路径、符号链接文件；本工具自己的结果永不再落盘。主程与子 Agent 共用同一个闸门，子 Agent 的大结果也落进主程的目录。
- **只在调用方确实能读回时才落盘**：Agent 的工具白名单（`profile.tools`）里没有 `read_tool_output` 时，退回「结构 + 首尾预览」并明说被截断，不写盘。
- 只读/不可信模式：绝不写项目目录；调用方给 `toolOutput.readonlyCacheDir`（必须在项目根之外，否则构造时报错）就落到 `<缓存>/tool-outputs/`，没给就只留预览。桌面端给的是用户数据目录下的 `cache/`（`worker/roles.ts` 的 `readonlyCacheDir`，[#659](https://github.com/Gred666/NextEDA/issues/659) 第 4 条，2027-01-01）：命令碰不到；打开的文件夹自己包着数据目录时不给。只读会话不会再打开，所以每次开始时删掉 7 天没动过（没写过、也没读过）的别的会话；只删它自己放的普通文件和空下来的会话文件夹，不做递归删除（见 `docs/PITFALLS/agent.md`）。写盘失败（目录是符号链接、磁盘满）同样降级为预览，并把原因写进结果；只读模式的原因里只有错误码，不带缓存目录的路径。
- 新增事件 `tool_output_spilled`（供桌面看板 #229 显示），`sessionId` 取自 `sessionId`、`sessionStore.sessionId`、随机值，三选一。JSONL 里只存摘要，不再把整块 JSON 写进会话文件。
- **阈值与「读文件」的取舍**：8 KiB 约 2 至 3K token。宿主 `workspace_read_file` 读到的几十 KB 文档也会落盘，模型需再调一次 `read_tool_output`（上限 32000 字符/次）；这对读板这类结构化大 JSON 值得，对读文档是多一次往返。可用 `exemptTools` 豁免，默认不豁免。真实任务里的质量影响**未验证**。
- 未做：受信任项目里 `.nexteda/tool-outputs` 的清理（会话能重开，历史里的编号还要读得到）。

验证：`tests/tool-output.test.ts` 19 项（阈值边界与字节计数、落盘位置与原文、摘要确定性、分页读回无丢无重、Pointer 转义、跨会话与穿越与符号链接、只读模式、主程与子 Agent 回路、JSONL 体积）。变异对照 13 项，12 项被杀（去掉按字节计数、读回工具豁免、目录符号链接检查、会话隔离、缓存目录在项目外检查、`canReadBack`、主机结果与本机命令两处闸门、Pointer 反转义、只读写项目、读区间终点、`call_id` 清洗）；唯一未被本机杀掉的是「读取时拒绝符号链接文件」，本机 Windows 无权创建文件符号链接（EPERM），该用例在 Ubuntu CI 才会真正执行。

**PR 2：前缀字节稳定与默认缓存**（`models/codec.ts`、`models/router.ts`、`agent.ts`；叠在 PR 1 之上）

- `canonicalTools`：四条线路的编码器都先按工具名排序、再递归排序 `input_schema` 的对象键（数组如 `enum`、`required` 保持原序）。多插件重连、列表顺序漂移、服务端序列化键序不同，都不再改变请求前缀。
- `promptCache` 默认开（`false` 关）。Anthropic 断点：最后一个工具与 `system` 用 `1h`，消息尾用 5 分钟（默认 `mixed`）；`promptCacheTtl: "5m" | "1h" | "mixed"` 可调。`ttl` 字段**只发给 provider 为 `anthropic` 的请求**：DeepSeek、Qwen 等 Anthropic 兼容端点是否接受它未验证，不冒险。断点共 3 个（上限 4），顺序天然满足「长 TTL 在短 TTL 之前」。
- OpenAI Responses：主程按 `sha256(项目根 + 会话 + 角色)` 派生 32 位 `prompt_cache_key`（子 Agent 按各自角色另派生）；只发给 provider 为 `openai` 的请求，路由降级到别家时不带过去。保留期等随模型版本变化的参数不猜，由调用方用 `openaiCacheParams`（如 `{ prompt_cache_options: { ttl: "12h" } }`）原样透传。
- 不做：Gemini 无需标记；DeepSeek / Kimi / MiniMax 为隐式缓存，同样只靠前缀稳定；Qwen 显式缓存留 PR 4。
- **消息尾断点默认 5 分钟、静态前缀 1 小时，是暂定值**，尚待用户按预算决定（见上「决定」）。

验证：新增 `tests/cache-prefix.test.ts` 19 项——断点顺序（三种 TTL 下 5m 绝不排在 1h 之前，检查函数自身也有反例）、兼容端点不带 `ttl`、四条线路上「工具换序且 schema 键序倒置」编码字节相同、四条线路上整段会话（宿主每次返回不同工具顺序、两轮用户输入、5 次请求）每个请求相对上一个**除追加外逐字节不变**（剥掉移动的 `cache_control` 后比较）、`prompt_cache_key` 的稳定与隔离。变异对照 11 项全部被杀：去掉工具排序、去掉 schema 键排序、静态前缀降为 5m、消息尾恒为 1h、`ttl` 发给兼容端点、默认改回关、`prompt_cache_key` 发给任意厂商、丢掉 `openaiCacheParams`、路由跨厂商带 key、key 不含会话、系统提示混入随机数。

在线实测：**未验证**。2026-12-17 环境里只有 `GEMINI_API_KEY` 一个变量，实际调用模型列表接口返回 `API_KEY_INVALID`（无效 Key），其余 Anthropic、OpenAI、DeepSeek、Qwen、Kimi、MiniMax 没有 Key。没有任何真实的缓存命中数字；`usage` 字段的解码仍只有离线与本地 HTTP 的覆盖。

**PR 3：水位折叠与交接单**（`src/compaction.ts`，替换 `session.ts` 里原来的两阶段压缩；叠在 PR 2 之上）

- 触发：`highWaterTokens`（默认 80000）。水位优先用上一次响应里厂商报的 `inputTokens + outputTokens`，再加其后新增消息的估算；没有 `usage` 时整体估算（UTF-8 字节 / 3，图片 1600 token，计入系统提示与工具 schema）。未到高水位，历史**严格只追加**，任何旧消息一个字节都不动。
- 折叠：越线时一次把较早的部分折进一条交接单，折到 `lowWaterTokens`（默认 30000，不超过高水位的一半）附近。切点只落在助手消息或不含 `tool_result` 的用户轮之前，`tool_call` 与 `tool_result` 永不拆开，末尾至少保留 `keepRecentMessages`（默认 4）条。折叠后保留下来的助手消息去掉旧的 `usage`（那是折叠前的上下文大小），下一次响应才重新给出准确数字。
- 交接单：确定性提取，不调用模型。五节：用户请求（逐字，每条 ≤ 4000 字符、整节 ≤ 12000，超出时留第一条原始需求与最新的，中间写「N older items dropped」）、助手结论（无工具调用的回复，每条 ≤ 600）、工具活动（按名称计数）、未解决错误（同名工具后来成功就划掉，最多 10 条）、已落盘文件索引（`read_tool_output` 的 id 与结构摘要，最多 40 条）。再次折叠时把上一份交接单**解析成数据后与新折进去的消息合并**，不再把它当作普通文本摘要，所以不会套娃，也不会被逐层截短。
- 默认开启（`compaction: false` 关闭），主程与子 Agent（`runSubAgent`）都折叠；事件 `context_compacted` 改报 `beforeTokens` / `afterTokens` / `foldedMessages`；会话文件的折叠记录改写 token 数。
- 与 #237 设想的差别（诚实记录）：五节是通用的（请求、结论、工具、错误、落盘索引），不是「阶段、设计决策、器件网络清单、ERC/DRC」——这些需要理解语义，确定性提取做不了，留给调用模型的交接摘要（后续）和锚定契约（PR 4：`project.md` / `decisions.md`）。
- **核实 #237 的实测说法（我用同一个模拟器把旧算法与新算法各跑一遍）**：旧 `compactHistory`（`origin/main` 的 `c09f0dd` 版本，`maxChars` 36000，其余默认）与新折叠，同样 3 种负载，模拟前缀缓存取与上一次请求的最长公共前缀，数字为本机一次运行：

| 负载 | 旧：前缀重建 / 命中率 / 6 条约束留存 | 新：前缀重建 / 命中率 / 6 条约束留存 |
| --- | --- | --- |
| 大结果（每步 2500 字符，320 步） | 19 / 96.6% / 6/6 | 12 / 93.9% / 6/6 |
| 小结果（每步 450 字符，600 步） | 4 / 98.6% / **0/6** | 6 / 98.3% / **6/6** |
| 中等结果（1200 字符，400 步） | 16 / 98.2% / 6/6 | 8 / 96.7% / 6/6 |

  结论：**#237 说的「旧压缩每轮击穿缓存（16/16）」在本模拟里没有复现**——旧 Stage 1 一次性清掉所有旧的大结果，实际是批量发生；新方案的重建次数在两种负载里约减半，一种里略多，命中率没有提高（旧方案保留的内容更少但命中比例更高，不是缓存上的赢家）。**复现了的是失忆**：小结果负载触发 Stage 2 后，6 条约束全部丢失（0/6），新方案 6/6。所以本 PR 的收益是约束留存、有界且结构化的交接单、按厂商真实 token 触发、默认开启和子 Agent 覆盖，不是「省 60% 重建」。模拟不是真实 API，真实命中数字未验证。

验证：新增 `tests/compaction.test.ts` 14 项——低于高水位逐请求只追加、折叠后落在低水位附近且不过度折叠；模拟前缀缓存里重建次数恰等于折叠次数且命中率不低于 85%；30 轮会话 4 次以上折叠后 6 条硬约束逐字留存、全历史只有一份交接单、不出现旧的「Compacted earlier context」；400 轮上百次折叠交接单有界且仍含原始需求；落盘索引与已解决/未解决错误；40 个随机历史在不同保留数下切点不拆 `tool_call` 与 `tool_result`、角色严格交替；真实 `usage` 优先、折叠后旧 `usage` 失效、工具 schema 与图片计入；主程默认开启与关闭、折叠后写入会话并可重启续接、旧会话记录兼容、子 Agent 折叠。变异对照 12 项全部被杀：低于高水位就折叠、保留过期 `usage`、不合并上一份交接单、不留第一条原始需求、切点拆开配对、不划掉已解决错误、总取最晚切点、总取最早切点、忽略 `usage`、子 Agent 不折叠、默认关闭、不限整节大小；已有的 4 处旧压缩用例改写为新的水位语义。

**按模型的上下文窗口定水位**（#238 的一部分，2026-12-22）

- 起因：固定的 80K / 30K 对小窗口模型太大。Ollama 小显存默认 4K、部分 Qwen 32K，没到 80K 就已经超窗口（#237 的决定记录）。
- 登记：`ProviderConfig.contextWindows` 按模型名登记窗口（token）；`ProviderRegistry.contextWindow(provider, model)` 查，没登记或不是正数就当不知道。
- 水位：`CompactionOptions.contextWindowTokens` 给了窗口时，高水位取 80K 与窗口 60% 的较小值，低水位取高水位的 3/8（80K 对应 30K，和默认值一致）；调用方显式给的 `highWaterTokens` / `lowWaterTokens` 优先，低水位仍不超过高水位的一半。没有窗口时行为不变。`resolveWaterMarks` 导出，算法只此一处。
- 交接单跟着缩：知道窗口时，交接单各节的字数上限按「低水位 / 30K」等比例缩小（有下限），否则 4K 窗口里光交接单就能超过窗口（不缩时实测 4K 会话里最大请求 12,221 token）。手工给水位、不给窗口时交接单不缩，和以前一样。
- 接线：主程和子 Agent 有路由器时，自动取本角色模型及其备用模型里**最小**的已登记窗口（`ModelRouter.contextWindowFor`），换到备用模型也装得下；调用方自己给了窗口就用调用方的。
- 测试：`tests/context-window.test.ts`：水位换算（4K、32K、200K、显式优先、非法窗口）；4K、32K、200K 三种窗口各跑 200 轮中文会话，每次请求都不超过窗口且折叠多次、原始需求留在交接单里；登记表按模型查、给出的是副本；路由器取最小窗口；主程路由到 32K 模型时约 25K token 就折叠，1M 模型和没登记的模型不折，调用方给的窗口优先；子 Agent 按本角色路由到的模型折叠（路由到 8K 模型的子 Agent 折叠，路由到 1M 的不折）。变异对照：不按 60% 算高水位、低水位不按 3/8、交接单不缩（4K 那条失败）、主程不接窗口、子 Agent 不接窗口、路由器不按角色取模型、路由器不看备用模型，各自让测试失败。
- 改过的历史和思考块（2026-12-23）：Claude Sonnet 5.6、Opus 5.6 等会核对每个思考块之前的 `system`、`tools` 和消息有没有变过，变过就回 400（[Prefix checks](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)）。我们有两处会变：折叠换掉旧轮次而保留下来的轮次带着思考块；授权插件、换项目后工具表不同。所以对这几个模型、且用官方地址时，请求带 beta 头 `thinking-binding-controls-2026-08-01` 和 `block_binding.prefix_mismatch_behavior: "drop_block"`，让接口丢掉对不上的思考块（`tests/thinking-binding.test.ts`）。网关（`NEXTEDA_BASE_URL` 或自定义端点）不发：它若只转正文不转 beta 头会整个 400；走网关遇到这个 400 时新开一轮对话。**没有用真实接口验过。**
- 厂商默认窗口（2026-12-23）：`ProviderConfig.defaultContextWindow` 给这家没在 `contextWindows` 里登记的模型一个窗口（登记了但不是正数的也落到它）；`contextWindow()` 先查模型、再查厂商默认。给不知道模型的端点（自定义中转、本机推理服务）用：保守估小了只是早折叠，估大了 32K 模型会在 80K 的默认水位前就超窗口。
- 桌面端（2026-12-23）：设置页每个模型可填上下文窗口，自定义端点没填的按 32K 算，见 `docs/桌面端.md`。
- 静态快照与未知模型（2026-12-23，#238 原文第 1 条的第 ③④ 级）：`contextWindow()` 的顺序是用户写的 `contextWindows` > 从端点读到的 > 官方模型页公布的数 > models.dev 快照 > 用户选的上下文 > 厂商默认 `defaultContextWindow` > `UNKNOWN_MODEL_WINDOW`（32768），服务端拒收后压低的上限照旧盖过所有。
  - 快照：`src/models/models-dev-snapshot.ts`，由 `scripts/models-dev-snapshot.mjs <models.dev 仓库>` 从 [models.dev](https://github.com/sst/models.dev)（MIT）的仓库生成，只留我们预设连的 9 家（按 base URL 对上：anthropic、openai、google、deepseek、alibaba-cn、moonshotai-cn、kimi-code-plan-cn、minimax-cn、openrouter）的上下文和输出上限，共 773 个模型、约 36 KB；模型文件没写 `[limit]` 的取它 `base_model` 的。生成时记下 models.dev 的提交，MIT 许可全文随数据一起打包（`MODELS_DEV_LICENSE`），许可变了生成会报错。models.dev 网站本身从这台机器连不上，所以从它的 GitHub 仓库生成；不在运行时联网取。
  - 查法（`src/models/catalog.ts` 的 `modelsDevWindow`）：厂商自己的端点查这家的表；OpenRouter、Magpie、OrcaRouter 这类按模型名转发的网关先按完整 id 查 OpenRouter 的表，再按最后一个 `/` 后的名字依次查各厂商的表；`claude-fable-5.1` 和 `claude-fable-5-1` 算同一个。Ollama 不查快照：它开多大窗口由我们发的 `num_ctx` 决定，按快照的 1M 发会让它按 1M 分配显存。我们不发的厂商、或内置厂商改了 `baseUrl` 指到别处时也不查：中转可能只给比原厂小的窗口。
  - 32K：我们不发的端点（自定义中转、本机推理服务）、改了地址的内置厂商、网关上快照里没有的模型，什么都不知道时按 32768 折叠（60% 即约 19.7K 时开始），估小了只是早折叠；内置厂商自己的端点上快照里也没有的新模型仍不给窗口，按 80K / 30K 的默认水位（新模型窗口一般不小）。
  - 接线：`registry.ts` 不能有值导入（用例运行器直接从源码读它的预设），所以快照由 `catalog.ts` 在被导入时用 `setDefaultModelCatalog` 装上，包入口 `index.ts` 导出它，用包的地方（桌面端、用例运行器的真实模型部分）都有；`registry.useCatalog(null)` 可关、也可换一个。
  - 和水位联动：窗口照旧经 `ModelRouter.contextWindowFor` 进 `resolveWaterMarks`，所以未知的自定义模型 60% 处折叠，快照里 1M 的模型在用户选的上下文处折叠（没选是 256K，见「上下文上限与折叠水位」），快照里没有的新内置模型按默认水位。
  - 测试：`tests/models-catalog.test.ts` 11 项：内置厂商的模型无网也有窗口；顺序（写的 > 读到的 > 快照 > 厂商默认，拒收压低盖过全部）；网关按名字查（OpenRouter 独有的模型、OpenRouter 没列的带日期的厂商 id、点和横线）；网关上未知模型、自定义中转（哪怕模型名认识）、没登记的厂商都是 32K，内置厂商的未知模型没有窗口；改了地址的内置厂商不查快照；Ollama 即使模型名在快照里也是 32K；`useCatalog` 关掉和替换；水位联动；许可全文和来源提交；生成器读 `[limit]`（下划线、注释、别的段里的同名键）和继承 `base_model` 的上限。另有 8 处已有断言从「不知道」改成 32K（自定义端点的未知模型），两处超窗下调的测试给假端点写了 200K 的厂商默认，让它先被拒收。变异对照 14 处都被抓到。
  - 没验证：快照的数是 models.dev 写的，没逐个对厂商文档；OpenRouter 的表一个模型取一个数，具体上游可能更小（服务端拒收时照旧下调）。
- 从厂商接口读窗口（2026-12-23）：读到的或服务端报的窗口小于 1024 一律不信（和设置页的下限一致：系统提示和工具说明本身就比它大，这么小的数是占位或读错，照着用会每轮折到只剩交接单）；`discovery.ts` 的 `detectContextWindows(registry, provider, models)` 先读 `/models` 列表（`discovery.ts` 的 `parseModelListing`：OpenRouter 的 `context_length` 与 `top_provider.context_length` 取小的、vLLM 和 SGLang 的 `max_model_len`），列表里没有的模型，若端点可能是 Ollama（`ollama` 预设、11434 端口或本机），再问 `/api/ps`（已加载模型的 `context_length`，即 `ollama ps` 显示的分配长度）和 `/api/show`（Modelfile 设了 `num_ctx` 才有）。**不用** `/api/show` 的 `model_info["<arch>.context_length"]`：那是训练时的上限，服务端默认按显存只开 4K、32K 或 256K（[官方 context-length 页](https://docs.ollama.com/context-length)），用它会高估、静默截断。读到的窗口排在用户写的 `contextWindows` 之后、厂商默认之前；接口不通、超时（5 秒）或字段不认识就当没读到，不报错。远端中转不会收到 `/api/*` 请求。`discoverModels()` 照旧返回模型名，`discoverModelSpecs(registry, provider)` 另外保留窗口、输出上限、价格、支持的参数。
- 超窗后自动下调（2026-12-23）：服务端以「太长」拒绝请求时（`overflow.ts` 的 `contextOverflow`：只认 400 / 413 或没有状态码，认 OpenAI 系的 `context_length_exceeded` 与「maximum context length is N tokens」、Anthropic 的「prompt is too long: X tokens > N maximum」、Gemini 的「exceeds the maximum number of tokens allowed (N)」、百炼的「Range of input length should be [1, N]」（`InternalError.Algo.InvalidParameter`，见百炼错误码页；它列的另一种写法带 `context_length_exceeded`）），主程和子 Agent 把这次路由到的模型窗口压到服务端说的 N（没说就取这次发出去的估算的 3/4），发 `context_window_lowered` 事件，折叠后同一步重试一次（这次拒绝没有让窗口变小时不重试：上限已经生效过，或者小于 1024 不可信，重发只会再被拒）；还失败就照实抛出原错误，第一步失败时用户这句话照旧不进历史。压低只降不升，盖过用户写的、读到的和默认的窗口（服务端拒绝就是证据）。没有路由器（没有登记表）或关了折叠时不重试。
- 严格网关拒收可选字段（2026-12-23，#238）：chat-completions 请求发到网关或代理时（预设标了 `gateway` 的 `openrouter`、`magpie`、`orcarouter`、`ollama`，登记表里没有的自定义厂商，或内置厂商改了 `baseUrl` 指到别处），服务端回 400 且不是「太长」，就去掉可选字段再发一次：`reasoning_effort`、`prompt_cache_options`、`prompt_cache_key`、`session_id`、`compat.extraBody` 里的字段、消息里的 `cache_control` 标记；模型、消息、工具和 token 上限不动。流式请求这一次仍带 `stream_options`（要用量）；还被拒（不是「太长」）才连它也去掉，改成不流式再发一次，回复到了再整段交给 `onDelta`（审查时补，2026-12-23：原先第一次重发就去掉 `stream_options`，流式回复不带用量，会话的 token 上限和费用从此不再计数）。成功就记住这对（厂商, 模型）和去到哪一步，这个会话里以后的请求直接不带，并经 `ModelTurnInput.onOptionalFieldsDropped` 发一次 `optional_fields_dropped` 事件（角色、厂商、模型、去掉的字段）；重发都失败就照实抛出第一次的错误（重发是「太长」时抛它，交给上面的下调折叠），也不记住；没有可去的字段时不重发。厂商自己的端点不算网关：发给它们的可选字段都是它们文档里写的。代价：连 `stream_options` 都不收的网关，这个模型此后不流式，回复一次到；去掉 `enable_thinking` 之类会改变模型行为，所以要发事件。只做了 chat-completions，Responses 与 Anthropic Messages 线路发给网关时不降级。
- 没做：长上下文路由（`routing.longContext`）换上的模型在切过去之前不参与取最小窗口（切过去之后按它的窗口折叠，见下面的 #312）；小窗口下交接单每条用户消息的上限随之变短（4K 约 120 字、32K 约 980 字），很长的原始需求会被截断，硬约束应写进锚定设计契约。没用真实的小窗口模型或会报超窗的服务端跑过，只用假服务端。

**网关会话亲和**（#238 第 3 项，2026-12-23）

- 起因：网关按请求挑上游。OpenRouter 不给会话标识时按开头几条消息的哈希认会话，折叠一换开头就认不出来，换了上游，提示缓存从头写（#238 实测：粘住 91.4% 命中、不粘 75.4%、中途开 `orcarouter/auto` 0%）。
- 会话键：沿用已有的 `promptCacheKey`（`sha256(projectRoot, sessionId, 角色)` 的前 32 位十六进制），不另起字段。主程整个会话一个键；子 Agent 按角色各一个，不经路由器派出的子 Agent 以前直接用主程的目标、没有键，现在也拿自己的。
- OpenRouter（[官方 prompt-caching 页](https://openrouter.ai/docs/guides/best-practices/prompt-caching)，2026-12-23 读）：请求顶层带 `session_id`（官方上限 256 字符，超出截断）；body 里的值优先于 `x-session-id` 头，所以只发 body。缓存标记按模型：`anthropic/` 在请求根部放一个 `cache_control`（官方的自动模式，Claude 的四家上游都支持；`promptCacheTtl: "1h"` 时加 `ttl`）；`google/`、`qwen/` 只认内容块上的标记，就标在最后一条用户或工具消息的最后一个文字块上（Gemini 官方只用最后一个断点，所以只标一处，随对话往后移）；OpenAI、DeepSeek 自己缓存，不标。`promptCache: false` 时都不标，`session_id` 照发（它管路由不管缓存）。实现是两个通用开关：`ChatCompletionsCompat.sessionField` 和 `cacheControlModels`，自定义中转也能用。
- Magpie（[参考文档](https://github.com/yetone/magpie/blob/main/docs/reference.md)）：两个预设都带 `X-Magpie-Session` 头（`ChatCompletionsCompat.sessionHeader`）。文档把它写成 Magpie 认的会话头（状态路由和按会话归组），没写它决定账号粘性；账号粘性 Magpie 自己做（一个账号答过的会话在缓存还值钱时留在它上面）。所以发这个头是让它按我们的会话归组，粘不粘住以它为准。新增 `magpie-anthropic`（`/v1/messages`，Anthropic Messages 线路），厂商本来就讲 Anthropic 时原样透传，缓存标记照 Anthropic 兼容端点的规则发（不带 `ttl`）。
- OrcaRouter：`orcarouter` 改为云端 `https://api.orcarouter.ai/v1`（密钥 `$ORCAROUTER_API_KEY`，地址按它在各集成里的写法核对）；本机的 OrcaRouter Lite 改叫 `orcarouter-local`，沿用 `127.0.0.1:3000/v1`。**Lite 的文档没写默认端口，3000 是沿用旧预设，不对就在设置里改 `baseUrl`。**三个新预设（`orcarouter`、`orcarouter-local`、`magpie-anthropic`）都标了 `gateway`，严格网关拒收可选字段时照 #410 去掉再发，OpenRouter 根部的 `cache_control` 也算可选字段。改名会影响原先只写 `orcarouter`、靠本机 Lite 的配置：没配 `$ORCAROUTER_API_KEY` 时请求在本机就报缺密钥，报错里写明本机 Lite 已改叫 `orcarouter-local`，不会把请求发到云端（审查时补，2026-12-23）。桌面端设置页只给 anthropic、openai、gemini、deepseek、qwen 和自定义端点，用例运行器只用前五家，两处都不受这次改名影响。 主程跑在 `orcarouter/auto`（每次请求各选上游的虚拟路由，不是模型）上时，第一轮发一次 `route_warning` 事件，建议主程用固定模型、`auto` 只给一次性的子 Agent；不拦请求。
- 测试：`tests/gateway-affinity.test.ts` 11 项，假网关抓真实 HTTP 请求：OpenRouter 两次请求 `session_id` 相同、超长截断、没键不发；Anthropic 模型根部一个标记、1h 带 `ttl`、关缓存不标；Gemini 和 Qwen 标最后一条用户或工具消息、第二次请求标记移到工具结果上且全请求只有一处、末尾是助手消息时标它前面的用户消息、关缓存不标；Magpie 两个端点都带头、不带 `session_id`、Anthropic 端点保留缓存标记；预设地址；主程三次请求同一个键、子 Agent 另一个键；`orcarouter/auto` 只警告一次、固定模型不警告。变异对照 12 处都被抓到：不截断、关缓存照标、不加 `ttl`、不跳过助手消息、不标最后一条、标了不停、Qwen 不在名单、不发 `session_id`、不发会话头、子 Agent 不拿键、每轮都警告、把别的模型也当 `auto`。
- 没验证：没连真实的 OpenRouter、Magpie、OrcaRouter，粘住后的真实命中率没有数字；OpenRouter 对 Gemini 工具消息上的内容块标记只按文档写法发，没在线确认。

**Ollama 原生线路**（#238，2026-12-23）

- 起因：Ollama 的 OpenAI 兼容端点设不了上下文长度。不设时服务端按显存开 4K、32K 或 256K（[官方 context-length 页](https://docs.ollama.com/context-length)），超出的部分静默截掉、不报错，系统提示和硬件约束最先被截；空闲 5 分钟就卸载模型，提示缓存跟着没了。
- 做法：新线路 `wireApi: "ollama-chat"`（`src/models/ollama.ts`），直接发 `POST /api/chat`（按[官方 API 参考](https://docs.ollama.com/api/chat)和[工具调用页](https://docs.ollama.com/capabilities/tool-calling)，2026-12-23 读）。`ollama` 预设改走它，`baseUrl` 仍写 `…/v1`（列模型的 `/v1/models` 照用），原生请求发到去掉 `/v1` 的根地址。
- 每次请求带 `options.num_ctx`：取 `ProviderRegistry.contextWindow`，也就是折叠用的同一个窗口（用户写的 `contextWindows` > Modelfile 里的 `num_ctx` > 预设默认 32768），所以 Ollama 开的窗口和我们按它折叠的窗口是同一个数，不会有一截被悄悄截掉。原生线路上不再读 `/api/ps`：我们自己发 `num_ctx`，它报的已加载长度只是上一次请求（或显存默认）要的，不是上限。`maxTokens` 给了就发 `num_predict`。
- `keep_alive` 默认 `"30m"`（Ollama 自己默认 5 分钟），`compat.ollamaKeepAlive` 可改（`-1` 一直留着，`0` 用完就卸）。
- 消息格式：系统提示作第一条 `system` 消息；工具调用没有 id、参数是对象，回复里的每个调用另起一个不重复的 id；工具结果是 `role: "tool"` + `tool_name` + `content`；图片（用户消息和工具结果里的）是消息上的 base64 `images`；模型回的 `thinking` 存成和 Chat Completions 一样的 `reasoning_content` 思考块，只回放给同一家，`replayReasoning: false` 时不回放。流式回复是 NDJSON，思考和正文边到边发，最后一行 `done: true` 才算完，中途断了或收到 `error` 行就抛错，不返回半截。用量：`prompt_eval_count` 作输入，`prompt_eval_cached_count` 作缓存命中（官方没说前者含不含后者，输入不报得比缓存少），`eval_count` 作输出。HTTP 错误带状态码抛出，和各家 SDK 的错误一样能被重试和超窗判断认出来；不是本机占位密钥时发 `Authorization: Bearer`。
- 测试：`tests/ollama-native.test.ts` 11 项，假 Ollama 抓真实请求：请求发到 `/api/chat` 且带系统提示、工具、`num_ctx`、`num_predict`、`keep_alive`；窗口取登记的、默认 32K、自建的原生 Provider 没有任何窗口也是 32K，`keep_alive` 可改；两路并行工具调用往返（对象参数、id 不重复且跨回复不重复、`tool_name`、用户和工具结果里的图片、思考回放）；思考只回放给同一家、关了不回放；流式 NDJSON（行被拆在两次读里、思考与正文增量、工具调用与用量）；最后一行没有换行；缓存数大于输入数时不少报；流断在最后一行之前、`error` 行；404 带状态码和服务端原话、真密钥发 Bearer；中途取消；原生线路的窗口探测跳过 `/api/ps`、保留 Modelfile 的 `num_ctx`。变异对照 16 处都被抓到。
- 没做：桌面端的自定义端点仍只有 OpenAI 兼容和 Anthropic 两种线路，在桌面端配 Ollama 还是走 OpenAI 兼容端点、没有 `num_ctx`；要加「Ollama 原生」选项是桌面端那一路的事。`think`（开关思考）不发，按模型自己的默认。vLLM、SGLang 不需要单独线路：保持前缀只追加即可吃满它们的前缀缓存（#237 已做）。
- 没验证：没有真机 Ollama，只用假服务端；`prompt_eval_count` 是否含缓存命中没在真机上确认。

**按厂商择优派子 Agent**（#238 第 5 项，2026-12-23）

- 起因：同一家族的模型审自己的产物有系统性的偏爱（Panickssery、Bowman、Feng，NeurIPS 2024，`arXiv:2404.13076`），投产前的复核要能换一家；主程原来只能用子 Agent 档案里写死的模型，也不知道有哪些家族可用。
- 家族：`models/vendors.ts` 的 `vendorFamily(provider, model)` 先看模型名（网关的 `vendor/` 前缀、再按名字认 claude、gemini、deepseek、qwen、kimi、minimax、glm、llama、mistral、grok、gpt/o 系），再看只出一家的内置 Provider。认不出的（`orcarouter/auto` 这类路由、网关上的自定义名字）不算第二家。`hasSameVendorWarning()` 改成比家族（经 OpenRouter 的 `deepseek/…` 和官方 `deepseek` 算同一家）。
- 能挑的模型：`ModelRouter.availableTargets()` 只列路由器里配置了的路由（角色覆盖、备用、默认、长上下文，各一次），而且 Provider 有密钥或本机免密；`availableFamilies()` 每个家族取第一个。主程不能编出不存在的模型名。
- `delegate_subagent` 新参数：`diversity`（`same` 照旧；`cross_vendor` 换一个和主程不同的家族，子 Agent 自己的路由已经是别家就用它；`panel` 并行跑两家不同家族、都不是主程那家，结果合在一起标明各是哪个模型，提示主程看分歧）和 `model`（点名一个已配置的模型，可带 `#effort`，没配置的或没密钥的拒绝并列出可选的）。没写 `diversity` 时用档案 frontmatter 的 `diversity`，都没写就是 `same`；内置 `reviewer` 没设，默认不换家族，换不换由主程按需要决定（换家族要多一份钱）。
- 家族不够时照实降级，不报错：`cross_vendor` 只有一家时在主程自己的家族上跑干净上下文复核；`panel` 只有一个别家时第二路用主程那家；只有一家时只跑一路。这三种情况结果开头写明，并发 `same_vendor_warning` 事件（角色、档案、要的 `diversity`、已有的家族）。
- 主程系统提示在子 Agent 目录后面加一行：主程自己的家族和模型，以及 `diversity` 能用的其它家族（或「没有别的家族」），配置不变就逐字节不变。工具说明和 `reviewer` 的描述写明三类该派的情况（可并行的独立只读查证、超过约 24 KB 的大块原文、投产或不可逆操作前的反例复核）和不该派的（一两步能做完的、前后依赖的修改）。
- 测试：`tests/cross-vendor.test.ts` 17 项：家族识别（前缀、名字、只出一家的 Provider、认不出的）；可挑模型的顺序、去重、没密钥的排除；同家族判断按家族；`cross_vendor` 换家族、优先子 Agent 自己的别家路由、只有一家时照跑加说明加事件；`same` 不动；`panel` 两家并行（同时在跑 2 个）、结果分别标明、只有一个别家时补主程那家并警告、只有一家时一路；档案的 `diversity` 生效、调用里写的优先；`model` 点名带 effort、没配置或没密钥的拒绝并列出可选、没有路由器时拒绝、未知 `diversity` 拒绝；系统提示里的家族行（多家、一家、没有路由器）；frontmatter 读 `diversity`、拒绝未知值。变异对照 16 处都被抓到。
- 没做：#238 的 L4（桌面看板「用第二家模型复核」入口和 Token 预估）、L2 的高危导出前复核提醒和大载荷提示、`artifactPaths`，在下面一节（#420）。没用真实的多家模型跑过，只用假传输层。
- 审查时补（2026-12-23）：`panel` 同时跑两份同一个子 Agent，只给只读子 Agent，可写的报错、让主程改用 `cross_vendor`（两份可写的同时改同一批文件会互相覆盖）；会审里一路失败时另一路的结论照常交回，失败那路单列原因，两路都失败才整个报错（原先 `Promise.all` 一路失败就丢掉另一路的结论，另一路还在后台接着跑、接着花钱）；`cross_vendor` 优先子 Agent 自己的路由时先确认它的厂商有密钥，没有就按别家顺序挑。

**复核提醒、按路径传文件、用量归因、看板复核接口**（#238 Part B 剩下的，2026-12-23）

- `artifactPaths`（L3）：`delegate_subagent` 可以列工程里的相对路径（最多 20 个），子 Agent 的 brief 末尾写明这些文件让它自己读，内容不进主程和 brief。绝对路径、盘符、`..`、不存在的文件、非字符串直接报错。旧的内联 `artifacts` 保留，但合计超过 16 KiB 报错并请主程改用 `artifactPaths`（#238：「保留原有 `artifacts` 仅作向后兼容且限制小内联片段」）。
- 用量归因（L3）：会话文件里每条用量记录多了 `role`（主程的角色或子 Agent 的档案名），子 Agent 的还有 `subagentRunId`（每次委派、`panel` 的每一路各一个）。旧记录没有这两个字段照常读，合计不变。子 Agent 的用量本来就计入主程合计（#237 已核实），这里补的是「谁花的」。
- 高危节点提醒（L2）：主程要调带 `_meta["io.nexteda/reviewFirst"]` 标记的工具之前（宿主的 `workspace_export_bundle`、`workspace_promote_workcopy`，和插件清单 `reviewFirstTools` 里写的，见 [插件规范](插件规范.md)），先向宿主要 `workspace_fingerprints`，和本会话最近一次只读子 Agent 委派结束时记下的指纹比：没有复核（`no_review`）、复核后文件变了（`changed_since_review`，列出增、删、改的文件）、宿主给不出指纹（`fingerprints_unavailable`）时，在这次工具结果前加一行提醒（建议派只读、`cross_vendor` 的复核并把结论告诉用户）。不拦调用，审批照旧。**和 #238 原文不一样**：原文要查 `workspace_list_evidence` 里「针对当前文件指纹的未过期独立复核记录」，但宿主的证据记录没有标「独立复核」的字段（来源只有测量、工具、手册、用户、推断、未验证六种），所以改为运行时按本会话记：只读子 Agent 委派结束算一次复核，记下当时的文件指纹。会话重启后没有这份记录，会再提醒一次（宁可多提醒）。能写文件的子 Agent 不算复核。
- 大载荷提示（L2）：主程能委派时，落盘的工具结果超过 24 KiB，摘要末尾加一句「要通读可以派只读子 Agent 带着问题和这个 id 去读」；8–24 KiB 的落盘结果和不能委派时不加。
- 看板复核接口（L4）：`LeadEngineerAgent.runCrossVendorReview(scope, artifactPaths, { panelSize: 1 | 2, agent?, signal? })` 在主程的轮次之外跑一次复核（1 = `cross_vendor`，2 = `panel`），返回文字、用到的模型和是否同家族降级；不进主程历史，用量照常计入会话；跑完也算一次复核（之后导出不再提醒）。`estimateCrossVendorReview(...)` 在开跑前给卡片看：会用哪些模型、是否同家族降级、粗估输入 token（范围说明和文件的字符数 / 4，加每路 3000 的系统提示和工具说明，乘以路数；只算第一次请求）。桌面端卡片和接线是桌面端那一路的事，这里只给接口和事件。
- 审查时补（2026-12-23）：看板发起的复核和主程的轮次同时跑，所以只许只读子 Agent，能写的直接报错；返回和估算里的 `models` 写实际要用的 `provider/model`，不再是档案的别名（如 `reviewer`）。
- 测试：`tests/review-hooks.test.ts` 12 项：brief 里列出路径、不拷贝内容、反斜杠改正斜杠；各类坏路径；内联超 16 KiB 拒收、小片段照旧；没有复核时提醒、事件、调用照常执行；同样文件复核后不提醒；复核后文件变了列出增删改；宿主给不出指纹时提醒；能写的子 Agent 不算复核、别的工具不查指纹；大载荷提示（超 24 KiB 有、20 KB 没有、不能委派时没有）；用量记录带角色、`panel` 两路两个不同的 run id、合计和重新载入不变；看板接口的估算（单路、两路、坏路径、未知档案）、单路和两路复核、不进历史、算作复核、同家族降级报给卡片。另有两处已有测试的宿主调用列表多了 `workspace_fingerprints`（提升前比对、只读委派后记录）。变异对照 21 处都被抓到。
- 没验证：没用真实宿主和真实模型跑；指纹比对用的是宿主 `workspace_fingerprints` 的 `files`（可见工程文件），`.nexteda` 里的东西不在其中。

**没拿回结论的委派不算复核**（2026-12-25）

- 起因（用假模型端点实测，当时的 main）：复核子 Agent 最后一条消息没有文字时，`delegate()` 把空字符串当正常结果交回，`lastReview` 照样记下，导出前的提醒就没了。步数用完和同一调用连续失败的子 Agent 也一样（补测试后确认）。
- 现在：`runSubAgent` 的返回值在没做完时带 `unfinished`（原因、调用过的工具、途中写过的文字）：最后一条消息没有文字或只有空白、步数用完、连续失败熔断；2027-01-02 起还有时间到了没交报告、中途请求失败（见「子助手有时间上限」）。不靠比对固定回复文字来认。`delegate()` 对这种结果不更新 `lastReview`（原来的记录保留），工具结果 `is_error`，写明没做完和原因、工具名及次数、部分文字，说明不算复核、建议缩小范围或换模型再派。会写文件的子 Agent 没做完同样这样报。
- `panel`：和一路抛错时的处理一致。只要有一路拿回结论就算复核，没结论的那路在自己的小节里写明；两路都没有（没做完或抛错）才整个报错、不算复核。
- `runCrossVendorReview` 走同一个 `delegate()`，没做完返回 `{ error }`。桌面端现在没有调用它（`apps/` 下没有引用），所以没有界面改动；`error` 和这个接口原有的报错一样是英文，以后接卡片时要给中文说法。
- 验证：`tests/review-hooks.test.ts` 新增 9 项（空回复、空白回复、步数用完、熔断、保留上一次复核、`panel` 一路没结论、两路没结论、一路没结论一路抛错、看板接口返回错误），改之前全部失败。变异对照 12 处都被抓到。
- 没验证：没用真实模型跑过。只写了半句就停（比如撞到输出上限）但有文字的回复，仍按做完算。

**独立复核记进宿主证据**（#437，方案写于 2026-12-25）

上一节的「按本会话记」有三个问题：换会话就忘、任何只读委派都算、任一文件改了全作废。改成把复核结论记成一条宿主证据，按对象过期。

- **谁说了算**：证据多一个可选字段 `review`：`{role, model, independent, outcome, client}`。它**不在** `workspace_record_evidence` 的参数里，只能放在这次 `tools/call` 的 `_meta["io.nexteda/review"]` 上。模型只填得了 `arguments`（写 `review` 会被 `deny_unknown_fields` 拒收），运行时转发模型的调用时不带 `_meta`；只有运行时在复核子 Agent（干净上下文）结束时自己发的那次调用带。`client` 由宿主从 MCP `initialize` 的客户端名填，调用方给不了。
- **挡不住什么**：别的 MCP 客户端自己决定 `_meta` 里填什么，所以 `independent` 只在经 NextEDA 运行时时可信，看记录要连 `client` 一起看。也保证不了复核质量：主程写 brief，可以写得偏；同一家模型换个上下文仍有系统性偏爱。本机能跑脚本直接起一个宿主冒充运行时的情形不在这里防。
- **等级**：复核意见是模型的判断，来源只能是 `inference` 或 `unverified`（宿主拒绝别的来源带 `review`），所以 `verdict` 永远不是 `pass`：查出问题记 `fail`，没查出问题记 `unverified`，区别在 `review.outcome`（`no_issues`、`issues_found`、`incomplete`）。
- **哪些子 Agent 算复核**：档案 frontmatter `review: true`，内置 `reviewer` 有。它们多一个运行时自带的 `submit_review` 工具（subject、outcome、summary，可选 files、dependsOn），没调它就不记，也不算复核过。`dependsOn` 照 #357、#401：只抄工具给的；`files` 是委派时的 `artifactPaths` 加它自己列的。两样都没有就按整个工程过期。
- **高危节点**：改查 `workspace_list_evidence` 里 `review.independent` 为真的记录。没过期且 `outcome` 为 `no_issues` 的才算数；过期的、查出问题的都写进提醒（哪一条、为什么），宿主标了 `archived` 的除外。哪次复核答复了哪次，由宿主认（内容改过之后再复核，并且旧的点到的文件和对象都在里面），规则见 [证据体系重构](证据体系架构重构.md#修好的扔掉的不再提醒)，运行时不再自己判一遍。宿主列不出证据时退回本会话记录。
- **提升工作副本**：问的是「提升之后这些结论还成不成立」，所以带 `runId` 列证据（`workspace_list_evidence` 新增的可选参数）：副本的文件顶替工程里的同名文件再判过期。复核过工程、之后副本改了复核读过的内容，会提醒；复核的就是这份副本，不提醒，提升后记录照样有效。副本新增、改、删的文件还要在某条有效记录绑定的文件里（或那条是整个工程的）。
- **复核工作副本**：`submit_review` 有可选的 `runId`；`files` 或委派的 `artifactPaths` 里写了 `.nexteda/workcopy/<id>/…` 的，运行时自己换成工程路径加 `runId`，宿主绑定副本里的内容，不靠模型记得说。
- **限制**：制造导出和打包导出从参数看不出对应哪个设计文件，只要求有有效记录。记在副本上、后来副本被丢弃的复核，在工程上看是过期的，会被点名，直到有一条新的复核盖住它。
- 旧证据记录没有这个字段，照读；旧工程没有任何复核记录时和以前一样提醒。
- 验证：`tests/review-records.test.ts`、`testcases/lib/review.test.mjs`。变异对照（2026-12-26）：判定时不看过期、任何只读档案都算复核、记录时不带 `_meta`、改过的文件一律算覆盖，各自都有用例失败。
- 上一节的规则照旧：没做完的运行（空回复、步数或时间用完、熔断、中途请求失败）即使中途交过 `submit_review` 也不记；`panel` 里只记做完的那几路。

**长上下文路由保持不变**（[#312](https://github.com/Gred666/NextEDA/issues/312)，2026-12-22）

- 问题：`routing.longContext` 每轮按当前历史字数决定走不走长上下文模型。历史刚过阈值时切过去，折叠把它拉回阈值以下，下一轮又切回原模型，两个模型的提示缓存都打不中。
- 现在：主程（`lead` / `default` 角色、没指定模型时）有一轮真正发给了长上下文模型，之后的主程轮次都留在它上面，折叠后也不切回；`longContext.sticky: false` 关掉，行为和以前一样。只看字数的 `resolveRoleTarget` 查询不会让它留下；别的角色和指定了模型的调用不受影响。留下之后，`contextWindowFor` 按长上下文模型的窗口算折叠水位（和 #238 一致）。
- 路由器用完之前不回到按字数；`isLongContextLatched()` 查当前状态。
- 状态存在路由器里，桌面端每个会话一个路由器（桌面端现在不配置 `longContext`，不受影响）。
- 测试：`tests/long-context-sticky.test.ts` 5 项：历史在阈值上下来回只切一次；关掉粘性时每轮按字数；只查询不留下、别的角色和指定模型不受影响；留下后按长模型的窗口折叠；主程折叠后仍留在长模型上。

**Qwen 显式缓存**（#315，2026-12-22）

先对照百炼官方文档核实（2026-12-22 读）：[上下文缓存](https://help.aliyun.com/zh/model-studio/context-cache)（页面 2026-12-17 更新）、[Qwen4 的自动缓存与断点](https://help.aliyun.com/zh/model-studio/explicit-cache-qwen4)（2026-12-03）、[Chat Completions 参数](https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions)（2026-12-18）、[显式缓存最佳实践](https://help.aliyun.com/zh/model-studio/explicit-cache-guide)（2026-10-10）。要点：

- 显式缓存最少 1024 token，默认 TTL 5 分钟、命中续期；一条请求最多 4 个断点，超出的只留最后 4 个；每个断点最多往前找 20 个内容块。创建一般按输入价 125%，命中一般 10%；**qwen4-max、qwen4-35b-a3b 的创建与命中价、qwen3.8-max 的命中价、qwen3.8-flash 的创建与命中价都按控制台价目表**，Qwen4 页另写 5 分钟创建约 125%、1 小时创建约 200%。
- Chat Completions：**两份官方页说法不一**。参数页只在 user 消息下列了 `cache_control`（content 改成数组），并写 tool 消息的 `content`「必须为字符串」；上下文缓存页却写 system、user、assistant、tool 四种消息都能标，「并行工具调用」一节的示例就把 tool 消息的 content 写成数组、在最后一块上标 `cache_control`。没有密钥，哪份对未验证（记到 #258）。一条请求要么显式要么隐式，二者互斥（两页一致）。
- qwen4-max、qwen4-35b-a3b（加 kimi-k3.1-pro、kimi-k3）另有**自动断点**：顶层 `prompt_cache_options`，`mode: "implicit"`，系统在输入末尾设断点；`ttl` 可选 `5m` / `1h`，整条请求一个。手动断点在这几种模型上叫 `prompt_cache_breakpoint`，旧的 `cache_control` 仍接受。
- Anthropic 兼容端点：`cache_control` 写在 `system` 或消息内容上，可带 `ttl`（Qwen4、Kimi）；上下文缓存页写「在工具定义中添加缓存标记会被忽略」。
- 用量：Chat Completions 的 `prompt_tokens_details.cached_tokens`（读）和 `cache_write_tokens` / `cache_creation_input_tokens`（写，**同一个数，不能相加**），另有 `cache_creation` 按 TTL 拆成 `ephemeral_5m_input_tokens` / `ephemeral_1h_input_tokens`，两者之和等于创建数；Anthropic 兼容端点是 `cache_read_input_tokens` / `cache_creation_input_tokens`。

做法：

- **qwen4-max、qwen4-35b-a3b（桌面端默认就是 qwen4-max）走 Chat Completions 时发自动断点**：`ChatCompletionsCompat.autoPromptCacheModels` 按模型名前缀匹配（带日期的快照也算），内置 `qwen` 厂商登记这两个。断点在输入末尾，Agent 的工具往返（tool 消息）也被覆盖，不用管 tool 消息能不能手动标。`promptCache: false` 不发；`promptCacheTtl: "1h"` 时带 `ttl: "1h"`，`5m` / `mixed` / 不给都不带（用端点默认的 5 分钟；一条请求只能一个 TTL，所以没有 mixed）。桌面端主程给的是 `1h`，所以桌面端的 qwen4-max 用 1 小时缓存（创建约 200%）；`apps/desktop/src/worker/target.ts` 的注释还写着「兼容端点一律 5 分钟」，留给改桌面端的人顺手改。
- **其它 Qwen 模型保持隐式缓存，不加标记**：一加标记这条请求就不再走隐式缓存；若参数页说得对、tool 消息标不到，Agent 一轮里大量的工具往返就既没显式也没隐式缓存，比现在贵。若上下文缓存页说得对、tool 消息能标，在消息尾标一个显式断点（命中 10%、写 125%）在历史超过新增量约 2.5 倍时就比隐式（命中约 20%，还不保证命中）省，值得做。两页矛盾、没有密钥实测，先不动现状，只靠前缀字节稳定（PR 2），在 #258 实测 tool 消息能不能标后再定。
- **Anthropic 兼容端点（`qwen-anthropic`）复用现有断点**：`system` 与消息尾（含 `tool_result`）照旧标，**不再标工具定义**（文档写标了会被忽略；「`tools` 参数的内容会作为 System Prompt 的一部分参与缓存」，`system` 的标记已覆盖工具），共 2 个；不带 `ttl`，和其它兼容端点一样。
- 用量解码：Chat Completions 增加 `cacheCreationTokens`，取 `cache_write_tokens`、`cache_creation_input_tokens` 里第一个有的，不相加；流式与非流式都走这里。

验证：新增 `tests/qwen-cache.test.ts` 16 项（经官方 SDK 打本机假百炼，流式与非流式）：qwen4-max 两次请求（用户提问、工具往返）都带自动断点且没有任何手动标记；qwen4-35b-a3b 与带日期快照；两次请求除追加的消息外逐字节相同；四种 TTL 取值；关掉缓存不发；写入量两种名字同时出现只算一次（流式、非流式各一）、只有 `cache_creation_input_tokens`（参数页通用写法）也能解出；qwen3.7-plus 不加任何标记；别家厂商用同名模型不带；Anthropic 兼容端点标 `system` 与尾部 `tool_result`、不标工具、不超过 4 个、要 1h 也不带 `ttl`，Anthropic 本家仍标工具。变异对照 9 项全部被杀：不发自动断点、无视 `promptCache: false`、TTL 恒为 1h、TTL 从不带、对所有 Qwen 模型都发、写入量两个名字相加、只认 `cache_write_tokens`、`qwen-anthropic` 照旧标工具、谁都不标工具。

**未验证**：没有百炼密钥，真实命中率、自动断点是否真的覆盖工具往返、`cache_write_tokens` 的实际取值、其它 Qwen 模型的 tool 消息能不能标 `cache_control`，都没有在线数字，记到 #258。小于 1024 token 的前缀官方说不缓存、请求照常成功（Qwen4 页面）；其它模型页没写，这里也不给它们发标记。

**PR 4：锚定设计契约**（`src/pinned-contract.ts`；叠在 PR 3 之上）

- `loadPinnedContract`：读项目根的 `project.md`、`decisions.md`、`verification.md`（按这个顺序，缺哪份跳过哪份），拼成系统提示末尾的一节「Pinned design contract」，开头声明这是项目所有者写的需求与决策、不能授予权限或改变安全规则。换行统一成 `\n`，所以 Windows 与 Linux 编辑、多几个空行都不算改动；先抹密钥再截、再比，免得截剩半把密钥认不出来；目录、符号链接、路径里带 `/`、`\`、`..` 的名字一律不读。
- `project.md` 与 `decisions.md` 各最多放 6000 字符、`verification.md` 2000，按整行截（一行就占去大半的，从行中间截）。`project.md` 留开头；另两份是一条条往后加的，留开头四分之一和最新的四分之三。没放进去的写明多少字、里面有哪几条 `[R-3]`、`[D-2]`（连着的写成 `D-4 to D-9`，不然一万条的日志光编号就有几万字），叫模型先去读（#659 第 1 条：原来一律留开头，最新的决定和实测反而被切掉）。
- **会话中途改了文档，系统提示不动**（[#659](https://github.com/Gred666/NextEDA/issues/659) 第 2 条，2027-01-01 改）：每个用户轮开头重读一次，变了就在这句话末尾附一段 `[contract_update <编号>]`，写哪份文档从第几行起、原来是什么、现在是什么。界面不显示这一段。整理历史时缓存本来就要重写，那时把最新的文档并进系统提示，去掉这些段；整理的那次请求没成功，两样都不动。模型知道到哪一版，从历史里最后一段的编号读出来，所以一句话没发成、被收回，下次会再说一遍。重开会话时系统提示用最新的；历史里的旧段已经过时就补一句「以系统提示为准」。
- 不可信/只读项目不锚定：那里的文字不能获得系统提示的权威（`policy.isUntrustedReadonly()`）。`pinnedContract: false` 关闭。
- **子 Agent、独立复核、流程的每一步只看得到 `project.md`**（#659 第 3 条，2027-01-01 改；原来三份都不给）：那是用户写的要求，不知道就会漏查。`decisions.md` 和 `verification.md` 是别人的结论，复核员先看了就不会自己去查，所以不给；要用的写进 brief。单独调用的 `runIndependentReview` 没有项目目录，只看传进去的材料。
- 与 #237 设想的差别：编号是运行时对三份全文自算的 SHA-256 的开头，没有和 Rust 宿主的指纹机制对齐（宿主那套是整个工作区的增量指纹，不暴露单文件内容哈希给 MCP）。

验证：`tests/pinned-contract.test.ts` 27 项（文件符号链接一条在本机 Windows 无权创建时直接跳过，Ubuntu CI 才真正执行）。改坏 21 处都有测试没过；审查时又改坏 23 处，也都抓到。

另跑过一个不入库的随机对拍（2027-01-01，150 场对话，随机改、删、重建文档，随机断线、停下、整理、重开）：按系统提示加更新段推出模型以为的文档，和磁盘上的比，近 5000 次请求一次不差；不整理时系统提示一次没变。

实测（2027-01-01，本机，假模型，30 句话、中途改 6 次 `decisions.md`；按「工具、系统提示、历史」的顺序逐字节比相邻两次请求，不是厂商账单）：和上一次不同、缓存用不上的部分从 20.4% 降到 5.7%。**没验的**：真实模型看到更新段以后是不是照新的做。

**PR 5：技能包目录**（`src/pack-catalog.ts`，#254 的接口缺口；桌面端 Worker 接入）

核实 #254 评论里的说法：对。`lead` profile 没有 `skills`，`agent-worker.ts` 原先没传 `skillsMarkdown`，主程看不到 `nexteda://pack/...`；宿主 `list_resources` 已按清单列出每个 `kind: pack` 插件的 `files`（名字是 `<pluginId>:<相对路径>`），`pack_read` 在只读模式也放行。不用改 `crates/host`。

- `buildPackCatalog(host)`：从 `listResources()` 取出严格匹配 `nexteda://pack/<id>/(skills|pitfalls)/<文件>.(md|json)` 的项（别的包文件如 `process-capabilities.json`、工程文档、状态都不收；路径带空格、`..`、换行的 URI 丢掉），按 pluginId、路径的码元顺序排序，读每份取「首个一级标题」和「适用场景」那一行（反例库取各条 `category` 去重排序成主题，加条数），拼成一节紧凑目录。约 1760 字符（当前仓库 3 个包 9 份文件；2026-12-22 用真实宿主和仓库里的包实测）。
- 放进 `LeadEngineerAgent` 的 `skillsMarkdown`，即系统提示词的静态部分；每个会话连上宿主后取一次，同一内容字节不变，不含时间、随机数、绝对路径，不破坏提示缓存（排序是为了宿主列表顺序漂移时前缀不变）。正文不进前缀，目录里写明「用到相关内容前先 `pack_read`，别凭印象答，用了要点名文件」。
- 包里的文字是外部内容：只摘一行标题和一句适用场景，压成单行、去控制字符与零宽、双向控制字符、截断（标题 60、一句话 120 字符），再用 JSON 字符串引起来；目录开头写明引号里是资料不是指令。上限：30 份、5000 字符，超出的整条丢弃并写一句「还有 N 份，用 `plugins_list` 查」。取不到（宿主不回应超过 5 秒、列表失败）返回空串，会话照常。
- 没有包时系统提示不出现这一节。

验证：`tests/pack-catalog.test.ts` 8 项（排序与筛选、列表顺序不同字节相同而内容变了字节就变、没包/宿主失败/卡住返回空、单文件读失败、条数与字符上限、把包文字当数据、主程请求里前缀四次请求逐字节相同且会话记录里有真实的 `pack_read` 及包文件原文）；桌面端 e2e（`e2e/host.spec.ts`，真实宿主二进制）：系统提示含目录且不含正文、每个请求的系统提示相同、`.nexteda/sessions/desktop.jsonl` 里有对 `skills/03-i2c-and-sensors.md` 的 `pack_read` 和原文。变异对照：去掉排序、去掉不可见字符清洗、去掉条数/字符上限、去掉 Worker 里的 `skillsMarkdown` 传入，各自对应的测试失败。**未验证**：真实模型是否按目录主动去读（e2e 的网关是脚本化的，只证明路径通了）；这一条留给用例 1 的真模型实跑。

**MCP 图片块与会话里的图片**（#313，2026-12-22）

- **透传**：`StdioMcpClient.callTool` 把 MCP 的 `image` 内容块收进 `HostToolResult.images`（`mimeType` 与 base64），原先这些块被静默丢掉。主程与子 Agent 的宿主工具结果在文字后面接上对应的 `image` 块，四条线路的编码器本来就会把工具结果里的图片发出去。单张解码后超过 5 MiB（Anthropic 的单图上限，`MAX_TOOL_IMAGE_BYTES`）的不附图，换成一句「image not attached: …MiB is over the 5.0 MiB limit」。
- **不收图的模型**：`ProviderConfig.imageInputModels` 列出收图的模型名前缀；列了而当前模型不在其中时，请求里的每张图都换成「[image not sent: model … takes no image input (image/png, sha256 …)]」，并经 `ModelTurnInput.onImagesWithheld` 发出 `images_withheld` 事件（角色、厂商、模型、张数），模型和看板都知道图没发出去，不会悄悄丢掉。没列的厂商当作都收图。内置 `deepseek` 与 `deepseek-anthropic` 只列 `deepseek-flash`、`deepseek-v4-flash`（[DeepSeek 看图文档](https://api-docs.deepseek.com/guides/vision)，2026-12-22 读：只写了 Flash 收图），所以 `deepseek-v4-pro` 走这条。换法放在传输层：路由换到备用模型时按实际发出的那个模型判断。
- **会话文件**：`JsonlSessionStore` 写记录时把图片字节写到 `<项目>/.nexteda/images/<sha256>.<扩展名>`（同一张只写一次；先写临时文件再改名，写到一半被打断不会在正式文件名下留半截，已有文件的字节对不上哈希就重写），记录里只留 `media_type`、`sha256`、`path`，不再有 base64；读回时按哈希**重建**文件名（不信记录里的 `path`），读出后再核一次 SHA-256，文件缺失、被改、目录是符号链接都换成「[image unavailable: …]」，会话照常续上。旧会话里内联的 base64 原样读回。
- **折叠**：只有越过高水位折叠时，保留下来的消息里**模型已经回过话的图**（后面跟着助手消息）才换成「[inspected image: .nexteda/images/<sha256>.png]」；最新一轮用户消息里还没看过的图保留。高水位以下历史照旧只追加，前缀不变。

验证：新增 `tests/mcp-images.test.ts` 12 项：真实 stdio MCP 服务端返回两张图与文字；图经宿主工具结果到达模型请求、会话文件里没有 base64 而 `.nexteda/images/` 里是原字节、重启续接读回原图；超限图换成说明；同一张图写一次、压缩记录也外置、写坏的文件下次保存时重写；文件被改、缺失、记录里的 `path` 被改成项目里别的文件时都只给说明；旧会话内联图照常读；`deepseek-v4-pro` 的请求里没有图、有说明、发出事件（直接调用与经路由器各一），`deepseek-flash` 照常带图；登记表按厂商判断；高水位以下图片不动，折叠后看过的图变占位、没看过的保留。变异对照 13 项全部被杀：客户端丢图、主程丢图、不限大小、会话记录留 base64、压缩记录留 base64、不核哈希、信记录里的路径、不替换不收图模型的图、不发事件、路由器丢回调、折叠不换占位、连没看过的也换、DeepSeek 名单放宽到所有模型。

没做：~~宿主与插件这一侧「工具优先返回文件路径与尺寸，模型按需加载」（现有插件把渲染图作为 `resource_link` 返回，运行时不会自动读进来给模型）~~（**更正 2026-12-23**：运行时这一侧已做，见下一节「模型打开自己画的图」）；`.nexteda/images/` 的清理；只读或不可信项目照旧不写会话（`sessionStore` 在那里本来就不写）。用户直接贴进来的图同样走「不收图的模型」那条，但桌面端现在没有贴图入口。

**模型打开自己画的图**（#313 剩下的一项，2026-12-23）

`jlceda_render_visuals` 这类工具把渲染图作为 `resource_link` 返回，原先运行时只把链接记进 `resourceLinks`，模型看不到图，画得好不好、位号压没压住只能猜。

- **列出链接**：宿主工具结果里的 `nexteda://run/<插件>/<运行编号>/<文件>` 链接，接在结果文字后面列成「[linked files]」一段（最多 40 条，带 MIME 类型），不进落盘闸门。别的 URI（`nexteda://workspace/…` 等）不列。宿主把插件工具命名为 `<插件 slug>__<工具>`，给它的运行链接用同一个 slug；链接的 slug 和这次调用的工具对不上的（插件在自己结果里写了别家插件运行的链接），不是宿主给的，不列、也打不开，免得一个插件把模型引去读另一个插件的文件（审查时补，2026-12-23）。这一段还告诉模型：别的插件工具要路径时，把链接（或上一级文件夹的链接）直接填进去，宿主会换成实际路径（#365，2026-12-24，[插件规范](插件规范.md) 第六节）。
- **`open_image` 工具**（`src/run-images.ts`）：只收这次对话里宿主列过的运行文件链接，经宿主的 `resources/read` 读取；没列过的、别的运行、`..`、带查询串、`file://` 一律拒绝，而且不去问宿主。宿主本身也只认它登记过、还没被清掉的运行文件（实测伪造的运行编号返回 `-32002 never written or pruned`）。宿主连接不能读资源时不提供这个工具，列链接时也不提示。
- **不自动塞图**：工具结果只列链接，模型要看才读。默认把长边缩到 1568 像素（按块平均，不是取样）；`maxSide` 可再小，最低 64；`region` 按原图像素裁一块，裁出的部分不超过上限时原样不缩，用来看清位号。结果文字写明原图尺寸、看的范围和缩放比例，方便模型换算坐标。
- **格式**：PNG 用运行时自带的读写器（`src/png.ts`，只用 Node 自带的 zlib，不加依赖）：读所有非隔行 PNG（灰度、RGB、调色板、带透明，1/2/4/8/16 位），核对每个块的 CRC，输出 8 位 RGBA PNG；超过 6400 万像素不解；图像数据最多解压到文件头所需的字节数，多出的报错，因为宿主给的文件可到 64 MiB，压缩炸弹能解出几 GB 把进程撑垮（审查时补，2026-12-23）。JPEG、GIF、WebP 不能裁、不能缩，不超过 5 MiB 时原样给；SVG 是文字，回一句「这是 SVG 图，请打开旁边的 PNG」。缩完仍超过 5 MiB 的让模型裁一块再看。
- **复核角色**：子 Agent 和主程共用同一份链接清单，复核用的只读子 Agent 能打开主程工具画出的图，同样只限这些链接。
- **不收图的模型**：打开的图和其它图片一样，按 #342 的做法换成说明并发出 `images_withheld`。

验证：新增 `tests/open-image.test.ts` 26 项（审查时加 1 项压缩炸弹；越权链接一项加上别家插件运行的链接，渲染工具改用宿主的真实命名）。PNG 读取用一个独立的 Python 写出器（`tests/fixtures/make-png-fixtures.py`，只用 struct 与 zlib）生成 13 种颜色类型与位深组合的图，每种都用到 5 种行滤波，逐字节对照期望的 RGBA；读一张真实截图再写回无损；坏签名、坏 CRC、截断都报错；按块平均与裁剪越界。主程：渲染后列出运行文件、不列别的 URI、不读也不附图；3000×1200 的图默认缩成 1568×627，指定区域 60×60 原样不缩、10×10 的红块边缘清楚；`maxSide` 生效；5 种越权链接全被拒且宿主没被调用；SVG 给说明；宿主不能读资源时不提供工具。复核子 Agent 在干净上下文里打开主程的图、打不开别的运行。`deepseek-v4-pro` 的请求里没有图、有说明、有事件。变异对照 12 处全部被杀：任何 URI 都算运行文件、没列过的运行文件也能开、不缩、忽略区域、子 Agent 用自己的空清单、不列链接、连别的 URI 也列、宿主不能读资源也提供工具、平均算错、Paeth 预测写错、16 位丢低字节、不核 CRC。

经真宿主（debug 构建，Node 26 拉起插件）：一个临时进程插件把一张真实的 2160×1350 截图写进运行目录，钉住后由主程调用，结果里列出 `nexteda://run/test_render/<运行编号>/render/page1.png`；`open_image` 拿到缩成 1568×980 的图，`region` 0,0,400×300 原样给出；把运行编号换成伪造的，运行时拒绝，直接问宿主也被拒。

真实的 `jlceda_render_visuals`（2026-12-24 补验，Windows 11，嘉立创 4.1.128 隐藏运行，用例 1 的临时副本，debug 宿主，模型是脚本）：主程调渲染工具，结果里列出 `pcb-pdf.pdf`、`schematic-png.png`、`schematic-svg.svg` 三个运行链接。`open_image` 打开原理图 PNG（2048×1145，311 KB），拿到缩成 1568×877 的图；`region` 600,300,500×400 原样给出，位号、引脚名和网络名都看得清。

**说过的话、做过的步骤另记一份**（alma 借鉴第 10 项，2026-12-26；步骤 2027-01-01）

- 历史是给模型的，整理后开头是交接单；界面要的是说过什么。`getTranscript()` 返回另记的一份：用户和助手的文字按顺序排，整理过的地方插一条 `fold`，提醒过的地方插一条 `nudge`（见「说了要做却停下，提醒一次」）。思考、图片不进。没有会话文件（只读项目）时也记，刷新窗口不丢。
- 主程的每次工具调用是一条 `step`：工具名、参数、结果。参数和结果各留开头 4000 字，和进行中发给界面的一样长。停止时还没有结果的、没轮到跑的，没有 `result`。写在结果后面只给模型看的步数提醒不进。子助手和批量脚本里面的每一步不在会话文件里，所以只有派出去、跑脚本的那一条。
- 载入时 `JsonlSessionStore.load()` 在读记录的同一遍里建好它，不多读文件。
- 一个坑：新的一句话刚好触发整理时，它不单独写一条消息记录，只在那条 `compaction` 记录的快照末尾（可能和交接单在同一条消息里；上一轮停在工具中间的话，还和工具结果在一起）。读法：交接单开头的 `fold N` 比前面见过的大，才是一次新整理，取快照最后一条用户消息里除交接单以外的文字，不取工具结果（可能是修复时补给模型看的），也不取已经有自己那条记录的话：助手干活时说的当场就记了，快照里又有一份（见「助手干活时说的话」）。修复会话写的快照编号不变，什么都不加。
- 实测加上步骤以后的 `load()` 和抹密钥（2027-01-01，本机，9 次中位数，改前 → 改后）：200 轮、2000 步、17.9 MB，251 → 309 ms。每条记录只抹一遍密钥，抹两遍要 484 ms。
- 实测 `load()`（2026-12-26，只记话的时候；中位数，改前 → 改后）：142 条 2.6–2.9 → 3.7–3.9 ms；2000 条 18.6 MB 79–89 → 71–80 ms；2000 句纯对话 4.1–4.6 → 4.9–5.7 ms。
- 发给模型的请求和写进会话文件的内容没变：同一段固定对话（20 多轮、多次整理、中途停止、阶段交接）改前改后逐字节相同（本机脚本，时间戳和原文编号抹掉后比）；仓库里的 `tests/transcript.test.ts` 另守住请求和记录的顺序。

**折叠掉的原文能找回**（alma 借鉴第 9 项，2026-12-26）

- 起因：交接单只摘了请求、结论和错误。用户给过的数值、工具结果里的型号在折叠后模型看不到，原文虽在会话文件里，模型读不了。
- 调研：只要「字面词、同一段、带偏移」，偏移要能直接给 `read_tool_output` 续读。正则几十行就够，没有引入检索库，也没有做库的对比实测。数值的多种写法（4.7k、4k7、4.7 kΩ）本项不归一。
- 做法：折叠时，把要折掉的消息写成一份文本（谁说的、工具名和截到 500 字符的参数、历史里的结果原样），经 `ToolOutputGate` 存到 `tool-outputs/<会话>/fold-<内容哈希>.txt`。思考块和图片字节不进。写之前再过一遍脱敏（消息进历史之后才知道的密钥也藏掉），在截短参数之前做。
- 交接单多一节，列出编号和怎么搜，最多 12 个（小窗口按比例减少，最少 2 个）。每份原文开头写着它之前的编号，所以从单子上掉下去的也能顺着找到。编号由内容决定，写进单子后不变。
- `read_tool_output` 加 `query`：不分大小写，所有词要出现在同一行的 400 字符内（一行的网表 JSON 也只回相关那一段）；最多 20 处，带偏移和前后各 80 字符，写明一共几处，总长受 `limit`（默认 8000）限制。有的词全文都没有时直接说是哪个词。对落盘的工具结果、`read_run_file` 读的运行文件同样可用。
- 只有能调 `read_tool_output` 的 Agent 才写（主程、子 Agent 一样）。写失败或只读且没有缓存目录：照常折叠，单子上写明原文没能保存。只读目录规则和落盘结果相同。
- 这步模型请求若失败，历史不变，已写的文件留着不用。

实测（`tests/fold-archive.test.ts` 12 项；另用构建产物和脚本假模型跑了一次，Windows 11，Node）：

| 量什么 | 结果 |
|---|---|
| 12 条只在工具结果里的事实，折叠后用 `query` 找 | 12/12，每次回答 44 至 51 token |
| 交接单里多出的部分 | 一个编号约 18 token；8 个编号连标题 187 token（字节数 / 3 估算） |
| 527 KB 单行网表里找一个网络 | 1 次，92 token，2 ms；常见词 4499 处，19 ms。4 MB 文件最坏（六七个常见词）约 0.1 s |
| 200 轮、约 1.36 MB 工具结果的会话写了多少 | 8 个文件，共 1.28 MB，大致等于被折掉的历史 |

**不清理**：`.nexteda/tool-outputs` 目前没有任何地方删它，长项目只增不减；桌面端固定用会话号 `desktop`，都落在一个目录。本项没有加清理。

没做和没验证的：没用真实模型，不知道它会不会主动去搜；没跑打包后的桌面端。`query` 不归一数值写法，也不能翻页。内存里的历史和交接单不会因为后来才知道的密钥重新脱敏（重开会话时会），本项只保证写出的原文干净。

## 模型配置数据：思考档位、模型列表、上下文、用量

来由（用户 2026-12-23）：模型配置「丑透了，也没有上下文选择、缓存命中、思考强度啥的，不能学Claude、pi、codex这些吗」。界面样稿另行确认；这里只定运行时给界面哪些数据。

### 调研：各家的思考档位（2026-12-24 查官方文档，没有密钥，真实接口一律未验证）

| 模型 | 支持的档 | 默认 | 出处 |
|---|---|---|---|
| Claude Fable 5.x、Opus 5、Opus 4.7/4.8、Sonnet 5、Sonnet 5.5 | low medium high xhigh max | high | [Effort](https://platform.claude.com/docs/en/build-with-claude/effort) |
| Claude Opus 5.5、Opus 5.6、Sonnet 5.6、Haiku 5.5 | low medium high xhigh max | medium | 同上 |
| Claude Opus 4.6、Sonnet 4.6 | low medium high max | high | 同上 |
| Claude Opus 4.5 | low medium high | high | 同上（未列 xhigh、max） |
| `deepseek-flash`、`deepseek-v4-pro` | none low high max | high | [Thinking Mode](https://api-docs.deepseek.com/guides/thinking_mode)、[List Models](https://api-docs.deepseek.com/api/list-models)。服务端另把 minimal→low、medium/xhigh→high、ultra→max |
| `qwen4-max`、`qwen4-35b-a3b` | none low high xhigh | high | [百炼 Chat 接口](https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions)。服务端把 medium→high、max→xhigh |
| `qwen3.8-*`（max、flash、27b 等） | none low medium xhigh | xhigh | 同上。服务端把 high、max→xhigh |
| `gpt-6.3-astra` | low medium high xhigh max | medium | [推理指南](https://developers.openai.com/api/docs/guides/reasoning)、[模型页](https://developers.openai.com/api/docs/models/gpt-6.3-astra) |
| `gpt-6.1-terra`、`gpt-6-luna` | none low medium high xhigh max | medium | [terra](https://developers.openai.com/api/docs/models/gpt-6.1-terra)、[luna](https://developers.openai.com/api/docs/models/gpt-6-luna) |
| `gemini-4-carbon`、`gemini-3.8-flash` | low medium high | medium | [Thinking](https://aistudio.google.com/docs/thinking)（页面写的是 `thinking_level`，`generateContent` 的 `thinkingLevel` 同值为推断） |
| `gemini-4-neon`、`gemini-4-hydrogen` | low medium high xhigh | high | 同上 |
| `gemini-helium` | minimal low medium high xhigh | high | 同上 |
| `gemini-3.6-flash` | minimal low medium high | medium | 同上 |
| `gemini-3.5-flash-lite`、`gemini-3.1-flash-lite` | minimal low medium high | minimal | 同上 |
| `gemini-3-flash-preview` | minimal low medium high | high | 同上 |
| `gemini-3.1-pro-preview` | low medium high | high | 同上 |
| `gemini-3-pro-preview` | low high | high | 同上 |

表里没有的模型（自定义端点、网关、别的版本）：档位记为**未知**，原样发用户选的档，服务端拒绝就把错误给用户。

接口能给什么：

| 厂商 | 列表接口 | 上下文上限 | 档位 |
|---|---|---|---|
| Anthropic | `GET /v1/models`（`x-api-key`、`anthropic-version`，`after_id` 翻页） | `max_input_tokens` | `capabilities.effort`；不给默认档 |
| OpenAI | `GET /v1/models` | 不给（只有 id、created、owned_by、shutdown_date） | 不给 |
| Gemini | `GET /v1beta/models`（`x-goog-api-key`，`pageToken` 翻页） | `inputTokenLimit` | 只有 `thinking` 布尔值 |
| DeepSeek | `GET /models` | `context_window` | `effort.supported_levels`（不含 none）、`effort.default_level` |
| 百炼兼容端 | `GET /models` | 不给 | 不给 |

### 做法

**PR 1：档位跟着模型走**
- `models/catalog.ts`：上表做成数据，每行带出处和查询日期。`modelEffort(provider, model)` 返回 `{ levels, default, source }` 或 `undefined`。来源顺序：列表接口给的 > 表 > 未知。
- `ReasoningEffort` 扩成 `none|minimal|low|medium|high|xhigh|max`，`provider/model#effort` 都认。
- 发请求前核对一次：档位支持就原样发；不支持但**厂商文档写明了它等于哪一档**（DeepSeek、百炼的别名），发那一档，并发一个 `effort_adjusted {requested, sent}` 事件（每个模型只说一次）；没有写明的（如 `gemini-3-pro-preview` 选 medium、Claude Opus 4.6 选 xhigh）直接报错，列出支持的档。
- 旧设置里的 low/medium/high 原样读出。DeepSeek、qwen4 上的旧 medium 走别名那条，行为和现在一样，只是现在会说出来。
- `none`：DeepSeek 发 `thinking:{type:"disabled"}`，百炼发 `enable_thinking:false`，OpenAI 发 `reasoning.effort:"none"`，都不再发别的档位字段。Claude 没有 none 档，本次不加「关思考」开关。
- Claude 模型接口说不支持 effort 时不发 `output_config`，说不支持 adaptive 时不发 `thinking`（现在两个都无条件发）。

**PR 2：模型列表和上下文上限**
- `models/discovery.ts` 增加 Anthropic、OpenAI、Gemini 官方接口；DeepSeek 读 `context_window`、`effort`、`input_modalities`。返回 `{ models, filtered, error? }`，失败写明原因（没有密钥、HTTP 状态、超时、返回格式不对），手输模型名照常可用。
- 筛掉不能对话的：有能力字段的看字段（Gemini 要有 `generateContent`，DeepSeek、OpenRouter 要能输出 text）；没有字段的按名字去掉 embedding、tts、transcribe、whisper、audio、realtime、live、image、moderation、rerank、asr、video。Gemini 的画图和语音模型也带 `generateContent`，同样按名字去。被去掉几个记在 `filtered` 里，不是悄悄消失。
- 上限（2026-12-24 定）：用户选的「上下文」就是整理前最多能用到多少，不超过模型窗口；界面上限、圆环分母、实际触发点是同一个数。没选时取模型窗口和 256K 里小的那个（比 Claude Code 在百万窗口上约 400K 的默认保守，用户按量付费）。触发点在上限下面留余量，余量按实测定并写明算法；128K 以下的窗口沿用现在的 60%。参照：[Claude Code 的上下文窗口与自动整理](https://code.claude.com/docs/en/model-config)、pi 的 `compaction.reserveTokens`。用现有的 200 轮模拟跑 256K 和 1M，确认不超窗口、原始需求不丢，并给出 80K 与 256K 两种设置的总输入和缓存命中对比。
- 窗口从哪来：用户声明 > 接口给的 > 表里官方模型页的数（OpenAI 写最大输入 922,000，不是总窗口 1,050,000）。
- 给界面：`{ limit, limitSource, usedTokens, foldAtTokens }`。`usedTokens` 是主程最近一次请求的输入加输出。
- 桌面协议加 `models/list` 请求和 `models` 回答。Worker 里只有**已保存**密钥的厂商能列；刚输入还没保存的密钥列不了（要主进程配合，本次不做）。

**PR 3：用量和事件**
- `usage` 带上 `role`、`scope: "lead"|"subagent"`、缓存读、缓存写、思考 token，和会话累计。子助手用量写进会话文件已有的 `usage` 记录，重开后累计不丢。
- 命中率 = 缓存读 ÷ 全部输入。只把**给了缓存读数**的请求算进分子分母；一次都没给就是「未知」，不是 0。缓存写不算命中。
- 传到界面的事件：整理摘要、上限被调低、图片没发出去、可选参数被去掉、档位被换。`model_switched`、子助手开始和结束只在运行时里（2027-01-01 起不传）：桌面端没配备用模型，一场对话里不会换；子助手做的每一步已经单独列出来。只传字段，不带界面文字。

### 实现记录

PR 1（思考档位），`models/effort.ts`：

- 表和核对见上；`gpt-6.2-sol` 只有搜索摘要，没进表，按未知处理。Gemini 那几行的「`thinkingLevel` 与文档的 `thinking_level` 同值」是推断。
- 「连接本身发不出档位」也算结果：Ollama 原生线路，以及没写明支持 `reasoning_effort` 的 chat-completions 端点（网关、Kimi、MiniMax、自定义端点、`qwen3.7` 等），`levels` 为空。以前是默默不发，现在每个模型说一次。
- 别的模型接手主程的档位（子助手、备用路线、长上下文路线）时，那个档不是为它选的：没有就用它的默认档并说明，不让整轮失败。
- 档位不对时发请求前就报错，列出能选的档；桌面端翻成中文并指到设置。
- 行为变化：`deepseek` 和 `qwen4` 上选 medium，请求里现在写的是 `high`（厂商本来就按 high 处理），`testcases/` 的运行记录里同样如此。
- 验证：`tests/effort.test.ts` 用本地假端点核对四种线路的请求体；全部没有用真实密钥验证。档位和默认档交给界面的数据随 PR 2 一起发。
- 设置里能存的档位仍是 low、medium、high（界面改版时放开）。

## 上下文上限与折叠水位（2026-12-24）

来由：用户 2026-12-23 要「上下文选择」。以前任何大窗口都在 80K 就整理历史，选了 1M 也一样，这个选项等于没有。

参照：[Claude Code 的上下文窗口与自动整理](https://code.claude.com/docs/en/model-config)（百万窗口模型默认约 400K 才整理，用户可调）；pi 剩 16384 token 时整理（`compaction.reserveTokens`）。

做法（`compaction.ts` 的 `resolveWaterMarks`）：

| 情况 | 整理触发点 |
| --- | --- |
| 模型窗口 ≥ 128K | 用户选的上下文（没选是 256K），且不超过 窗口 − 一次回复（默认 8192；Messages 接口按它实际要的 `max_tokens`）− 12000 |
| 模型窗口 < 128K | 窗口的 60%（最多 80K），用户选得更小就用选的 |
| 窗口不知道、用户选了 | 选的值当窗口（运行时登记表里） |
| 两样都不知道 | 80K |

- 用户选的值记在 `ProviderConfig.contextLimits`，和模型窗口分开；Ollama 的 `num_ctx` 取两者小的。
- 低水位仍是高水位的 3/8。交接单跟着放大：条数和每节总长最多到 4 倍，单条长度不变。
- 余量 12000 是推算，不是实测：一次请求发出前会量大小，但上一次回复之后新增的部分只能按字节估；单个工具结果内联最多 8 KiB（约 2.7K token），并行 8 个、估少一半，约差 11K。没有分词器和密钥，这个估计误差**未实测**；真超了还有「服务端拒绝后下调上限重试」兜底。
- 默认 256K 比 Claude Code 保守：用户按量付费。

200 轮模拟（每轮一个请求、两次 8 KiB 工具结果、一次回复，共 600 次请求；前缀缓存按和上一次请求相同的前缀算；「折算」是缓存读按一成计。`tests/context-window.test.ts`，约 3 秒）：

| 上下文 | 整理次数 | 总输入 | 缓存命中 | 折算输入 |
| --- | --- | --- | --- | --- |
| 80K | 29 | 36.1M | 93.5% | 5.7M |
| 256K（默认） | 7 | 103.7M | 98.1% | 12.1M |
| 1M | 1 | 292.6M | 99.5% | 30.6M |

三种都不超上限、原始需求一直在。**上下文越大越贵**：这个负载下 256K 的折算输入是 80K 的约 2 倍，1M 约 5 倍；换来的是少丢细节。模拟不是真实接口，价格比例各家不同。
**模型读工具写下的文本文件**（[#394](https://github.com/Gred666/NextEDA/issues/394)，2026-12-24）

审图插件的标准、严格模式写出一批审查包让模型逐个读，但包在宿主的运行目录里，`workspace_read_file` 只读工程，`open_image` 只开图片，模型读不到。

- **`read_run_file`**（`src/run-text.ts`）：收 `nexteda://run/<插件>/<运行编号>/<路径>`，经宿主的 `resources/read` 取文本。`pointer` 取 JSON 的一部分，`offset`、`limit` 分段读，和 `read_tool_output` 共用一套切分；一次默认 8000 字符，最多 32000，长包不会整段进上下文。
- **范围是「宿主列过的运行」**，不是「列过的链接」：审查包可能比列出的 40 条链接多，工具只在结果里写相对路径 `packets/<名字>.json`，所以同一次运行里的文件都能读，路径由 `[linked files]` 里的说明教模型拼。没列过的运行、别家插件的运行、`..`、百分号编码的分隔符、`file://`、工程文件一律拒绝，不去问宿主。
- 比较过另两种做法：给审图插件加一个取包工具，只解决一家；把包直接放进结果，20 个包就有十几万字符，撑大上下文。
- 主程和子 Agent 都有；宿主连接不能读资源时不提供，也不提示。

验证：`tests/run-text.test.ts` 6 项。真宿主（Windows，嘉立创真实导出的 4 层板网表，294 个器件）：`schreview_run` 标准模式写出 20 个包，用 `read_run_file` 逐个读完（23 次），和运行目录里的文件逐字节一致，`schreview_merge` 成功；七种越界读取全部拒绝。没用真实模型跑过标准模式。

## 用量和运行时信号传到界面（2026-12-24）

- `turn/event` 的 `usage`：这一次请求的输入、输出、缓存读、缓存写、思考 token，谁用的（`role`、`scope` 主程或子助手、厂商、模型），会话累计 `total`，主程请求再带上下文 `context`（已用、到多少整理）。厂商没给的数没有这个字段，界面写「未知」。
- **命中率** `total.cacheHitRate` = 缓存读 ÷ 给了缓存数的那些请求的全部输入（含缓存读和缓存写）。没给缓存数的请求不进分母；一个都没给就没有命中率。缓存写不算命中。按 token 算，不是按请求数。
- 接上端口的 `hello` 带 `usage`、`context`，恢复的会话不用等下一轮。
- `turn/signal` 只传数据：整理历史、上下文上限下调、图片没发出去、可选参数被去掉、说了没做的提醒。可选思考档位被调整走 `turn/event` 的提示（见前面的实现记录）。
- 界面：信号写成对话里的一行（[桌面端](桌面端.md)最后一节，2027-01-01）；用量和上下文占多少还没显示。没做：一轮之外的请求（决策卡上点的复核）不单独推送，下一次用量事件的累计里有它。


## 一轮能走多少步（2026-12-24）

**原来**：主程一轮最多 12 步、子 Agent 8 步（每步一次模型请求），到了就抛 `exceeded maxStepsPerTurn`，桌面端显示这一轮失败。画一块板、逐个读审查包都远不止 12 步。做 #394 时写测试撞上的。

**别家**（2026-12-24 读官方文档）：Claude Code 主对话默认不限步数（[`--max-turns`](https://code.claude.com/docs/en/cli-reference) 写明 No limit by default）；子 Agent 到了 [`maxTurns`](https://code.claude.com/docs/en/sub-agents) 交回标了「部分」的结果，不报错。

**现在**：

- 主程 200 步（`LEAD_MAX_STEPS`），档案和 `maxStepsPerTurn` 仍可改。子助手默认不限步数（2027-01-02 起，原来 40 步），由时间管着，见「子助手有时间上限」；角色文件写了 `maxTurns` 的照写的算。没有照搬「不限」，因为用户按量付费，一个停不下来的模型要有个头；同一个调用连续失败 3 次仍然更早停下，用户随时能点停止。
- 倒数第二步的工具结果里加一句，让模型在最后一步说清做完了什么、还剩什么。
- 最后一步还在调工具：主程用一句普通话收尾（`stepLimitReply`），发 `step_limit_reached`，做过的都在历史里，说「继续」接着做；子 Agent 交回它一路写下的文字，开头标 `[partial]`，写明不能当成完整的审查。
- 连续失败停下来时，对话里原来是英文的 `Doom-loop circuit breaker tripped…`，现在是普通话（`repeatedFailureReply`）；原因仍在事件的 `reason` 里。

验证：`tests/step-limit.test.ts`（150 步一轮做完；停下、存盘、说「继续」接上；子 Agent 交回部分结果；没写步数的子助手 300 步做完）和桌面端 `agent-session.test.ts`。没用真实模型跑过这么长的一轮。

## 工具调用没传完整时不执行（2026-12-25）

**原来**：参数不是合法 JSON 时解码成 `{}`，工具按默认参数执行（搜索词写到一半的 `experience_query` 列出了整个库）。回复撞到输出上限时，用已经到达的那半截参数执行（本该在 `copy/` 跑的命令在工程根目录跑了）。大小写不对或带 `functions.` 前缀的工具名被说成「不允许」。

**现在**：

- 参数（`models/codec.ts` 的 `toolArguments`，五条线路共用）：空串或没有，仍是 `{}`；不是 JSON 对象的，调用块记上 `broken`，参数记 `{}`。不执行，模型拿到的错误里有解析器的话、最后 80 个字符、请重发。不去猜着修参数。
- 截断：助手消息记 `cutOff`。看的字段是 Anthropic `stop_reason`（`max_tokens`、`model_context_window_exceeded`）、Chat Completions `finish_reason: "length"`、Responses `incomplete_details.reason: "max_output_tokens"`、Gemini `finishReason: "MAX_TOKENS"`、Ollama `done_reason: "length"`（源码 `llm/server.go`）。这种回复的**最后一个**调用不执行，前面的照常执行。
- Anthropic 的流式回复改为自己从事件拼（`models/client.ts` 的 `readAnthropicStream`）。SDK 1.20.0 的 `messages.stream()` 把截断的参数补成对象，遇到写坏的参数让整个请求失败（本机假服务端实测）。兼容端点少发空的 `text`、`thinking` 或 `usage` 时照样能拼。
- 工具名（`src/tool-calls.ts`）：名字不存在时，去掉 `functions.` / `functions/`、点号之类换成下划线、不分大小写，只有一个允许的工具对得上才改用它，历史、事件、结果都用真名。对不上的也按厂商接受的字符（字母、数字、`_`、`-`，最多 64 个）留在历史里：历史每次都重发，一个不合法的名字会让后面每次请求都失败。仍对不上就说工具不存在，并列最多 5 个相近的名字；存在但不许用的，措辞不变。
- 桌面端：拦下的原因换成普通话；原因里可能引了参数原文，发给界面前抹密钥。

验证：`tests/broken-tool-calls.test.ts`，五条线路的流式和非流式都经本机假服务端（除 Ollama 外走官方 SDK），主程和子 Agent 各走一遍；`pnpm test` 两个包全过。没有用真实模型验证，打包后的桌面端没有跑过。

## 回复撞到输出上限就续写（2026-12-26）

**原来**：撞到输出上限的半句话被当成完整回复。Messages 接口每次固定要 `max_tokens: 8192`，思考也算在里面。Chat 流没给结束原因、Gemini 的 `MALFORMED_FUNCTION_CALL` 都被当成正常结束（后者得到空回复）。

### 调研（2026-12-26 读的官方文档）

| 问题 | 结论 | 来源 |
|---|---|---|
| 怎么让 Claude 接着写 | 4.6 起不接受助手预填（400），只能发一条用户消息请它继续 | [停止原因](https://platform.claude.com/docs/en/build-with-claude/handling-stop-reasons)、[预填](https://platform.claude.com/docs/en/api/errors#prefill-not-supported) |
| 思考算不算输出 | Claude、OpenAI、Gemini 都算，可能一个字没写就到上限 | [effort](https://platform.claude.com/docs/en/build-with-claude/effort)、[OpenAI reasoning](https://developers.openai.com/api/docs/guides/reasoning)、[Gemini thinking](https://aistudio.google.com/docs/thinking) |
| 被截断的思考块 | 没有签名的块发回去会 400；历史里不带思考块可以 | [thinking blocks](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/blocks) |
| Claude 能写多少 | 当前型号 128K（Haiku 4.5、Opus 4.5 是 64K）；深思考建议从 64K 起、用流式 | [models](https://platform.claude.com/docs/en/models/overview)、effort 页 |
| 不流式的限制 | SDK 1.20.0 按 128K 每小时估算，超过 10 分钟（约 21333 token）直接拒发 | [long requests](https://platform.claude.com/docs/en/api/errors#long-requests)、SDK 源码 |
| 别家默认值 | DeepSeek 不填时 8K（非思考）/ 64K（思考）/ 128K（max）；Kimi K3 默认 131072；Gemini 随型号；OpenAI、Ollama 没写 | [DeepSeek](https://api-docs.deepseek.com/api/create-chat-completion)、[Kimi](https://platform.kimi.ai/docs/api/chat)、[Gemini](https://aistudio.google.com/api-reference/generate-content)、[OpenAI](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create)、[Ollama](https://docs.ollama.com/api/chat) |

Claude 另有 [Resumable Messages](https://platform.claude.com/docs/en/build-with-claude/resumption)（测试版，只有 Anthropic 有），没有用。

### 做法

- **输出上限**：Chat、Responses、Gemini、Ollama 不填，用厂商给各型号的默认；调用方设了 `maxTokens` 就照发（Responses 以前漏发）。Messages 接口必须填：取 模型自己的上限（先看 `/v1/models` 列表，再看 `models-dev-snapshot.ts`，中转站上的 Claude 按型号名认）、64000、窗口的四分之一 三者最小；什么都查不到的模型仍是 8192。不流式时压到 21333；调用方给得更大就改用流式发。折叠时给回复留的空间跟着这个数走（`ModelRouter.replyReserveFor`）。
- **续写**（`src/continue-reply.ts`，主程和子 Agent 共用）：回复带 `cutOff` 且没有工具调用时，把它作为助手消息发回去，再加一条用户消息要求从断点接着写，最多 2 次，每次占这一轮的一步、单独记用量。
- **拼成一条**：历史和会话文件里只有一条助手消息，续写用的那两条消息不保存。整条拼好才落盘，中途进程结束时文件和第一次请求中途结束一样。续写段的思考丢掉（它签在没保存的历史上）；续写段里的工具调用并进这一条，OpenAI 的 item id 去掉。
- **接缝**：续写开头若重复了上一段结尾（至少 8 个字母或汉字）就去掉；流式时开头先攒着，确认不是重复再显示。
- **没签名的思考**：写完一段又想、想到一半被截断的，末尾那个思考块没有签名，留着的话以后每个请求 Claude 都会拒绝，所以去掉；只有空白的文字当没写。
- **思考占满**：一个字没写时只重试一次，带上「想短一点」；还是空，就用中文说明原因和办法。
- **还不完**：保留已有文字，末尾加一句「回复太长……说『继续』」。子 Agent 这样的报告记 `unfinished`，不算复核过。
- **停止或续写请求失败**：已显示的文字保留，加「回复中断了」，再照常抛出。
- **没说完不当完成**：Chat 流既没有 `finish_reason` 也没有 `[DONE]`、DeepSeek 的 `insufficient_system_resource` / `aborted`、Gemini 流没有 `finishReason` 或是 `MALFORMED_FUNCTION_CALL` 等、Anthropic 流缺 `message_delta`，一律报错。

### 实现记录

`tests/continue-reply.test.ts`：五条线路经本机假服务端（除 Ollama 外走官方 SDK）跑续一次、续两次、续不完、思考占满、续写中停止、续写后调工具、流直接结束、续写请求失败、子 Agent。共 72 项；其中先写的 69 项对改之前的源码跑，66 项失败。真窗口（`e2e/host.spec.ts`，真宿主、假 Anthropic 网关）：写到一半撞上限，界面上是接好的一条，关掉重开还是一条。26 处逐一改坏，都有测试失败。为「Gemini 流要有 `finishReason`」，`reliability-streaming-sessions.test.ts` 的假 Gemini 流补上了它。

**没验证**：没有密钥，五家都没有用真实模型跑过，所以不知道：模型接着写时实际会不会重复、改写或加开场白；中转站接不接受 64000 的 `max_tokens`；各网关缺结束原因时发不发 `[DONE]`。打包后的桌面端没有跑过。思考块已经显示过的，续写段的思考在界面上照样显示，重开会话后没有。

## 等模型的上限和重试（2027-01-01）

alma 借鉴清单第 6 项。模型太久没有新内容就停下并说等了多久；忙、断线、限流时自动再试，每次都说一声。

### 改之前（`main` `1d337afd`，本机假服务端走真的官方 SDK）

| 场景 | chat | Responses | Claude | Gemini | Ollama |
|---|---|---|---|---|---|
| 半句后不出声，或只发心跳 | 40 s 时还在等（测量到此为止） | 同左 | 同左 | 同左 | 同左 |
| 一直 529 | 3 次，1.4 s 后报错 | 3 次，1.6 s | 3 次，1.5 s | 1 次 | 1 次 |
| 一直断线 | 3 次，1.5 s | 3 次，1.3 s | 3 次，1.5 s | 1 次 | 1 次 |
| 529 带 `retry-after: 20` | 不出声等满 21 s | 没测 | 不出声等满 21 s | 没测 | 没测 |
| 529 带 `retry-after: 3600` | 不理会，1.5 s 内试完 3 次 | 没测 | 不出声地等（40 s 时还在等） | 没测 | 没测 |
| 余额用完的 429 | 3 次，1.4 s | 没测 | 没测 | 没测 | 没测 |

310 s 里一个字节都不发（Electron 45.6.1 的 Node 模式跑 `main` 的构建产物）：

- 响应头一直不来：chat 和 Claude 每 300 s 断一次，不出声地再发，919 s、3 次后报错；Ollama 304 s 报错。这是 `fetch` 自己的时限。
- 响应头先到：三条线路都在 300 到 304 s 报错，Claude 那条是它的 SDK 自己的时限。

### 调研（网页都是 2027-01-01 打开的）

| 问题 | 结论 | 来源 |
|---|---|---|
| 多久算太久 | Claude 和 OpenAI 的 SDK 默认超时都是 10 分钟。Claude 的 SDK 另有流开始后 5 分钟无数据就失败的一条，可以关 | [Claude TypeScript SDK](https://platform.claude.com/docs/en/cli-sdks-libraries/sdks/typescript)、两家 SDK 源码 |
| 思考时发什么 | Claude 用不带文字的事件（如空的 `thinking_delta`）撑住流；Opus 5.6、Sonnet 5.6 的摘要思考完才到。OpenAI 思考期间发什么：未找到官方说明 | [Thinking blocks](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/blocks) |
| 国内各家 | DeepSeek 排队时发 `: keep-alive`，10 分钟还没开始推理就断开。百炼 300 秒超时。Kimi 非流式 900 秒没有响应时网关回 504。智谱、MiniMax 的时限：未找到官方说明 | [DeepSeek](https://api-docs.deepseek.com/quick_start/rate_limit)、[百炼](https://help.aliyun.com/zh/model-studio/error-code)、[Kimi](https://platform.kimi.com/docs/api/errors) |
| 本机模型 | 装载要多久：未找到官方说明。Ollama 队列满时回 503 | [Ollama FAQ](https://docs.ollama.com/faq) |
| 试几次、隔多久 | OpenAI 的示例是最多 6 次、间隔 1 到 60 s、带抖动，并要求只有一层重试、同时限次数和总时间。Gemini 建议约 1 s 起翻倍、加抖动、设上限 | [OpenAI 错误码](https://developers.openai.com/api/docs/guides/error-codes)、[OpenAI 示例](https://developers.openai.com/cookbook/examples/how_to_handle_rate_limits)、[Gemini](https://aistudio.google.com/docs/troubleshooting) |
| 哪些能再试 | Claude 的 SDK 重试连接错误、408、409、429、5xx，听 `x-should-retry`。流里报的错 SDK 不重试；流中途断开时不报错，要自己看有没有 `message_stop` | [Claude errors](https://platform.claude.com/docs/en/api/errors) |
| 哪些再试没用 | 余额或消费上限用完。百炼的 `insufficient_quota` 例外：也可能只是每分钟限流。OpenAI、Groq 的每分钟限流话里带充值页的链接（`…/account/billing`），不能凭 `billing` 一个词就当没钱 | [OpenAI 限流](https://developers.openai.com/api/docs/guides/rate-limits)、百炼同上、[OpenAI 原话](https://community.openai.com/t/rate-limit-reached-for-gpt-4o-mini-when-5-dollar-on-account/1059860) |
| Gemini 要等多久 | 写在错误正文的 `retryDelay` 里，官方文档里没找到。一天的额度用完时也写（社区帖里是 1 s），等了没用，要看 `quotaId` 里有没有 `PerDay`。应答没标成 JSON 时，Google 的 SDK 把正文再包一层字符串 | [社区帖](https://discuss.ai.google.dev/t/429-errors-despite-waiting-after-retrydelay/96899)、[gemini-cli 的判断](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/utils/googleQuotaErrors.ts)、SDK 源码 `throwErrorIfNotOK` |
| Ollama 装不下模型 | 回 500，话里是 `model requires more system memory` 或 `unable to load full model on GPU`，再试也一样 | [Ollama 源码](https://github.com/ollama/ollama/blob/main/server/routes.go) `scheduleError`、`server/sched.go` |

### 上限（`models/stall.ts`）

- **云端 10 分钟，本机和局域网 60 分钟**（环回、私网、链路本地地址，`localhost`、`.local`）。连续这么久没有新内容就关掉请求，抛 `ModelStalledError`。60 分钟是自己定的：停止键一直能用，误停一个正在装载的大模型代价更大。本机上转发到云端的网关也按 60 分钟。
- **算内容的**：正文、思考、工具参数；Claude 任何 `content_block*` 事件，含空的思考增量。**不算的**：注释行、`ping`、`response.created` 和 `in_progress`、空的首块。
- 不流式的请求（子助手）管整条回复。
- 只给请求计时：工具执行、等人确认时没有请求在跑。
- **停顿不重发**：同一个模型已经等满了时间。配了备用模型的，路由跳过这个模型剩下的密钥，直接换过去。
- `fetch` 的 300 s 和两家 SDK 自己的时限都关掉，只剩这一条。做法是给请求套一层，转交给进程自己的 `dispatcher`，时限写 0；用户给 Node 设的代理（`NODE_USE_ENV_PROXY`）照用。哪天拿不到这个 `dispatcher`，请求立刻失败，不会干等到上限。

没有加 `undici` 依赖，因为版本对不上就全坏。实测（本机假服务端）：

| | Node 24.10.0（内置 undici 7.16.0） | Electron 45.6.1（Node 24.23.0，undici 7.30.2） |
|---|---|---|
| npm `undici` 7.30.5 的 `Agent` | 能用 | 能用 |
| npm `undici` 8.14.1 的 `Agent` | 每个请求都失败，`UND_ERR_INVALID_ARG` | 同左 |
| 套一层进程自己的 `dispatcher` | 能用 | 能用 |
| 310 s 没有一个字节（头晚到、体晚到各一次） | chat、Claude、Ollama 都收到回复，各 1 次请求 | 同左 |
| 同上，头晚到，直连和经本机假代理（`NODE_USE_ENV_PROXY=1`）各一次 | chat、Claude、Gemini、Ollama 都收到回复，各 1 次请求 | 同左 |

### 重试（`models/retry.ts`）

SDK 自带的重试关掉：它们等的时候什么都不说。只留这一层，主程和子助手一样。

- **试的**：408、409、429、5xx、网络断开或解析不到、代理没接通、流没说完就结束、流里报的过载和服务端错误；`x-should-retry` 优先。
- **不试的**：正文或思考已经给人看过的（再发会在半句后面接一份完整回答）；余额或一天的额度用完；没人监听的地址（Ollama 没开）；内存装不下的本机模型；停顿。
- **只来过工具参数就断线的会重发**：界面上什么都没出现，工具也还没执行，不会重复输出。已经生成的那部分厂商可能照样计费，次数受下面三道上限管。
- **间隔**：1、2、4、8、16 s，各向下抖动一半以内；服务端给了 `retry-after`、`retry-after-ms` 或 `retryDelay` 就至少等那么久。要求超过 60 s 的不等，直接说要等多久。
- **三道上限**：一个请求最多 6 次；第一次发出 5 分钟后不再重发；一轮连同子助手最多重试 10 次。后两个数是自己定的。
- 每次重试前发 `model_retry_wait` 事件，桌面端写成一行提示。停止键同时打断请求和间隔。
- 试满了还是不行，桌面端（`model-errors.ts`）按同一个原因说：对方正忙、对方的服务出错了、连接断了，和前面的提示对得上；英文原话只在「技术细节」里。

### 最坏情况

设每个模型有 K 把密钥，连备用共 M 个模型。桌面端现在 K = M = 1（设置里每家一把密钥，没有备用模型）。

| | 一般 | 桌面端 |
|---|---|---|
| 同一个请求发几次 | 6 × K × M | 6 |
| 重试的间隔合计 | 不到 31 s；服务端要求等待时不到 5 分钟 | 同左 |
| 从第一次发出到放弃 | 5 分钟 + 最后一圈。一圈里每个模型停顿最多 10 分钟 | 15 分钟（本机模型 65 分钟） |
| 一轮最多多发几次 | 10 × K × M | 10 |
| 一轮里所有间隔合计 | 最多 10 分钟 | 同左 |

- 停顿过的那一圈已经超过 5 分钟，所以不会再来第二圈。
- chat 线路遇到不认识可选字段的网关（400），每次多发最多 2 次；400 本身不重试。
- 只要一直有新内容，请求就不限时长。

### 对别处的影响

- **提示缓存**：重发的请求体逐字节相同，前缀不变。
- **折叠**：「太长」的 400 不重试，照旧折叠后再发；次数按整轮算，不因为折叠归零。
- **续写**：续写的请求同样重试。续写段只要来过文字就不重发，已经显示的保留，标「回复中断了」。
- **路由**：全部失败时抛最快能再试的那个错误，免得备用模型的长等待挡住主模型。
- **流程编排**（#655，`workflow/runner.ts`）：每一步就是一个子助手，上限、重试、提示、停止都同样有效。流程的预算按请求算，重发不另算一次（失败的请求没有用量）。每一步各有自己的 10 次重试，不跨步合计：一步试满仍失败，流程就停下等人，不会一直往下试。流程现在还没有界面入口。
- **账本**：重试的时间算进那一步的 `ms`。停顿记 `failed`，`message` 写等了多久。

### 实现记录

- 关掉 SDK 重试后会变差、已经补上的：409；流里报的错；`ENOTFOUND` 这类网络错误（藏在 `cause` 里）。Gemini 和 Ollama 原来一次都不重试，现在一样重试。
- 改之后实测（同一套假服务端）：一直 529 或断线，五条线路都是 6 次、19–26 s，每次有提示；`retry-after: 20` 时 6 次、39 s；`retry-after: 3600` 和余额用完，1 次，0.1 s 内报错；没人监听 0.1 s 内报错。
- 顺带修了一处：chat 网关先因可选字段回 400、去掉后回 529 时，原来报旧的 400，现在报 529。
- 审查时实测后补的：Gemini 的 `retryDelay` 被包进字符串时认不出，当成没钱；它一天的额度用完还按 1 s 重试；OpenAI 每分钟限流的话里有 `account/billing` 链接，当成没钱不重试；缺权限（`insufficient permissions`）和缺资源也当成没钱；代理没接通（`UND_ERR_ABORTED`）不重试，SDK 原来会试；重试完仍失败时，界面说的是「出了没有料到的错，把技术细节发给维护者」。
- 测试：`tests/wait-and-retry.test.ts`（110 项，五条线路）、桌面端 `model-errors.test.ts`、真窗口 `chat-ui.spec.ts`；流程编排的一条在 `tests/workflow-runner.test.ts`。46 处逐一改坏，都有测试变红；其中 3 处第一遍没红（Responses 每个事件都算内容、没人监听也重试、子助手自己另算次数），补了测试再验的。审查时另改坏 23 处，也都变红。
- **没验证**：没有密钥，任何真实模型都没跑过，所以不知道各家长思考时多久来一次内容、限流时实际给不给 `retry-after`；真实的代理软件（只用本机假代理试过）；打包后的应用；真的等满 10 分钟和 60 分钟（测试里把上限调短）。
- **没做**：正文写到一半停住时，界面在 10 分钟内没有提示。代理接了连接又马上掐断时，Node 自己的 `fetch` 会一直重连、不报错（6 s 连了一万次，不套 `dispatcher` 也一样），只能等到上限才停。

## 密钥不进模型和会话文件（2026-12-25）

**原来**：项目里 `.env`、`config.json` 的密钥被读到、被命令打印出来、或用户直接打字输入时，原样发给模型，原样写进 `.nexteda/sessions/*.jsonl`。桌面端只抹发给窗口的文字。#499 只管应用自己的密钥进不了命令。

**现在**（`redact.ts`）：进历史的文字先换成占位符 `[hidden-secret:…]`，后面是值的 SHA-256 前 8 位。同一个值总是同一个占位符，不带原值的前缀和长度。

- **换的地方**：用户输入、固定进系统提示的项目文件、子 Agent 的任务和附件、每一步的全部工具结果（含错误、子 Agent 报告）、读进来的会话。超长结果在落盘前换，磁盘上的 `tool-outputs` 也是干净的；`read_run_file` 整个文件换完再切片。
- **认什么**：按原文认的是名字含 KEY/TOKEN/SECRET/PASSWORD 的环境变量值（至少 8 个字符，和桌面端同一个 `secretValues`）、路由里各家的密钥、主程 target 的密钥。按样子认的是常见厂商前缀、`Authorization: Bearer`、JWT、PEM 私钥、智谱式（32 位十六进制、点、16 位），以及「名字说是密钥，值像密钥」的 `名字 = 值`。单独一个哈希不算。
- **不往回填**。确认卡、回执、审计日志会记下工具参数，填回原值就等于把密钥写进去。参数里带占位符的调用不执行，并告诉模型这是藏起来的值、写进文件会毁掉真密钥。
- 翻页用的 `nextPageToken` 一类不藏，模型要原样传回去。
- 签过名的思考块里有密钥时整块不发，改了会被厂商拒绝；没签名的思考文字（`reasoning_content`）原地换成占位符。

**实测**：`tests/redact.test.ts`，看传输层收到的请求和会话文件、落盘文件里的内容。仓库里 git 跟踪的 `plugins`、`testcases`、`docs`、`packages/*/src` 扫一遍只换掉 1 处：`testcases/lib/records.test.mjs` 里检查运行记录不泄露密钥用的哨兵值，故意写成密钥样子，测试固定住这个清单。

2 MB 输入的耗时（i9-13980HX，Node 24.10.0，各跑 3 次取最慢）：单行 JSON 49 ms，一串 `a` 31 ms，base64 19 ms，反复的 PEM 头 48 ms，反复的 `token:` 56 ms，反复的 JWT 头 137 ms，都在 200 ms 内。测试里的上限放宽到 2 s，只防正则退化成平方级。

**做不到和没验证的**：

- 旧版本已经写进会话文件、落盘输出的密钥还在文件里，只是不再发给模型。要清掉得删会话。
- 规则认不出的密钥（没有固定样子、旁边也没有名字）照样发出去。纯字母或纯数字的密码不认。
- 宿主工具自己按偏移分段读文件时，密钥恰好切在两段之间就认不出。
- 名字含 KEY 等的环境变量如果值是路径，这个路径也会被藏。
- 没用真实模型试过它遇到占位符怎么做；没跑打包后的桌面端。

## 用户自己加角色、给角色指定模型（[#546](https://github.com/Gred666/NextEDA/issues/546)，2026-12-26）

用户 2026-12-26 看过四项能力（自己加角色、给角色指定模型、规定先后和复核、拖拽编排）后：「那4个都加上吧」。这一节是前两项，给用户看的写法在[怎么写一个角色](怎么写一个角色.md)。流程和拖拽另写方案。

**原来**（在真的桌面应用里用假网关实测）：Worker 建主程时没有传角色登记表，请求里没有 `delegate_subagent`，内置复核派不出去，设置里的「复核模型」从来没有收到过请求。登记表本身还有三处不能直接接上：一个文件写坏，整批都抛错；项目里的文件能顶替内置的 `reviewer`；`model: opus` 这类读不懂的写法会悄悄用主程的模型跑。

**现在**：

- `apps/desktop/src/worker/roles.ts` 的 `loadRoles` 读内置的、用户目录 `agents/`、项目 `.nexteda/agents/`，交给 `LeadEngineerAgent`。项目的只在已信任、宿主连上时读；没信任只报「有，但没读」。宿主打开项目时补好文件权限之后才读。
- 用户目录和宿主的 `default_data_dir()` 同一个位置。Windows 上用 `os.userInfo()` 问系统，不用 `os.homedir()`：后者看 `USERPROFILE`，助手的命令能用 `setx` 改它。
- 一个文件写坏只停它自己。`AgentProfileRegistry.problems()` 每条有文件路径、哪里错（YAML 给行号）、怎么改。没起作用的写法（不认识的字段、不存在的工具、`skills`）也记，角色照常能用。
- 内置的 `lead`、`reviewer` 谁都不能顶替，大小写和空格不同也算同名；名字只收中文和英文字母，免得用长得一样的字母冒充。同名时项目的盖过用户的，被盖的那个记一条。
- 模型读不懂、厂商不认识、没有密钥：这个角色停用，主程点名派它时得到原因，不发请求，也不换模型。主程的系统提示里列出停用的角色和原因，界面还没有列表时用户也能问到。
- 顺带修：角色自己写了别家的模型，又要求 `cross_vendor` 时，原来只认路由里登记过的模型，会换成别的或报「只有一家」。现在只要那家有密钥就用角色写的（`ModelRouter.canReach`）。

**权限**：角色文件只能收窄，不能放宽。

| 想做的 | 谁拦 | 测试 |
|---|---|---|
| 写 `readOnly: false` 就随便改、随便跑 | 和主程同一个 `PolicyEngine`、命令护栏、宿主球权 | `role-files.test.ts` 逐条 |
| 没信任的项目里改文件、跑命令 | 策略只读，命令工具不给 | 同上 |
| 只读角色在 `tools` 里点名写工具 | 只读过滤在名单之后，照样去掉 | 同上 |
| 助手用命令写出或改掉角色文件，下次再派 | `.nexteda` 只读、数据目录读写都不行（`guard.rs`） | `guard-exec.test.ts`、`crates/host/tests/guard.rs` |
| 助手经宿主工具写 `.nexteda` | 宿主的工作副本、转正、交付包都不收 `.nexteda` 下的路径 | 已有的宿主测试 |

补了一个洞：用户在项目打开期间把角色文件**移**进 `agents/`，文件带着原来的权限，而每条命令只补顶层和直接子项，助手能改到它（实测能写进去）。现在每条命令把两个 `agents/` 整个查一遍。

**给界面的字段**（`ServerMessage` 的 `roles`，窗口接上时发一次）。界面只显示 `problems`（[桌面端](桌面端.md)最后一节），角色清单还没有地方看：

| 字段 | 内容 |
|---|---|
| `roles[]` | `name`、`description`、`source`（`builtin` / `user` / `project`）、`readOnly`、`runsOn`（实际用的 `provider/model`）、`file`（自带的没有） |
| `problems[]` | `file`、`source`、`name`、`message`（直接给用户看）、`loaded`（假：没用上；真：能用，有的写法不起作用） |
| `projectRolesOff` | 项目里有角色文件，但没信任，所以没读 |

**局限**：

- 改了文件要重新打开项目。
- 只有声明 `review: true` 且 `readOnly: true` 的角色，跑完并调用 `submit_review` 后才记作一次独立复核（#437）；未声明的只读角色只交回文本结论，不写入复核记录。复核提醒仍只是提醒，转正和导出由人确认。
- 主程派角色时可以用 `model` 参数换模型，工具调用里看得到。
- macOS、Linux 没有命令护栏，助手的命令能改角色文件。Windows 上应用关掉后留下的后台进程能换掉整个 `.nexteda`（[命令护栏](命令护栏.md)「挡不住什么」）。
- 技能包还不能带角色（登记表支持，桌面端没接）。
- 全部用假模型测，**真实模型会不会在该派的时候派、角色写得好不好用，未验证**。

## 命令按时返回与保留输出尾部（[#531](https://github.com/Gred666/NextEDA/issues/531)，2026-12-25）

**原来**：`execProjectCommand` 存在四处缺陷——① 只监听 `close`，子进程退出后只要有后台进程还占着 `stdout`/`stderr` 管道就一直卡到超时（Windows 实测 `start /b node -e "setTimeout(..., 5000)" & echo parent_done` 在 +68 ms 已 `exit`，超时后 `taskkill /pid <已退出父进程> /t /f` 失败，`close` 拖到 +5132 ms 甚至永久卡死）；② 输出按头截断，超过 `maxOutputBytes` 后丢弃后续字节，编译/DRC/测试日志末尾的 `FATAL` 报错全部丢失；③ Windows 解码把整块缓冲按「全 UTF-8 或全 OEM」二选一，同一条命令混出 cmd GBK 与 Python UTF-8 时，UTF-8 行被整段按 GBK 解成乱码；④ `ToolOutputGate` 把超长 `exec_project_command` 的 JSON 落盘后只给结构摘要，模型看不到 `stdout`/`stderr` 末尾，必须多一轮 `read_tool_output`。

**做法**：

- **后台进程与管道回收（`src/exec.ts`）**：
  - **正常退出不杀后台后代**：与 [`docs/命令护栏.md`](命令护栏.md) 一致（宿主 `guard-exec` 不给命令绑关窗即杀的 Job Object，以便后续命令停掉前一条留下的服务，且后台进程在宿主打开期间继续受标记 SID 约束）。`exit` 触发时清掉主超时定时器，等管道排空最多 **2 秒**（`postExitWaitMs`，默认 `2_000`）；2 秒内 `close` 到达则正常返回且不带附加说明；超时仍占着管道则不再记录、但继续读空 `stdout`/`stderr`（关掉的话，后台服务下一次打印就会写失败而退出，node 和 python 都实测如此），`child.unref()`、保留已收到的全部字节并返回，结果附加 `note: "命令已退出，还有后台程序占着输出"`。**残留风险**同 `docs/命令护栏.md`：应用关闭后，留下的后台进程仍可能把整个 `.nexteda` 改名。
  - **超时或取消必须尽快返回**：若 `abort`/超时触发时主进程已退出，立即取消 2 秒等待并销毁管道返回；若仍在运行则执行进程树清理（`taskkill /pid <pid> /t /f` 增加 2 秒上限，退出码非 0 或超时均回退 `child.kill("SIGKILL")`），进程树清理完成后最多再等 500 ms 排空管道，仍未关闭则销毁管道并立即返回，确保即使中间父进程先退出、孤儿进程逃过 `taskkill /t` 且占着管道，超时与取消也能按时返回。
- **流式前 30% + 后 70% 常量内存截断（`BoundedOutputBuffer`）**：
  - `stdout`/`stderr` 各自维护流式缓冲：原始字节不超过 `maxOutputBytes` 时原样保存；一旦超出，冻结前 ~30% 字节并改用固定大小的环形 `Buffer`（~70%）覆写尾部，运行期内存始终保持 $O(\text{maxBytes})$，不把 50 MB 输出全攒进内存。
  - 收尾时在头尾拼接处清理被切断的多字节字符（UTF-8 与 GBK 尾切、UTF-8 首切及 UTF-16 代理对），把省略提示 `\n... [已省略 N 字节] ...\n` 算在 `maxOutputBytes` 内，严格保证 `Buffer.byteLength(result, "utf8") <= maxOutputBytes`（含 GBK→UTF-8 膨胀超限及 `maxOutputBytes` 极小放不下提示语的边界）。
- **逐行混合编码与邻行上下文消歧（`decodeMixedLines`）**：
  - 按 `0x0A` 分行（保留精确 `\r\n`/`\n`；UTF-8 及所有 Windows OEM 代码页的尾字节均不含 `0x0A`），将每行分为 `ascii`、`legacy`（严格 UTF-8 失败）、`utf8_strong`（含 `≥ U+0800` 码点，覆盖全部汉字/全角标点/箭头/表情）、`utf8_tech`（仅含常见硬件符号 `µμ°±×÷Ω§©®™£¥€¢¬·•`，紧邻 GBK 行也保 UTF-8）与 `utf8_ambiguous`（其余纯 2 字节 UTF-8）。
  - 对 `utf8_ambiguous` 行做两遍 $O(N)$ 扫描找最近的前后确定行（`legacy` 或 `utf8_strong`）：离 `legacy` 更近（或等距且另一侧不是 `utf8_strong`）时按控制台代码页解码，否则保持 UTF-8。实测（Node 24，GB2312 一级 3,755 汉字）：单字裸试 UTF-8 误判率 **18.16%**（682/3,755），63 个常用硬件术语中 6 个碰撞（`目录`→`Ŀ¼`、`芯片`→`оƬ`、`丝印`→`˿ӡ`、`铜皮`→`ͭƤ`、`模式`→`ģʽ`、`停止`→`ֹͣ`，9.52%）；5,000 组 × 10 行 GBK 块经 `decodeMixedLines` 实测，单字行误判率由 **17.85% → 0.36%**，双字行由 **3.42% → 0.00%**，同时 `4.7 µF`、`10 kΩ`、`25 °C`、`±5%` 与独立 `café` 保持原样。
- **命令结果落盘尾部预览（`src/tool-output.ts`）**：
  - `ToolOutputGate.apply` 在落盘 `ExecCommandResult` 形状的 JSON 时，对长度超过 40 字符的 `stdout`（末 600 字符）与 `stderr`（末 400 字符）直接附在 `[tool_output_spilled]` 摘要里（切点避开 UTF-16 代理对，确定性输出不破坏前缀缓存）；非命令 JSON 摘要不变。

**实测数据（2026-12-25，Windows 11 x64 / 代码页 936 / Node 24）**：

- 后台进程正常退出返回耗时：`start /b node ... (sleep 15s) & echo parent_done` 实测 **2058 ms** 返回（`exitCode: 0`、`timedOut: false`、带 `note`），不再卡 15 秒；3 s 超时 / 2 s 取消带后台进程分别在 **3.59 s** / **2.64 s** 返回；孤儿后代逃过 `taskkill /t` 占管道时在 400 ms 超时后 **1.52 s** 返回。
- 320 KB vs 50 MB 峰值内存（`--expose-gc`，`maxOutputBytes = 256 KiB`）：
  - `BoundedOutputBuffer` 直接流式喂入：320 KB `peakHeap 4.84 MiB`（`+0.29 MiB`）/ `peakRss 42.69 MiB`；50 MB `peakHeap 4.99 MiB`（`+0.41 MiB`）/ `peakRss 43.58 MiB`（`+0.86 MiB`），堆与常驻内存均不随输出规模增长。
  - `execProjectCommand` 真实子进程：320 KB `127 ms`，`peakHeap 5.36 MiB`（`+0.74 MiB`）；50 MB `201 ms`，`peakHeap 6.38 MiB`（`+1.05 MiB`），最终 `stdout` 精确 `262,144` 字节且首尾 `HEAD` / `FATAL: end` 均完整保留。

**验证与变异对照**：新增 `tests/exec-output.test.ts`（15 项，覆盖真实后台进程正常退出 / 2 秒内结束 / 3 秒超时 / 2 秒取消 / 逃逸孤儿进程 / 退出后等待期间取消且清理零残留、300 KB 与 50 MB 截断与常量内存、30/70 比例与极小上限/代理对/GBK 膨胀、混合 UTF-8+GBK 与 6 组硬件碰撞词与技术符号与中字符截断边界）及 `tests/tool-output.test.ts` 新增 2 项（共 22 项）。变异对照 10 项全部被杀：① 关闭退出后 2 秒定时器；② 关闭进程树清理后的 500 ms 管道兜底定时器；③ 关闭已退出分支的立即取消毁管；④ 将 `HEAD_RATIO` 改为 `0.85`；⑤ 去掉 `BoundedOutputBuffer` 收尾的多字节截断边界参数；⑥ 计算可用空间时不扣省略标记字节数；⑦ 关闭逐行切分；⑧ 关闭邻行上下文传播；⑨ 去掉 `TECH_SYMBOLS` 白名单；⑩ 关闭 `tool-output.ts` 的 `commandTailPreview`。`typecheck`、`lint`、`build` 与 36/37 个测试文件（440 项）全部通过。**未在本地验证**：`tests/guard-exec.test.ts`（本机 `target/debug/nexteda-host.exe` 为 `guard-exec` 之前的旧构建且当前环境无 `cargo`，留待 CI testcases 任务构建宿主后验证）。

## 工具调用中途进程结束，会话还能接着用（2026-12-26）

**原来**：带调用的助手消息先写进会话，整步跑完才写结果。进程在中间结束（关应用、改设置重启 Worker、换项目、崩溃），文件里留下没有结果的调用，重开后每句话都被厂商以 400 拒绝。桌面端一个项目只有一份对话，这份对话就废了。同一步里已经返回的结果也一起丢。

**现在**：

- **结果一返回就存**。会话文件多一种记录 `tool_result`，只放一条清过密钥的结果。整步结束照旧写一条完整消息，读取时以它为准，早存的那份丢掉。一步里最后返回的那个不早存，所以只有一个调用的步骤文件不变。
- **载入时补结果**。没有结果的调用补一条 `is_error` 结果，和已存的结果放在同一条用户消息里，按调用顺序排。文字是：应用在它返回前关闭了，做了什么不知道，重做前先检查。本机命令另说它可能还在运行、可能被中途切断。调用后面还有别的消息也照补（旧代码留下的坏会话、宽松的厂商接过话的会话）。
- **附上宿主日志**。补过之后的第一次请求前，向宿主要 `workspace_audit_log`，取最后 10 条附在最后一个补的结果后面，先清密钥。日志没有时间字段，对不出哪条属于这次调用，所以文字里写明「可能有更早的」，也不按调用去配。宿主没有、报错或 5 秒没回，文字不变。
- **只写一次**。修好的历史按折叠记录整份写进会话，下次载入不再修、不再问宿主。
- 什么都不自动重跑。只读项目只在内存里补，不写盘。
- 旧版本的应用读不了带 `tool_result` 记录的会话（报未知记录类型）。

**实测**（`tests/resume.test.ts`）：子进程在工具调用里被 SIGKILL，本机假模型见到没答的调用就回 400，Anthropic 与 Chat Completions 两种接口重开后都能接着做。改动前这 11 项全部失败。另用真实 `nexteda-host`（Windows）复现原来的场景：在 `create_workcopy` 刚做完时杀进程，重开后发「继续」成功，前 3 步结果都在，模型看到 `host create_workcopy rev2 (scope=hw): done`。

**代价**（dist，Node 24.10.0，500 轮，读取取 15 次中位数）：

| 每轮调用数 × 每条结果 | 文件（改前 → 改后） | 载入（改前 → 改后） |
|---|---|---|
| 1 × 500 B | 528 → 528 KiB | 2.7 → 2.4 ms |
| 3 × 500 B | 1239 → 1926 KiB | 4.8 → 7.1 ms |
| 3 × 8000 B | 12 → 20 MiB | 27 → 44 ms |
| 5 × 8000 B（最坏） | 20 → 35 MiB | 45 → 90 ms |

上面调研里记的 454 KiB / 2.10 ms 是纯文字消息，一步一个调用的会话仍在这个量级。

**没验证**：真实模型看到补的结果会不会真的先检查再做；打包后的桌面端没有点过；掉电（`appendFileSync` 不做 fsync）。子 Agent 自己的步骤本来就不写会话，中断后只知道这次委派没有返回。

## 工具事件带调用编号，做完就发（2026-12-26）

起因（本机假模型、真运行时实测）：子助手读 `a.sch`、主程同时读 `b.sch`，`b.sch` 的结果挂到子助手那一步下面，主程那步一直没结果；两个并行检查，0.1 秒做完的那个要等 4 秒的做完才显示。原因是事件没有调用编号，也没有「做完了」事件，桌面端只能在下一步开始时从历史里按工具名配对。

- `tool_called`、`tool_blocked`、`tool_output_spilled` 和新增的 `tool_ended` 都带 `ToolEventCall`：`role`、`callId`、`name`；子助手的调用另带 `subagentRunId`（和用量记录同一个）和 `parentCallId`（主程那次 `delegate_subagent`）。
- `callId` 是运行时生成的 UUID。厂商的调用编号不保证会话内唯一（有的反复给 `call_0`），历史里仍用厂商的。
- 每个 `tool_called` 恰好跟一个 `tool_ended`：成功、出错、抛异常、停止、被拦下（先 `tool_blocked` 再结束）都一样。停止后还没开始的调用两个事件都没有。
- `tool_ended` 在这一个调用结束时就发，带 `isError`、`durationMs`（含等人确认的时间）和进历史的结果文字（过了输出闸门，含复核提醒，不含步数上限那句给模型的话，不带图片）。
- 事件里的参数、拦下原因、结果文字发出前和历史一样藏掉密钥。
- 发给模型的历史仍按调用顺序排。

验证：`tests/tool-events.test.ts` 6 项（并行反序完成、厂商编号重复、子助手与主程交错、中途停止、拦下和坏参数、密钥）。变异对照 8 项（用厂商编号、成功不发结束、抛错不发结束、参数不藏、原因不藏、结果不藏、不带归属、结束事件推迟发）逐一改坏都有测试失败。**没有用真实模型。**

## 每一轮记一本账（2026-12-26）

原来第一次请求就失败（401）或用户在回复前停止时，`rollbackUserInput` 把那句话从历史里撤掉，磁盘上什么都没有；断线后有消息、没有原因；工具耗时哪里都没记。

记在 `.nexteda/turns/<会话>.jsonl`（`turn-ledger.ts`），只追加，不放进会话文件：会话文件是对话本身，旧版本要读得了；账本写不进不能让一轮失败。给了 `sessionStore` 才记；只读项目不写。

| `kind` | 什么时候写 | 字段（都另带 `turnId`、`ts`） |
|---|---|---|
| `turn_start` | 一轮开始，第一次请求之前 | `text`（藏过密钥的原话）、`images`、`role`、`provider`、`model`（这个角色的目标模型） |
| `step` | 主程每个模型步回来 | `step`、回答的 `provider`/`model`、`ms`、`finish`、`inputTokens`/`outputTokens`/`cacheReadTokens`；提醒之后的那一步带 `nudged: true` |
| `tool` | 每个工具调用结束（含子助手的） | `callId`、`name`、`ms`、`status`（`ok`/`error`/`blocked`）、`error`（前 200 字符）、`parentCallId`（替哪段脚本或哪次委派调的）、`subagentRunId` |
| `run_start`、`run_end` | 子助手的一次运行 | `role`、`runId`；结束带 `reason` |
| `turn_end` | 一轮结束 | `reason`：`completed`、`stopped_by_user`、`failed`（带 `status`、`message` 前 500 字符）、`step_limit`、`repeated_failures` |

- 工具的 `ms` 含等人在卡上回答的时间。
- `finish` 是运行时推出来的（`output_limit`、`tool_calls`、`end`），不是厂商的原词。
- 有开始没结束的一轮是应用中途关了；`readTurns` 读出最后几轮，这种记成 `application_closed`。
- 那句话在第一步模型回复之后才进会话文件，所以有没有 `step` 就是它在不在对话里。
- 所有非结构字符串先藏密钥再截断（`kind`、`turnId`、`reason`、`status` 等结构字段不脱敏，避免环境变量命中关键字破坏账本结构）；读写均校验 `sessionId` 格式并拒绝符号链接或非目标文件类型；上次写到一半的行不动，新记录另起一行，读的时候跳过半行、非对象或未知结局行。
- 写失败只发一次 `turn_ledger_failed` 事件（原有事件里没有合用的），这一轮照常。
- 宿主的扫描和指纹不看 `.nexteda/`，账本不会算成工程文件或改动。
- 发给模型的字节、会话文件的内容都没变。

**量过**（本机 Windows 11，假模型，200 轮）：每轮 1 个工具时 215 KB（约 1.1 KB/轮），账本写入共约 2.6 ms/轮，读最后一轮 1.5 ms；每轮 20 个工具时 1.8 MB（约 9 KB/轮），写入约 22 ms/轮（约 0.5 ms/条），读 12 ms。文件只增不清，清理不在这次范围。

**测试**：`tests/turn-ledger.test.ts`（18 项，假 Anthropic 端点走官方 SDK；杀进程用 `fixtures/killed-ledger-turn.mjs`）。**没验证**：真实模型；慢盘、网络盘上的写入耗时；桌面端现在派不出子助手（#546），子助手记录只有运行时测试。

## 说了要做却停下，提醒一次（alma 借鉴第 13 项前一半，2027-01-01）

**原来**：主程说「接下来我去跑检查」却没调工具，这一轮照样算正常结束，用户得自己说「继续」。

**用户定的**（2026-12-31，「123我觉得都要做 4我同意你说的」）：只管主程，不管子助手；用户每发一句话最多提醒一次；让模型自己判断是接着做还是直说；宁可漏，不可错。

### 调研（2027-01-01 读的源码和官方文档）

| 工具 | 怎么处理 | 来源 |
|---|---|---|
| Gemini CLI | 每次结束都另问一次模型「下一个该谁说话」，该模型说就发一句 `Please continue.`。现在默认关，公告里写的原因是会误报 | [nextSpeakerChecker.ts](https://github.com/google-gemini/gemini-cli/blob/4b0312cc/packages/core/src/utils/nextSpeakerChecker.ts)、[公告 #6666](https://github.com/google-gemini/gemini-cli/discussions/6666)、[只要方案却动手改了代码 #5958](https://github.com/google-gemini/gemini-cli/issues/5958) |
| Cline、Roo Code | 没调工具的回复一律算错，要模型调专门的「做完了」「问用户」工具 | [responses.ts](https://github.com/cline/cline/blob/9989d143/apps/vscode/src/core/prompts/responses.ts)、[Task.ts](https://github.com/RooCodeInc/Roo-Code/blob/b867ec91/src/core/task/Task.ts) |
| Codex CLI | 服务端回 `end_turn: false` 就接着请求 | [turn.rs](https://github.com/openai/codex/blob/cfbdbdcc/codex-rs/core/src/session/turn.rs) |
| Claude Code | 文档里没有内置的；用户可以写 Stop 钩子拦下结束，用 `stop_hook_active` 防循环，最多连续 8 次 | [hooks](https://code.claude.com/docs/en/hooks) |
| OpenHands | 模型停下就算完；示例里的 `/goal` 循环另用一个模型当裁判 | [54_goal_completion_loop.py](https://github.com/OpenHands/software-agent-sdk/blob/main/examples/01_standalone_sdk/54_goal_completion_loop.py) |
| Aider | 只在格式、检查、测试出错时重来，最多 3 次；不管这种情况 | [base_coder.py](https://github.com/Aider-AI/aider/blob/5dc9490b/aider/coders/base_coder.py) |

**有没有不看文字的信号**：没有合用的。`end_turn` 是 Codex 自家后端的字段，我们接的几种协议没有；「这一轮调过工具没有」分不出来，做完了和没做完都以一段文字结束；专门的「做完了」工具会让普通聊天也得调工具；另问一次模型每轮多花一次请求，Gemini CLI 正是因为误报关掉的。所以只看最后一句，规则收得很窄。

### 做法

- **规则**（`src/unfinished-nudge.ts`）：最后一行是普通文字（不是列表、表格、引用、标题、代码），没有问号，最后一句整句说的是「我现在就做」加一个要用工具的动作。中文如「接下来我去」「我先」「让我」，英文如 `let me`、`now I'll`。前面只能有「好的，」这类应答，或者「原理图读完了，接下来……」这种已经做完的事：别的前半句多半是条件或分工（「把 STEP 发来，我马上核对」「外壳归结构，我来画板」）。后面不能再跟分句。这一行里有「请」，或句子里有「你」、否定、条件、「等」「每次」、以后的时间，就不算。单独的「我来……」不算：它也用来提议和分工。
- **不提醒**：回复被截断、用户按了停、剩下不到 2 步（一步调工具，一步说结果）、这一轮提醒过、子助手。
- **那句提醒**以 `[NextEDA reminder]` 开头，写明不是用户说的，并留了退路：在等用户或已经做完就用一句话直说，不要重复上一段，不要做用户没要的事。
- **不当成用户的话**：它在历史里是一条 user 消息（协议只有这个角色），除此之外都另算。说过的话里记成 `{ role: "nudge" }`；折叠时不进交接单的「User requests」，原文里不标 `[user]`。对话搜索、导出、起标题、按用户的话计数，仓库里现在都没有；以后加的时候用 `isNudge` 排除。
- **和对它的回答一起存**：提醒的请求没有回来之前，历史、说过的话、会话文件里都没有它，所以失败或停止不会留下半截。
- **那次请求失败**：前面那段回复保住并照常返回，发 `unfinished_nudge_failed`；账本这一轮记 `failed` 和原因。用户按停的和平常一样。
- **步数和用量**：占一步，用量算进这一轮；账本那一步带 `nudged: true`。`assistant_reply` 一轮仍只发一次，是最后那段。

### 实测

- 句子表（`tests/fixtures/reply-endings.ts`）：该提醒的 85 句认出 61 句，漏 24 句，漏的单列在 `MISSED`；不该提醒的 220 句误伤 0。
- **这个 0 不代表真实误伤率**：句子都是自己写的，规则照着它们改过。改之前拿没见过的句子试了三轮，第一次跑的误伤是 48 句错 10、39 句错 15（专挑难的）、36 句错 2（照平常说话写的）；错的都改了规则并收进表里。
- 审查时由没写规则的一方另写了四批（2027-01-01），每批先写完再跑，数是第一次跑的：

  | 批 | 不该提醒的 | 误伤 | 该提醒的 | 漏 |
  |---|---|---|---|---|
  | 一：没看过规则，照平常汇报、等用户、讲清单写 | 109（中 75、英 34） | 0 | 30 | 17 |
  | 二：看了规则，专挑弱点写 | 36（中 26、英 10） | 26 | — | — |
  | 三：按第二批收窄规则后新写 | 112（中 75、英 37） | 3（原来的规则 5） | 34 | 6 |
  | 四：再收窄后新写 | 97（中 65、英 32） | 0（原来的规则 2） | 23 | 5 |

  误伤几乎都是一种：公告前面还有半句，那半句是条件或分工。所以没有加词，改成只认整句，中文那串排除词从 26 个减到 12 个。代价是漏得更多，「问题在 R5，我现在就修改」「我来更新 BOM」不再提醒。
- 最长的重复文字也在约 1 ms 内判完（以前的写法在 9 万个重复字上要 20 秒），有测试守着。
- `tests/unfinished-nudge.test.ts` 另有行为测试：正好提醒一次、存了再读一样、账本、下一轮还能提醒、上面几种不提醒、请求失败、提醒中途按停、提醒那次请求触发折叠。真窗口见 `docs/桌面端.md`。逐一改坏 19 处，18 处有测试失败；没失败的一处（截断的回复）补了断言。

**没验证**：没有密钥，真实模型一次没跑，所以不知道真实的误伤率、漏掉多少，也不知道模型看到提醒后会不会接着做。有密钥后跑用例 1 数一遍。

**没做**：没有花费上限可守（仓库里只有步数上限）。「没跑检查却说全部通过」是第 13 项的后一半，另做。提醒的请求写到一半断线时，已显示的半段文字留在屏幕上，重开后没有，和别的步骤一样。

## 助手干活时说的话（alma 借鉴第 11 项，2027-01-02）

**原来**：一轮没结束，再说的话不收。助手正在放 5 个电阻，你说「改用 0603」，要么等它全按旧要求放完，要么按停。

这里是运行时的一半：调用的一方能把话递进来。界面还没接。

### 调研（2027-01-02）

| 工具 | 怎么处理 | 来源 |
|---|---|---|
| Claude Code | 正在跑的工具一结束就把排着的话并进同一轮；没送出去的能收回输入框；按 Esc 停下后，排着的接着发 | [官方文档](https://code.claude.com/docs/en/interactive-mode) |
| Codex CLI | 回车并进正在跑的这一轮，Tab 排到下一轮 | [第三方文章](https://codex.danielvaughan.com/2026/03/29/codex-cli-mid-turn-steering/)，没有读源码核对 |
| 用户反映的毛病 | Claude Code 桌面端有人报告排着的话很晚才到、次序乱了，还有一直没送到的 | [#105531](https://github.com/anthropics/claude-code/issues/105531)、[#104517](https://github.com/anthropics/claude-code/issues/104517)，都没有核实 |

### 做法

- `runTurn(..., { heard })`：每次发请求之前，运行时来问一次「这期间用户说了什么」，问到的接在上一步的工具结果后面，同一条消息里。模型准备结束时也问，问到了就不结束，接着做。
- **由运行时来取，不是往里塞**。没取走的始终在调用的一方手里：按了停、或者步数用完，就不再问，那几句还在，该放回输入框还是另起一轮由它定。取走的一定进了对话。
- **取走以后不丢**：取走当场写进会话文件，连图和长粘贴一起，每句一条。之后请求失败、被停、应用被关，重开都在对话里，下一轮接在后面。开头那句不一样：第一步回来才存，失败就撤掉，因为它还在用户手里。所以账本不用另记：`answered` 和 `said` 说的仍是开头那句。
- 正在跑的工具不打断，等它跑完。派出去的子助手也一样：主程等多久，话就等多久。
- 说了话就不再发「说了要做却停下」的提醒。同一个操作连续失败的计数也重新数，正要因此停下时说的也算：人可能正是来纠正它的。
- 不算同意：写工程、花钱照旧弹卡。
- 事件 `user_heard` 说明这一步听到了几句，界面靠它知道什么时候算「已收到」。

### 验证

`tests/said-meanwhile.test.ts` 12 条（假模型、真的会话文件）：工具跑着时说的、准备结束时说的、按停和步数用完时没取走的、请求失败后接着说、应用被关掉、正好赶上整理、只有一张图、连续失败到最后一次时说的、提醒还没发出去时说的、会话文件写不进去、密钥和长粘贴。

审查时另用一次性脚本跑过（2027-01-02，没进仓库）：

- 1,650 段随机对话，每段 5 轮：随机说话（带图、带长粘贴），随机失败、重试、按停、超长降窗口、续写、提醒、连续失败、整理、重开，并在请求和工具调用中途当作进程没了，拿那一刻的文件重开。每次请求两边都轮流、工具结果在前；重开后的历史和说过的话同内存里一样；取走的每句正好一次；按停以后没有再取。改之前跑 200 段，几百处不对。
- 没人说话时，250 段随机对话的 4,738 次请求、会话文件和账本，和加这个功能之前逐字节相同（时间戳、随机编号和耗时抹掉后比）。
- 退回上一个版本也读得开：历史不缺，只是整理时说的话会显示两遍。

**Mistral、Devstral 会退回这种次序**（没有密钥，没复现）：它们不收「工具结果后面直接是用户的话」，报 `Unexpected role 'user' after role 'tool'`，见 [Zed #31736](https://github.com/zed-industries/zed/pull/31736)（补一条空的助手消息）、[Roo Code #11643](https://github.com/RooCodeInc/Roo-Code/pull/11643)（经 OpenRouter 也一样）。停下以后接着说、工具结果带图，本来就这样发；接上界面以后会常见得多，要在发给它们的那一步处理。

没验证：真模型听到以后会不会真的改过来。

## 子助手有时间上限（alma 借鉴第 12 项，2027-01-02）

**原来**：子助手写死最多 40 步，没有时间上限。一个请求最多等 10 分钟没有内容，40 步加起来可以拖几个小时，主程一直干等，只能把整轮停掉。某一步的请求失败时，它前面做过的全丢了，主程只看到一句报错。

### 调研（2027-01-02）

| 工具 | 时间上限 | 到了以后 | 来源 |
|---|---|---|---|
| Gemini CLI | 10 分钟、30 步，等人确认时不计时 | 再给 1 分钟、一次请求，要求马上交报告，不许再用别的工具 | 源码 [local-executor.ts](https://github.com/google-gemini/gemini-cli/blob/4b0312cc/packages/core/src/agents/local-executor.ts)、[types.ts](https://github.com/google-gemini/gemini-cli/blob/4b0312cc/packages/core/src/agents/types.ts) |
| Codex CLI | 只有批量任务有，每个 30 分钟 | 没有查 | [官方文档](https://developers.openai.com/codex/subagents) |
| Claude Code | 文档里没有，只有步数 | 步数用完，交回的部分标成没做完 | [官方文档](https://code.claude.com/docs/en/sub-agents)；有人报告卡了 12 个多小时（[#61405](https://github.com/anthropics/claude-code/issues/61405)，没有核实） |

### 做法

- **30 分钟**；本机和局域网里的模型慢得多，3 小时（`SUBAGENT_TIME_LIMITS`）。地址先看这次请求指定的，没有就看厂商登记的（Ollama 和自定义端点的地址都登记在那里）。数是自己定的：Gemini CLI 的 10 分钟对逐包审一块板子太紧，误停比多等更糟。卡片开着等人的时间不算。
- **到点以后只写报告**：正在跑的工具停下，没跑的不跑；告诉它时间到了，用已有的结果写报告，说清哪些没做。另给上限的十分之一（3 分钟）、最多 2 次请求（太长被拒、折叠后重发的那次不算）；交审查结论（`submit_review`）算写报告，照收，同时告诉它没审完的结论填 `incomplete`。
- **会改东西的工具做到一半被停下**：改了多少说不清。让它写进报告；报告没来，交回的话里点名是哪个工具，提醒先看清再重做。流程里重试这一步时，简报也带着这句。
- **正在路上的那次请求不掐**：它带回来的可能就是报告。最多也只等这 3 分钟，重试的停顿、续写同样。
- 报告也没等到，就把它一路上写过的话和调过的工具交回主程，标明没做完、不算一次审查。主程接着干。
- **不再写死 40 步**：步数说明不了它卡没卡住，逐个读几十个审查包是正常干活。有了时间上限，再加上同一个操作连续失败 3 次就停，已经有头了。角色文件自己写了 `maxTurns` 的照旧。
- **最后一步不跑工具**（写了 `maxTurns` 的）：最后一步要的工具原来照跑，结果却没有人看。没跑的不算失败，不计进「连续失败 3 次」。
- **请求失败也交回已有的部分**，带上厂商的状态码；什么都还没做就照旧报错。流程编排里这一步仍算失败、能重试。
- 计时和批量脚本用同一份代码（`work-clock.ts`）。脚本被到点停下时写明是时间到了，不写成用户停的。脚本自己出错后还有调用没跑完时，按停和到点也立刻停掉它们（原来要等它们跑完）。

**没做**：单独停一个子助手（要界面上有地方点，和「干活时说话」的界面一起做）。直接对子助手说话不做：话说给主程，它在子助手交回后就听到。角色文件里没有加时间这一项，等有人需要再说。

### 验证

`tests/helper-limits.test.ts` 18 条（假时钟）：到点停工具写报告、路上的请求照收、报告也没来、重试停顿和续写中到点、太长被拒后重发、交审查结论、到点还要用工具的、写到一半被停、脚本里的工具、等人不计时、本机模型、并排的互不影响、按停、请求失败、最后一步不跑工具、主程接着干和账本、两家并排审查、流程里失败重试与停止、暂停、预算用完。逐一改坏都有测试变红。审查记录见 [REVIEWS/2027-01-02-helper-limits.md](REVIEWS/2027-01-02-helper-limits.md)。

没验证：真模型（到点后会不会老实写报告、没审完会不会填 `incomplete`）；真的等满 30 分钟；电脑睡眠再唤醒（Windows 的计时包括睡着的时间，醒来可能立刻到点）。

## 粘贴的长内容存进项目，对话里只留开头和编号（alma 借鉴第 20 项，2027-01-01）

**原来**：粘贴 534 KB 的网表，整份进对话。窗口 128K 的模型直接拒绝，1M 的以后每句话都重发一遍。

### 调研（2027-01-01 读的源码）

| 谁 | 超过多少算长 | 怎么办 |
|---|---|---|
| Codex（`tui/src/bottom_pane/chat_composer.rs`） | 1000 字 | 输入框里显示一个占位，发出去时换回全文 |
| Gemini CLI（`ui/components/shared/text-buffer.ts`） | 5 行或 500 字 | 同上 |
| Open WebUI（`MessageInput.svelte`） | 1000 字，要在设置里打开 | 当成一个文本文件上传，默认整份放进上下文 |

三家都只管界面，模型拿到的还是全文，所以解决不了「每句都重发」。长的工具结果早就存盘、按需读回（`ToolOutputGate`），这里用同一套，没有新的存储和新工具。

### 做法

- `runTurn` 的 `pastes`：粘贴的和打的字分开，每段一个文字块，第一行写明多少字、多少行（`src/paste.ts`）。模型因此分得清哪句是用户的话、哪段是贴进来的。
- 一句话里贴的内容合计不超过 32000 字，照旧整段留在对话里。这是 `read_tool_output` 一次能读回的量，更短的存出去，模型也要整段读回来，什么都省不下。超出以后，4000 字以内的一段也还是留着：换成编号加开头结尾，差不多就是这么长。
- 再长的存进 `.nexteda/tool-outputs/<会话>/paste-*.txt`，对话里只放编号、开头 1200 字和结尾 600 字，是 JSON 的再加一行结构。助手用 `read_tool_output` 搜或分段读。
- **存不了就照旧整段放进对话**：只读项目又没有缓存文件夹、角色没有读回的工具、写盘失败，都不截断用户的话。
- 存之前先抹密钥，和说的话一样。
- 截断和分段读都不从一个字中间切：表情和生僻汉字占两个位置，切剩一半 Anthropic 会整个拒收，而且以后每次请求都带着它（见 `docs/PITFALLS/agent.md`）。工具结果走的是同一段代码（`src/tool-output.ts`）。
- 整理历史时，用户的话里留编号和字数，开头一小段记在「存出去的结果」那一栏，同一份贴几次只记一次；整理完还查得到。
- 运行记录只记贴了多少字（`pastedChars`），不抄内容。
- `getTranscript()` 的用户那句带 `pastes`：字数、行数、开头。存出去的只有 1200 字开头，留在对话里的是全文。

### 验证

`tests/paste.test.ts` 15 条，切字的在 `tests/tool-output.test.ts`。同一份 470 KB 的网表：打进去，30 万字上限的假模型拒绝；粘贴进去，下一句话连历史一共不到 4000 字。

**没验的**：真模型会不会主动去搜。
