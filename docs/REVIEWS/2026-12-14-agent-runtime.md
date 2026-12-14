# Verifier 打磨记录：TS / Node Agent 编排运行时（PR #223 / `packages/agent-runtime`）

- **日期**：2026-12-14
- **模式**：打磨（五轮深查：`整体 -> 代码 -> 体验 -> 性能 -> 回归`）
- **范围**：PR #223（分支 `antigravity/agent-runtime`，审前基线提交 `0be4049`），覆盖 `packages/agent-runtime`（4 条模型线路编解码、声明式自定义 Provider 注册与模型路由、Markdown 开放角色与空白上下文子 Agent、MCP stdio 客户端、四类副作用策略与本机命令执行、T1 校验回归）与 `docs/Agent运行时.md`。
- **Verifier**：Antigravity / `gemini-4-neon`

---

## 五轮审查过程与发现

### 第一轮（整体架构与契约边界）

**看了什么**：对照 `docs/架构设计.md` L2、`docs/ENGINEERING.md`、`AGENTS.md` 与 `docs/Agent运行时.md` 三节调研（官方 SDK 选型、10 家多模型路由方案对比、4 家开放角色与子 Agent 调研），检查无治理文件越界，并核对 PR #222 `nexteda-host` MCP 工具注解（`ToolAnnotations`）的跨语言契约。

- 发现 `packages/agent-runtime` 与 Rust `nexteda-host` 之间存在一处契约脱节：`nexteda-host` 已通过 MCP 标准 `ToolAnnotations` 下发 `readOnlyHint` / `destructiveHint` / `openWorldHint`，但 `StdioMcpClient` 与 `PolicyEngine` 丢弃了注解并硬编码工具名集合（见第二轮第 4 项修复）。

### 第二轮（代码正确性、安全与异常路径）

**看了什么**：逐行审读 `src/agent.ts`、`src/models/{router,codec,client,registry,types}.ts`、`src/policy.ts`、`src/exec.ts`、`src/mcp-client.ts` 与 `src/profiles.ts`，先写 9 组会失败的回归测试复现每一处缺陷，再修根因。

确认并修复 7 项正确性与安全缺陷：

1. **【严重安全】跨 Provider 委派与故障回退泄露主厂商凭据与私有端点**（`src/agent.ts:192-233`、`src/models/router.ts:131-206`）
   - **触发**：① `LeadEngineerAgent.handleDelegation` 原先直接 `{ ...this.target, ...resolved }` 展开主程的 `apiKey`、`baseUrl`、`headers`、`compat`，导致主程用 Anthropic 委派 Gemini/DeepSeek 子 Agent 时把 Anthropic 私有密钥与代理头发送给别家；② `ModelRouter.executeWithFailover` 在 429 跨 Provider 回退时无条件把 `baseInput.target.apiKey` 传给 `resolveApiKeys` 且用 `?? baseInput.target.baseUrl/headers`，同样将主厂密钥与代理地址泄露到备选 Provider。
   - **修法**：在 `agent.ts` 与 `router.ts` 中均以 `candidate.provider === base.provider` 为硬边界，仅同厂商时继承显式 `apiKey` / `baseUrl` / `headers` / `compat`，跨厂商委派或回退严格使用目标 Provider 自身配置。
   - **证据与变异对照**：先写测试复现失败（`Expected: "qwen-own-key", Received: "ANTHROPIC_SECRET_KEY"`），修后转绿；变异去掉 `router.ts` 同厂商判断后测试失败（`exit=1`）。

2. **【正确性】主程完全绕过 `ModelRouter` 且子 Agent 丢弃真实角色名**（`src/agent.ts:133-163,210-233`、`src/models/router.ts:131-155`）
   - **触发**：`LeadEngineerAgent.runTurn` 原先直接调用 `this.transport.complete`，即便注入了 `router` 也完全不触发多 Key 轮询、`longContext` 与 `fallbacks`；`handleDelegation` 重复调用 `resolveRoleTarget` 且把 `router` 当普通 `ModelTransport` 传入 `runSubAgent`，导致 `RouteEvent.role` 永远被写死为 `"default"`。
   - **修法**：`LeadEngineerAgent` 与 `runSubAgent` 注入 `router` 时统一走 `router.completeForRole(profile.name, ...)`，既让主程具备多 Key 轮询与故障回退，也让 `RouteEvent.role` 精确记录 `"lead"` 与 `"datasheet-auditor"` 等开放角色名。
   - **证据**：修前主程遇到 429 直接抛错；修后自动回退 `qwen` 并发出 `route_attempt(role="lead")`、`route_fallback` 与 `route_attempt(role="datasheet-auditor")`。

