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