3. **【正确性】异常中断破坏对话历史与 C1 配对 + `exec` UTF-8 截断越界与 Windows 进程树泄漏**（`src/agent.ts:126-175,335-365`、`src/exec.ts:62-168`）
   - **触发**：① 首步 `complete()` 失败后 `this.history` 残留悬空 `user` 消息，下次 `runTurn` 产生连续两条 `user` 消息触发 Anthropic 400；② 工具抛异常（例如 `cwd: ".."` 触发 `resolveContainedCwd` 抛错）会跳过 `tool_result` 追加，永久破坏 T1 C1 配对；③ `exec.ts` 用 UTF-16 `.length` 计数 `maxOutputBytes`，中文输出实际字节数最高超标 3 倍且可能截断多字节字符；④ Windows 下 `shell: true` 超时仅 `child.kill()` 只杀 `cmd.exe`、遗留孙进程挂起管道。
   - **修法**：首步失败回滚用户消息，若上轮中断留下尾部纯 `tool_result` 用户消息则合并后续用户输入保持角色交替；主程与子 Agent 均以 `try/catch` 兜底将异常转为 `is_error: true` 的 `tool_result`；`execProjectCommand` 捕获越界 `cwd` 返回结构化阻断结果；改用 `Buffer` 精确计数并按 UTF-8 码点边界截断（无 `\uFFFD` 乱码且保证 `Buffer.byteLength <= maxOutputBytes`）；超时在 Windows 调 `taskkill /pid <pid> /t /f`、POSIX 用 `detached: true` + `process.kill(-pid, "SIGKILL")` 清理整棵进程树。
   - **证据与变异对照**：`maxOutputBytes: 29` 测中文输出验证字节上限且无 `\uFFFD`，变异去掉码点边界回退后测试失败（`exit=1`）；200 ms 超时子进程测试在 525 ms 内干净退出无挂起。

4. **【安全与契约】MCP `ToolAnnotations` 丢失与本机命令副作用门禁过窄**（`src/models/types.ts`、`src/mcp-client.ts`、`src/policy.ts`、`src/agent.ts`）
   - **触发**：`StdioMcpClient.listTools()` 丢弃了服务端返回的 `annotations`；`PolicyEngine` 仅认硬编码的 6 个只读名和 5 个写工具名，导致第三方只读 MCP 工具被误拦、未知破坏性/联网插件工具漏拦；`classifyCommand` 漏掉单文件删除（`rm` / `del` / `Remove-Item` / `os.remove` / `fs.rmSync`）、Shell 重定向写文件（`>` / `>>` / `tee` / `Set-Content`）、内联脚本联网（Python `urllib` / `requests` / `httpx`、Node `fetch(` / `http.request`）与原生工程文件改写。
   - **修法**：在 `ToolSpec` 增加标准 `ToolAnnotations` 并由 `StdioMcpClient` 透传；`PolicyEngine.evaluateToolCall` / `authorizeToolCall` 优先按 `readOnlyHint` / `destructiveHint` / `openWorldHint` 决策；引入引号感知的 `hasShellOutputRedirection` 并扩充正则覆盖单文件删除、内联联网和原生 EDA 写操作。
   - **证据与变异对照**：在 `mcp-client.test.ts`、`policy-exec-agent.test.ts` 与跨语言 Rust `nexteda-host` 实测中验证 6 只读 / 4 写入工具完全由实发 MCP 注解驱动；变异禁用 `readOnlyHint` 判断后测试失败（`exit=1`）。

5. **【正确性】4 协议编解码边界缺陷（空 `tools`、匿名 Gemini `functionCall`、空剥离消息）**（`src/models/codec.ts`、`src/models/client.ts`）
   - **触发**：`tools: []` 时 `encodeGeminiRequest` 输出 `tools: [{ functionDeclarations: [] }]`（Gemini API 报 HTTP 400）；Gemini 响应省略 `functionCall.id` 时解码为 `""` 在并行调用下撞车；跨厂商剥离纯思考 `assistant` 回合后产生空的 `content: []` / `parts: []` / `{ content: null }` 非法消息。
   - **修法**：`tools.length === 0` 时在 Gemini / OpenAI Responses / Anthropic 请求中省略 `tools`（同时保证 T1 `check.py` 42/42 零违反）；为缺失 `id` 的 Gemini `functionCall` 生成确定性 `gemini_call_<idx>`；跨厂商剥离后无剩余块时跳过空 assistant 回合。
   - **证据与变异对照**：新增边界单测并在变异强制输出 Gemini 空 `tools` 后测试失败（`exit=1`）。

6. **【正确性】Markdown 角色解析漏匹配 EOF `---`、符号链接根目录逃逸、主程未执行 `disallowedTools`、`skills` 未接线**（`src/profiles.ts`、`src/agent.ts`）
   - **触发**：① `indexOf("\n---\n", 4)` 无法识别文件末尾无换行的 closing `---`；② `loadDirectory` 未检查根目录与子目录符号链接 / Windows Junction；③ `LeadEngineerAgent.executeToolCall` 未校验 `allowedToolMap`，模型幻觉调用 `disallowedTools` 仍会被执行；④ `AgentProfile.skills` 解析后未加载进提示词。
   - **修法**：改用 `/\n---(?:\n|$)/` 匹配 frontmatter 结束符；`loadDirectory` 与 `collectMarkdownFiles` 校验 `lstatSync(dir).isSymbolicLink()` 与 `entry.isSymbolicLink()` 拒绝链接逃逸；`LeadEngineerAgent.executeToolCall` 强制校验 `allowedToolMap`；在 `LeadAgentOptions` 与 `SubAgentRunOptions` 接入可选 `resolveSkill` 将 `profile.skills` 注入系统提示词。
   - **证据与变异对照**：新增真实 Windows `mklink /J` / POSIX `symlink` 测试覆盖子目录和根目录链接；变异禁用根目录 `lstatSync` 检查或禁用 `Lead` 工具白名单检查后对应测试均失败（`exit=1`）。

7. **【测试覆盖】补齐 4 条官方 SDK 真实本地 HTTP 协议栈端到端联调**（`tests/providers-routing.test.ts`）
   - **触发**：原先仅对 `openai-chat-completions` 跑过本地 `node:http` 联调，`@anthropic-ai/sdk`、`openai` Responses 与 `@google/genai` 均未走真实 HTTP 链路。
   - **修法**：在本地 `node:http` 测试服务器同时实测 `anthropic-messages`（实测发现 `@anthropic-ai/sdk 1.20.0` 默认发送 `authorization: Bearer ...`）、`openai-responses`（`store: false` + `encrypted_content` 解码）与 `gemini-generate-content`（自定义 `httpOptions.baseUrl` + `x-goog-api-key` + 空 `tools` 省略 + `thoughtSignature` 解码）。

### 第三轮（体验与误报治理）

**看了什么**：检查本机命令分类误报与路由事件准确性。

确认并修复 2 项体验瑕疵：

8. **【好用】`ORDER_PAYMENT_RE` 误伤 `git checkout`**（`src/policy.ts:39`）
   - **触发**：原先匹配裸词 `\bcheckout\b`，工程师运行 `git checkout -b verify-board` 会被误判为 `"account_order_payment"` 下单支付操作。
   - **修法**：收紧为下单/购物车/支付参数与云 CLI 登录模式，同时确认带引号比较（`python -c "print(3 > 1)"`）、JS 箭头函数（`x => x * 2`）与 `git checkout` 均零误报。

9. **【好用】`turn_started` 事件未反映 `longContext` 动态切换**（`src/agent.ts:137-147`）
   - **触发**：原先调用 `resolveRoleTarget(name, 0, model)` 传入硬编码 `0`，长上下文切换后 `turn_started` 上报的模型与实际调用模型不一致。
   - **修法**：传入实时 `estimateHistoryChars(system, this.history)` 保持事件与实际路由一致。

### 第四轮（性能测量与瓶颈定位）

**量了什么**：审查多轮多模态硬件会话的热路径，发现两处明显浪费：
- `estimateHistoryChars`（`src/models/router.ts:276`）原先每轮对整个历史调用 `JSON.stringify(msg).length`，在含原理图/PCB 截图（base64 数 MB）的会话里既反复分配巨型临时字符串，又把 1 张截图误算成 100 万+ 字符导致误触发 `longContext` 换模型；
- `OfficialSdkTransport`（`src/models/client.ts:28-110`）原先每次 `complete()` 都重新 `new Anthropic/OpenAI/GoogleGenAI(...)`，反复丢弃 HTTP Keep-Alive 连接池。

**修法**：
- 将 `estimateHistoryChars` 改为直接遍历块结构，图片按固定 token 等效权重（1000 chars）计入、零 base64 序列化；
- 在 `OfficialSdkTransport` 实例内增加有界（上限 32）SDK 客户端缓存，多步工具循环复用连接池。

**同条件前后实测**（20 轮含 5 张 1 MiB PNG base64 截图的多模态历史，单次统计 50 轮调用，连续测 5 次取中位数）：

| 版本 | 估算值 | 5 次测量（ms / 50 次调用） | 中位数（ms） | 对比 |
| --- | --- | --- | --- | --- |
| 优化前（`JSON.stringify`） | `5,247,543`（误触发长上下文） | `263.722, 205.590, 232.780, 206.616, 246.440` | **232.780** | 基线 |
| 优化后（直接遍历块） | `6,803`（准确） | `0.344, 0.056, 0.050, 0.096, 0.120` | **0.096** | **提速 ~2425×**，消除多模态误判 |

### 第五轮（跨语言联调与全量回归）

**做了什么**：
1. 全量重读 `git diff origin/main...HEAD`，无新问题、无临时文件。
2. 真实跨语言联调：用刚编译的 Rust `nexteda-host.exe`（PR #222）+ Node TS `StdioMcpClient` + `PolicyEngine`（PR #223）实跑 stdio MCP 往返：
   - 发现全部 10 项宿主工具，凭真实 Rust MCP `ToolAnnotations` 自动放行 6 项只读工具、拦截 4 项受管写工具；
   - `workspace_status.root` 无 `//?/` 前缀；
   - `workspace_record_evidence` 传非法枚举时跨进程保留完整根因报错（`unknown variant \`bogus_enum\``）；
   - `resources/read` 正确读取 `nexteda://workspace/project.md`。
3. 跑完本包全量检查、T1 校验器与 `apps/desktop` 回归：
   - `pnpm -C packages/agent-runtime lint`（Biome）：22 文件 0 错误 0 警告；
   - `pnpm -C packages/agent-runtime typecheck` & `build`：0 错误；
   - `pnpm -C packages/agent-runtime test`（Vitest）：5 文件 **21/21 通过**；
   - `python -I testcases/t1-model-adapter/build.py --check && check.py all`：6 样例 42 请求 0 违反，47 反例 0 漏报；
   - 变异对照：6/6 核心安全与边界变异全部被测试击杀（`exit=1`）。

---

## 改动文件清单

- `packages/agent-runtime/src/models/types.ts`
- `packages/agent-runtime/src/models/codec.ts`
- `packages/agent-runtime/src/models/client.ts`
- `packages/agent-runtime/src/models/router.ts`
- `packages/agent-runtime/src/mcp-client.ts`
- `packages/agent-runtime/src/policy.ts`
- `packages/agent-runtime/src/exec.ts`
- `packages/agent-runtime/src/profiles.ts`
- `packages/agent-runtime/src/agent.ts`
- `packages/agent-runtime/src/index.ts`
- `packages/agent-runtime/tests/mcp-client.test.ts`
- `packages/agent-runtime/tests/policy-exec-agent.test.ts`
- `packages/agent-runtime/tests/profiles-subagent.test.ts`
- `packages/agent-runtime/tests/providers-routing.test.ts`
- `docs/Agent运行时.md`
- `docs/REVIEWS/2026-12-14-agent-runtime.md`

## 遗留与未验项

- **未验证（缺少真实密钥）**：真实云端 API Key（Anthropic / OpenAI / Gemini / DeepSeek / Qwen / Kimi / MiniMax）与本机真实 Magpie / OrcaRouter 网关在线联调（已在 `docs/Agent运行时.md` 与 `docs/验收表.md` 标明未验证）。
- **后续 PR 范围**：合并 PR #222 与 PR #223 后在 CI 增加 Rust `nexteda-host` + TS `agent-runtime` 自动化跨语言联调用例。
- **风险（未复现）**：`PolicyEngine.classifyCommand` 属于命令层防误触护栏（针对常见删除/重定向/联网/原生 EDA 写操作），不能替代操作系统级强沙箱；对不受信任仓库默认启用 `untrustedReadonlyMode` 彻底禁止本机命令执行。

---

# 第二次 Verifier 打磨记录：PR #223 增量改动（提交 `f22cc23`）

- **日期**：2026-12-14
- **模式**：打磨（五轮深查：`整体 -> 代码 -> 体验 -> 性能 -> 回归`）
- **范围**：PR #223（分支 `antigravity/agent-runtime`，审前基线提交 `f22cc23`），聚焦 `packages/agent-runtime` 新增的 4 厂商 `usage` 解码、Anthropic Prompt Cache、4 条官方 SDK SSE 流式与 `AbortSignal`、Doom-Loop 熔断、JSONL 会话持久化与两阶段压缩、宿主球权检查、本机命令去引号护栏与异步取消，以及 `docs/Agent运行时.md` / `docs/验收表.md`。
- **Verifier**：Antigravity / `gemini-4-neon`

---

## 五轮审查过程与发现

### 第一轮（整体架构、契约与文档诚实性）

**看了什么**：对照 `docs/架构设计.md` L2/L3、`docs/Agent运行时.md`、`docs/验收表.md`、`docs/ENGINEERING.md` 与 `antigravity/host-mcp-core` 分支 Rust `WorkspaceStatus` 真实源码（`crates/host/src/workspace.rs:230-242, 1085-1116`），逐项核对契约字段与已/未验证声明。

- 确认 Rust `WorkspaceStatus` 使用 `#[serde(rename_all = "camelCase")]`，发出 `mode`（`"readonly" | "managed"`）与 `handoverMode`（`"readonly" | "host_controlled" | "user_editing"`），字段名对齐；
- 发现 `checkHostAllowsLocalExec` 仅读 `structuredContent`、忽略标准 MCP 纯文本 JSON `text` 降级且未拦截 `handoverMode === "readonly"`（见第二轮第 6 项）；
- 发现 `f22cc23` 仅对 `openai-chat-completions` 做过真实本地 HTTP SSE 实测，Anthropic `messages.stream`、OpenAI Responses `stream: true`、Gemini `generateContentStream` 均无本地 HTTP 流式测试覆盖（实测后当即揪出 OpenAI SDK 静默吞 `AbortError` 等严重缺陷，见第二轮第 1 项）。

### 第二轮（代码正确性、安全与边界路径）

**看了什么**：逐行审读 `src/models/{codec,client,router}.ts`、`src/agent.ts`、`src/session.ts`、`src/policy.ts`、`src/exec.ts` 以及实际安装的 `openai 7.74.0` (`core/streaming.mjs`)、`@anthropic-ai/sdk 1.20.0` (`lib/MessageStream.mjs`)、`@google/genai 3.9.0` 源码。先在 `tests/reliability-streaming-sessions.test.ts` 编写 7 组会失败的回归测试（全部 7/7 失败复现），再逐项修根因。

确认并修复 9 项正确性与安全缺陷：

1. **【严重正确性 / SDK 流式取消】OpenAI SDK 静默吞掉流式 `AbortError`，叠加 4 线路流式边界缺陷**（`src/models/client.ts:60-360`、`src/models/codec.ts:697-710`）
   - **证据**：直读 `node_modules/openai/core/streaming.mjs:137-143` 证实 `Stream.fromSSEResponse` 在捕获 transport abort 时直接 `return` 结束 `for await`。导致：① `openai-chat-completions` 流式中途取消返回半截截断回复并被主程当成正常回复入历史与 JSONL；② `openai-responses` 流式中途取消抛出普通 `Error` 而非 `AbortError`，且漏处理 `response.failed`（丢失服务端真实错误信息如 `Upstream GPU overloaded`）、`response.incomplete` 与 `response.reasoning_text.delta`；③ `openai-chat-completions` 流式 `tool_calls` 分片省略 `index` 时按 `toolCallsByIdx.size` 错误拆成多个损坏工具调用；④ Gemini 流式对 `{ text: "", thoughtSignature }` 发空 `text_delta`，非流式 `decodeGeminiResponse` 把 `thought: true` 内部思考当用户可见 `text` 块返回。
   - **修法**：新增 `throwIfSignalAborted` 在 4 条线路流循环后及 `catch` 中统一抛出标准 `AbortError`；OpenAI Responses 补齐 `response.failed`（保留错误码/消息与可重试状态）、`response.incomplete` 与 `response.reasoning_text.delta`；Chat Completions 省略 `index` 时无 `id` 分片追加至最后一个活跃槽位；Gemini 仅对非空文本发 delta 并将 `thought: true` 归入 `thinking` 块（`kind: "gemini_thought"`），保持流式与非流式一致且 T1 42/42 零回归。

2. **【正确性 / Anthropic API 边界】`promptCache: true` 在空 `system` 或空文本尾块上挂 `cache_control`**（`src/models/codec.ts:58-92`）
   - **触发**：`input.system === ""` 或最后一条 `user` 消息末尾存在 `{ type: "text", text: "" }` 时，原实现发出带 `cache_control: { type: "ephemeral" }` 的空文本块（Anthropic API 报 HTTP 400）。
   - **修法**：仅当 `input.system.length > 0` 时转块数组；在消息历史中逆序查找最后一个非空可缓存块（支持 `tool_result`/`image`/非空 `text`）打断点。

3. **【严重数据完整性 / 会话损坏】`step === 0` 压缩双写用户消息、失败回滚制造稀疏数组空洞，以及中断续聊双写 `tool_result`**（`src/agent.ts:232-316`、`src/session.ts:127-145`）
   - **触发**：① `step === 0` 触发 `compactHistory` 在 `complete()` 前即覆盖 `this.history` 并写盘，若 `complete()` 失败则 `this.history.length = rollbackLen` 把已缩容数组拉长制造 `undefined` 空洞导致后续崩溃且 JSONL 残留已回滚用户消息；若 `complete()` 成功并进入多步工具循环，`persistedUserTurn` 未置位会在 `step === 1` 再次落盘同一用户消息；② 中途工具取消后下轮 `runTurn` 经 `appendedToTrailingToolResult` 原地拼接后整条再写 JSONL，重载后出现 `["user","assistant","user","user","assistant"]` 连续 `user` 与重复 `tool_result`（破坏 C1/A2）。
   - **修法**：压缩先在候选 `requestHistory` 上计算并驱动路由估算，`complete()` 成功后才提交到 `this.history`、发 `context_compacted`、持久化快照并置 `persistedUserTurn = true`；非压缩路径仅追加本轮新增 `userBlocks`，并在 `JsonlSessionStore.load()` 遇到纯 `tool_result` 用户消息后紧跟续聊 `user` 块时无损合并（不改 JSONL 契约格式）。

4. **【严重正确性 / C1 破坏】`compactHistory` Stage 2 拆散 `assistant(tool_call)` 与混合 `[tool_result, text]` 用户消息**（`src/session.ts:214-295, 368-378`）
   - **触发**：`isToolResultOnlyUser` 用 `.every(b => b.type === "tool_result")`，当用户消息同时含 `tool_result` 与续聊 `text` 时被误判为普通用户回合，Stage 2 把前一条 `assistant(tool_call)` 折进摘要、留下孤儿 `tool_result` 并前置摘要文本（违反 C1 & A2）。
   - **修法**：Stage 1 `cutIndex`、Stage 2 `split` 逆序回溯及 `firstRecent` 合并统一改为 `hasToolResult`（`.some(b => b.type === "tool_result")`），并对 `NaN` 阈值做 `Number.isFinite` 兜底。

5. **【严重安全】`JsonlSessionStore.load()` 漏检父目录符号链接/Junction，`ensureSafeDir()` 漏检悬空符号链接，且缺记录结构校验**（`src/session.ts:80-150, 316-367`）
   - **触发**：① `load()` 仅对叶文件调 `lstatSync`，若 `.nexteda` 或 `.nexteda/sessions` 为符号链接 / Windows Junction，实测成功越界读取工作区外 `secret.jsonl`；② `ensureSafeDir()` 先调 `existsSync`（会解引用），遇到悬空符号链接返回 `false` 从而绕过 `lstatSync` 检查；③ 遇到 `null` 或 `{"kind":"compaction","history":"not-an-array"}` 抛未处理 `TypeError` 且空行过滤导致报错行号偏移。
   - **修法**：以无解引用 `tryLstat` 合并成 `assertSafePaths(createDirs)` 统一保护 `load()` 与写入路径（覆盖 `.nexteda`、`.nexteda/sessions` 与会话文件含悬空链接）；逐行保留真实 1-based 行号并校验 `message`/`compaction`/`usage` 结构。

6. **【正确性 / Doom-Loop、路由、子 Agent 与宿主降级】**（`src/agent.ts:148-153, 304-316, 610-720, 775-810, 895-935`、`src/models/router.ts:166-278`）
   - **触发**：① 并发多工具一成一败且每步成功工具参数推进（`ok1`/`ok2`/`ok3` + `missing`）被 `buildStepFailureSignature` 误判为 Doom-Loop 熔断；`stableJson` 未忽略 `undefined` 属性键；② `ModelRouter` 遇已取消 `AbortSignal` 仍先发出幽灵 `route_attempt`；③ 故障回退后 `usage` 事件仍把用量归到失败的主厂 `plannedTarget.provider`；④ `runSubAgent` 在最后一步工具回调期间被取消时未发 `turn_aborted` 且误抛 `exceeded maxTurns`；⑤ `checkHostAllowsLocalExec` 忽略纯文本 JSON `workspace_status` 与 `handoverMode === "readonly"`；⑥ `doomLoopThreshold` 传 `NaN` 会静默关闭熔断。
   - **修法**：`buildStepFailureSignature` 在有失败时纳入本步全部调用的 `E:`/`O:` 签名并规范化 `stableJson`；`ModelRouter` 在发 `route_attempt` 前校验取消并补充 `isAbortError` 对 `cause` 的识别与 `resolveFallbackModel`；`LeadEngineerAgent` 与 `runSubAgent` 按 `origin` 准确归因 `usage`；`runSubAgent` 补齐 `complete` 与工具循环后的取消处理；`checkHostAllowsLocalExec` 支持 JSON `text` 降级并拦截 `handoverMode === "readonly"`。

7. **【正确性 / 护栏漏报与进程启动竞态】**（`src/policy.ts:48`、`src/exec.ts:75-112`）
   - **触发**：① `DESTRUCTIVE_SCRIPT_API_RE` 仅匹配 `fs.writeFileSync`，漏报 Node 常见单行写法 `node -e "require('fs').writeFileSync('a','b')"` 及 `from pathlib import Path; Path('x').unlink()`；② `execProjectCommand` 仅在 `authorizeCommand` 前检查 `signal.aborted`，异步审批期间取消仍会 `spawn` 子进程执行；③ 非有限/超大 `timeoutMs` 会触发 Node `TimeoutOverflowWarning` 并在 1 ms 误杀。
   - **修法**：扩充 `DESTRUCTIVE_SCRIPT_API_RE` 覆盖 `require('fs').*` 与裸 `Path(...).*`；在 `authorizeCommand` 后、`spawn` 前复查 `options.signal?.aborted`；钳制 `timeoutMs` 至 `[1, 2_147_483_647]`。

### 第三轮（体验与硬件工程误报治理）

**看了什么**：逐项测试硬件工程师常见脚本与命令行参数在 `PolicyEngine.classifyCommand` 中的误报率，核对 JSONL 损坏报错行号与流式取消响应延迟。

确认并修复 2 项体验瑕疵：

8. **【好用】`PolicyEngine` 2 字母 PowerShell 别名误伤常见硬件术语**（`src/policy.ts:42-190`）
   - **触发**：`DESTRUCTIVE_OP_RE` 与 `NETWORK_UPLOAD_RE` 在全量含引号命令上不区分位置匹配 `ni`/`sc`/`ri`/`rm`/`del`/`tee`/`curl`，导致 `python -c "print('ENIG Ni 3um, SC 70, RI pin, RM 0090, curl of B')"`（镍层 `Ni`、封装 `SC 70`、串口 `RI`、手册 `RM`、磁场 `curl`）与 `python calc.py --package SC 70 --finish Ni 5um` 均触发误报决策卡。
   - **修法**：将 Shell 命令与内联脚本 API 分层：Shell 命令仅匹配 `unquoted` 字符串，且 2 字母易冲突别名（`rm`/`ri`/`sc`/`ni`/`del`/`tee`/`iwr`/`irm`）仅在命令起始位置（行首、`;`、`&`、`|`、`(`、`cmd /c`）生效；内联脚本 API 保持全量匹配。实测 4 条 SDK 流式中途 `AbortSignal` 取消响应耗时均 `<= 22 ms`（Anthropic `21.8 ms`、OpenAI Responses `12.3 ms`、Chat Completions `3.3 ms`、Gemini `6.9 ms`）。

9. **【好用】损坏 JSONL 报错行号因提前过滤空行产生偏移**（`src/session.ts:116-126`）
   - **触发**：文件含空行时 `raw.split(/\r?\n/).filter(...)` 导致第 3 行损坏被报为 `line 2`。
   - **修法**：直接遍历原始行数组并以 `i + 1` 报告真实文件行号，同时减少中间数组分配。

### 第四轮（性能测量与瓶颈定位）

**量了什么**：在 Windows x64 / Node `24.10.0` 下以独立脚本对 `JsonlSessionStore` 500 轮写入与重载（`437.8 KiB`）、`compactHistory` 500 条历史压缩、`PolicyEngine.classifyCommand` 50×18 KiB 长命令各连续跑 5 次取中位数。

发现并修复 2 处真实性能浪费：
- **【严重性能 / ReDoS】`NATIVE_EDA_WRITE_RE` 平方级回溯**（`src/policy.ts:49`）：`\b(?:write|...)\b.*\.(?:eprj3|...)` 在含重复关键字且无 EDA 扩展名的 18 KiB 命令上退化为 $O(N^2)$，50 次调用中位数高达 **`1222.46 ms`**（单次 `~24.4 ms`）。拆分为先测扩展名再线性扫描前缀的 `isNativeEdaWrite`，消除回溯；
- **【I/O 浪费】`JsonlSessionStore.ensureSafeDir` 每次追加做 7 次冗余 syscall**（`src/session.ts:80-97`）：先 `existsSync` 再 `lstatSync` 且每条必调 `mkdirSync`。改为单次 `tryLstat` 且仅目录不存在时建目录，顺带封堵悬空符号链接。

**同条件前后实测（每项 5 次取中位数）**：

| 测量项 | 优化前 5 次（ms） | 优化前中位数 | 优化后 5 次（ms） | 优化后中位数 | 对比 |
| --- | --- | --- | --- | --- | --- |
| `classifyCommand` 50×18 KiB 长命令 | `1205.82, 1223.39, 1222.46, 1234.39, 1206.16` | **1222.46 ms** | `9.81, 8.86, 6.64, 6.76, 6.92` | **6.92 ms** | **提速 ~176.7×**（消除 ReDoS） |
| JSONL 500 轮写入（`437.8 KiB`） | `268.99, 255.97, 229.46, 220.94, 213.61` | **229.46 ms** | `104.87, 91.23, 90.15, 130.21, 90.20` | **91.23 ms** | **提速 ~2.52×**（同时加固链接检查） |
| JSONL 500 轮重载（`437.8 KiB`） | `1.74, 2.14, 1.34, 1.20, 1.17` | **1.34 ms** | `1.52, 1.50, 1.17, 1.38, 0.94` | **1.38 ms** | 持平（新增父目录链接与全记录校验，远低于 5 ms 目标） |
| `compactHistory` 500 条历史 | `0.927, 0.323, 0.301, 0.253, 0.290` | **0.301 ms** | `0.815, 0.295, 0.273, 0.229, 0.303` | **0.295 ms** | 持平 |

### 第五轮（变异对照与全量回归）

**做了什么**：
1. 逐行复核全部 `git diff`，无意外改动、无遗留临时文件，文档口径与实际代码及测试完全对齐；
2. 对全部 12 处核心修复做自动变异对照（逐一撤销单处修复后跑 `tests/reliability-streaming-sessions.test.ts`），并在首次变异发现 3 处测试盲区后补强多步压缩与 Stage 2 逆序回溯用例，最终 **12/12 变异全部被击杀（`exit=1`）**：
   - `M1 codec.ts` 空 `system` 不挂 `cache_control` -> KILLED
   - `M2 codec.ts` Gemini `thought: true` 隔离 -> KILLED
   - `M3 client.ts` Chat Completions 流后 `throwIfSignalAborted` -> KILLED
   - `M4 client.ts` OpenAI Responses `response.failed` 错误透传 -> KILLED
   - `M5 client.ts` Chat Completions 无 `index` 工具调用分片合并 -> KILLED
   - `M6 agent.ts` 首步压缩后多步循环不双写用户消息 -> KILLED
   - `M7 agent.ts` Doom-Loop 并发一成一败进展不误熔断 -> KILLED
   - `M8 router.ts` 预取消 `AbortSignal` 不发幽灵 `route_attempt` -> KILLED
   - `M9 session.ts` `load()` 父目录符号链接/Junction 校验 -> KILLED
   - `M10 session.ts` Stage 2 `compactHistory` `hasToolResult` 保护混合消息 -> KILLED
   - `M11 policy.ts` `require('fs').writeFileSync` 内联护栏 -> KILLED
   - `M12 exec.ts` 异步审批后取消不启动子进程 -> KILLED
3. 复跑全量检查（全部 0 错误 0 警告）：
   - `pnpm -C packages/agent-runtime lint`（Biome）：24 文件 0 错误 0 警告；
   - `pnpm -C packages/agent-runtime typecheck` & `build`：0 错误；
   - `pnpm -C packages/agent-runtime test`（Vitest）：6 文件 **36/36 通过**（`1.38 s`）；
   - `python -I testcases/t1-model-adapter/check.py all`：6 样例 42 请求 0 违反，47 反例 0 漏报。

## 本次改动文件清单

- `packages/agent-runtime/src/models/codec.ts`
- `packages/agent-runtime/src/models/client.ts`
- `packages/agent-runtime/src/models/router.ts`
- `packages/agent-runtime/src/agent.ts`
- `packages/agent-runtime/src/session.ts`
- `packages/agent-runtime/src/policy.ts`
- `packages/agent-runtime/src/exec.ts`
- `packages/agent-runtime/tests/reliability-streaming-sessions.test.ts`
- `docs/Agent运行时.md`
- `docs/验收表.md`
- `docs/REVIEWS/2026-12-14-agent-runtime.md`

## 遗留与未验项

- **未验证（缺真实云端密钥 / 本地网关实例）**：真实云端 API Key（Anthropic / OpenAI / Gemini / DeepSeek / Qwen / Kimi / MiniMax）与本机真实 Magpie / OrcaRouter 在线联调（`docs/Agent运行时.md` 与 `docs/验收表.md` 已诚实标注）。
- **未验证（平台边界）**：Windows 原生 Win32 Job Object（纯 Node 无原生 FFI，留待 Rust 宿主按需承载）；另未开启开发者模式的普通 Windows 权限下文件级符号链接可能无法由测试直接创建（测试已使用免管理员权限的 Windows Directory Junction 验证父目录防护，并在允许文件符号链接的环境自动执行悬空文件链接用例）。
