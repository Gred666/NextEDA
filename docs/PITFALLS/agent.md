# TS Agent 运行时

每一条末尾写「守它的测试」，没有的写「没有测试守」和原因；`docs/PITFALLS/check.mjs` 在 CI 里核对。

## 中文 Windows 上子进程输出按 GBK 写管道

#223 审查时在 Windows 11（代码页 936）实测：`python -c "print('电阻 R1')"`、`echo 电容`、`dir /b`（含 `元件库` 目录）、`powershell -c "Write-Output 电感"` 写进管道的都是 GBK 字节，按 UTF-8 解码全是 `�`。在同一行命令前加 `chcp 65001` 管不到 cmd 内建命令（cmd 在解析整行时就定了代码页）。

`exec.ts` 以 `windowsHide` 起子进程，Windows 给它一个新的隐藏控制台，代码页是系统 OEM 代码页，与父进程当前 `chcp` 无关（实测父控制台 `chcp 437` 时，子进程里 `echo`、PowerShell 输出仍是 GBK）；查代码页也要用 `windowsHide` 起 `chcp.com` 才对得上。GBK 里没有 `µ`，Python 不设 UTF-8 时打印 `4.7µF` 直接抛 `UnicodeEncodeError`。

做法：子进程环境设 `PYTHONIOENCODING=utf-8`；Windows 上输出不是合法 UTF-8 时，按 `chcp.com` 报告的代码页用 `TextDecoder` 解码（`exec.ts` 的 `decodeCommandOutput`）。不用 `PYTHONUTF8=1`，它还会改掉脚本里 `open()` 的默认编码。

守它的测试：`packages/agent-runtime/tests/policy-exec-agent.test.ts` 的 `decodes Chinese output from Python as UTF-8`；`packages/agent-runtime/tests/policy-exec-agent.test.ts` 的 `decodes cmd builtin output written in GBK`（后一条只在代码页 936 的机器上跑）

（#531 补充，2026-12-25）整块输出按「全 UTF-8 或全 GBK」二选一会在混合输出时失效：一条命令里既有 `echo 电容`（GBK）又有 `python -c "print('电阻 R1 4.7µF')"`（UTF-8），只要有任一行非 UTF-8，整块被当成 GBK 解码，Python 行变成 `鐢甸樆 R1 4.7碌F`。改成按行解码（`decodeMixedLines`）后又踩到两处坑：① GB2312 一级字里 **18.16%**（682/3,755）的单字和 **9.52%**（6/63）的常用硬件词（`目录`→`Ŀ¼`、`芯片`→`оƬ`、`丝印`→`˿ӡ`、`铜皮`→`ͭƤ`、`模式`→`ģʽ`、`停止`→`ֹͣ`）的 GBK 字节本身就是合法 2 字节 UTF-8，单看该行会被误解成拉丁乱码；做法是区分 `utf8_strong`（含 `≥ U+0800`）、`utf8_tech`（`µ°±×÷Ω` 等符号，保 UTF-8）和 `utf8_ambiguous`，后者按最近确定邻行决定（5,000 组 × 10 行 GBK 块实测双字误判率 3.42% → 0.00%）。② 截断尾部缓冲的首字节不能无条件跳过 `(b & 0xc0) === 0x80`：GBK 汉字如 `电`（`0xB5 0xE7`）的首字节 `0xB5` 高两位也是 `10`，只有在跳过续字节后整行成为合法 UTF-8 时才按 UTF-8 截断处理；同时 UTF-8 单行在头尾字节预算处被拦腰切断时，必须先裁掉半个序列再做 `UTF8_FATAL` 校验，否则整行会误落回 GBK 解成乱码。

守它的测试：`packages/agent-runtime/tests/exec-output.test.ts` 的 `resolves all 6 GBK-as-UTF-8 false-positive hardware terms using nearest neighbor context`；`packages/agent-runtime/tests/exec-output.test.ts` 的 `handles mid-character cut boundaries cleanly for both UTF-8 and GBK`

## 后台子进程占着 stdio 管道会让 Node `close` 一直等（2026-12-25，#531）

Node `child_process.spawn` 的 `exit` 在主进程退出时触发，但 `close` 要等所有继承了 `stdout`/`stderr` 的后代进程都关掉句柄才会触发。Windows 实测 `start /b node -e "setTimeout(..., 5000)" & echo parent_done` 在 +68 ms 已 `exit`，超时后执行 `taskkill /pid <已退出父进程> /t /f` 因父进程不在直接报错，结果一直等到后台进程结束才 `close`。此外若中间父进程先退出、孙进程成为孤儿，即使主进程仍在跑，`taskkill /pid <主进程> /t /f` 也找不到孤儿进程。做法：正常退出时清掉主超时定时器、等管道排空 2 秒后不再记录、`child.unref()` 并返回，但要继续读空 `stdout`/`stderr`：主动销毁的话，留下的服务下一次打印就写失败，node 退出码 1、python 报 `OSError`，等于把它杀了（与 `docs/命令护栏.md`「有意留下」相反；结果带 `note` 说明）；超时或取消时 `taskkill` 失败/超时回退 `child.kill("SIGKILL")`，清理后再给 500 ms 排空兜底，超时仍未关管直接销毁管道返回。

守它的测试：`packages/agent-runtime/tests/exec-output.test.ts` 的 `returns ~2s after normal exit when a background process keeps stdout open, without killing it`；`packages/agent-runtime/tests/exec-output.test.ts` 的 `lets the background process it leaves behind go on printing`

测这类场景时别按固定时间猜后台程序起来没有：慢机器上它晚一两秒才写出自己的进程号，等不到就不去结束它，它占着测试文件夹，清理重试超过 10 秒，报 `Hook timed out`；场景根本没成立时测试还会空过。等它写出进程号再往下走，等不到就报错（2027-01-01，把后台程序拖慢 1.5 秒复现）。超时和取消也要排在它写出进程号之后：Windows 上 `taskkill /t` 会把还没来得及写的后台程序一起结束，固定 2 秒取消那条在拖慢 2.5 秒时就等不到进程号。取消等看到进程号再发；超时没法从外面触发，时限给到和等进程号的上限一样（8 秒）。

守它的测试：`packages/agent-runtime/tests/exec-output.test.ts` 的 `returns on time after %s even when an orphaned descendant survives tree-kill holding stdout`

## 追加式 JSONL 的末行可能是半条

`appendFileSync` 写到一半进程被杀，会留下没有换行的半条记录。整份会话因此读不出来，下一条追加还会接在半条后面，变成文件中间的坏行。读取时跳过未换行且解析失败的末行；每个 `JsonlSessionStore` 第一次追加前把它截掉（末行是完整记录、只缺换行时补上换行，不截）。文件中间的坏行仍然报错，不静默跳过。

守它的测试：`packages/agent-runtime/tests/reliability-streaming-sessions.test.ts` 的 `drops an unterminated last line on load and keeps later appends on their own line`；`packages/agent-runtime/tests/reliability-streaming-sessions.test.ts` 的 `still rejects a corrupt record in the middle of the file`

## 宿主按「记的那一刻」绑文件，不是「看的那一刻」（2027-01-01，#546）

`workspace_record_evidence` 把结论绑在收到记录时的文件内容上。复核跑了几分钟，中间用户改了文件，交上来的「没问题」就绑在没人看过的新内容上，宿主也当它有效。开始前记一份 `workspace_fingerprints`，记完和 `boundFiles` 对，不一样就重做。只写 `dependsOn: ["req:R-1"]` 的复核，宿主只记在 `boundObjects` 里，不说是哪个文件，对 `boundFiles` 是空的、查不出来：这时要整份再取一次指纹来比。

反过来，一条结论失效也不都是别人改的：流程后面的步骤自己改了文件，前面的复核在宿主那里同样变成失效。只有这次改动碰到了它绑的文件才去问宿主，不然用户随便动一个别的文件，已经做完的步骤会全部重跑。

守它的测试：`packages/agent-runtime/tests/workflow-runner.test.ts` 的 `was made while the file changed, and is made again`；`packages/agent-runtime/tests/workflow-runner.test.ts` 的 `is made again when the requirement changed under it, which the host's record does not show`；`packages/agent-runtime/tests/workflow-runner.test.ts` 的 `does not have done again what a later step of the workflow outdated itself`

## 各家 usage 的 token 口径不同

Anthropic 的 `input_tokens` 只算最后一个缓存断点之后的部分，提示总量要加 `cache_read_input_tokens` 和 `cache_creation_input_tokens`；OpenAI 和 Chat Completions 兼容接口的输入数已含缓存命中，输出数已含推理；Gemini 的 `thoughtsTokenCount`、`toolUsePromptTokenCount` 与 `candidatesTokenCount`、`promptTokenCount` 分开报。直接照抄字段，回退到另一家后累计数就是两种口径相加。`codec.ts` 解码时统一成「输入含缓存、输出含推理」。

守它的测试：`packages/agent-runtime/tests/reliability-streaming-sessions.test.ts` 的 `reports the same totals for the same request on every vendor`

## 流式输出开始后不能再换 Key 或回退

流到一半的 `overloaded` 属于可重试错误，但前半段已经推给界面，再重试会在后面接一份完整的新回答（实测 `HelHello board`）。`ModelRouter` 一旦转发过增量就直接抛错。

守它的测试：`packages/agent-runtime/tests/providers-routing.test.ts` 的 `does not retry another key once text has streamed to the user`

## `fetch` 和 SDK 各有自己的时限（2027-01-01）

Node 的 `fetch` 连续 300 s 收不到一个字节就断，头和体各一条；Claude 的 SDK 在流开始后另有 5 分钟的 `streamIdleTimeout`，和 `timeout` 是两个参数。只改 `timeout`，本机装载大模型照样到 5 分钟就失败。做法：全部关掉，只留 `stall.ts` 一条。

别为此装 npm 的 `undici`：它的 `Agent` 和 Node 内置的 `fetch` 大版本不同时，每个请求都报 `UND_ERR_INVALID_ARG`（8.14.1 在 Node 24 和 Electron 45 上都是），升级 Electron 就可能撞上。给请求套一层，转交进程自己的 `dispatcher`（`NO_FETCH_TIMEOUT`），用户设的代理也不会丢。

守它的测试：`packages/agent-runtime/tests/wait-and-retry.test.ts` 的 `no wire is cut short by the 300 s clock of fetch, before or during the reply`

## 重试只留一层（2027-01-01）

SDK 默认自己重试 2 次，等的时候什么都不说；外面再包一层，次数就相乘。新建 SDK 客户端都要带上 `NO_SDK_WAITING`，重试只在 `withRetries` 里做。

守它的测试：`packages/agent-runtime/tests/wait-and-retry.test.ts` 的 `six tries in all, each pause up to twice the one before`

## 厂商的限流话里也有 `billing`、`quota`（2027-01-01）

凭一个词判断「没钱了」会两头错。OpenAI 和 Groq 的每分钟限流，话里带着充值页的链接 `…/account/billing`；Gemini 的每分钟限流写的是「exceeded your current quota」；`insufficient` 还会是缺权限、缺资源。反过来，Gemini 一天的额度用完，也照样给 `retryDelay: "1s"`。当成没钱，就不重试，还叫人去充值；当成限流，就白等。改 `isOutOfCredit`、`retryDelayMs` 里的词，先把厂商的原话加进测试。

守它的测试：`packages/agent-runtime/tests/wait-and-retry.test.ts` 的 `what the vendors write when the account is used up`

## 宿主读不到 `.nexteda/`，落盘的工具输出要运行时自己读回

#237 里写「落盘后用 `workspace_read_file` 分片读」，实测不成立：宿主的文件列表与读取一律拒绝 `.nexteda`（`workspace/paths.rs`），只读模式的落盘目录又在应用缓存里。运行时必须自带读回工具（`read_tool_output`），并且只在调用方的工具白名单里确有这个工具时才落盘，否则模型拿到路径也读不了。

守它的测试：`packages/agent-runtime/tests/tool-output.test.ts` 的 `replaces a huge host result by its summary, persists only the summary, and lets the model read it back`；`packages/agent-runtime/tests/tool-output.test.ts` 的 `does not move results to disk when the profile cannot call the read-back tool`

## Anthropic 兼容端点不要发 `ttl`，T1 夹具要关缓存标记

Anthropic 官方端点才有文档保证的 `cache_control.ttl`（`5m` / `1h`），DeepSeek、Qwen 等 Anthropic 兼容端点是否接受没有文档，发了可能 400。编码器只对 provider 为 `anthropic` 发 `ttl`，其余只发无 `ttl` 的 `ephemeral`。

`promptCache` 默认开之后，`system` 变成块列表、末条用户消息带移动的 `cache_control`，T1 的「system 是字符串、前缀逐项相同」检查会失败。T1 是适配器自身不变量的检查，`tests/t1-adapter.test.ts` 编码时显式关闭缓存标记；缓存标记另有 `tests/cache-prefix.test.ts` 覆盖。比较两个请求的前缀前要先剥掉 `cache_control`（Anthropic 文档也这么建议）。

守它的测试：`packages/agent-runtime/tests/cache-prefix.test.ts` 的 `sends no ttl field to Anthropic-compatible vendors, which may reject it`

## 请求前缀不稳的三个来源

工具列表顺序（多插件重连或服务端返回顺序漂移）、工具 schema 的键序（不同序列化器不同）、系统提示里混入随时间或随机变化的内容，都会让前缀逐字节不同，缓存整段失效而且没有任何报错。`tests/cache-prefix.test.ts` 用「宿主每次换序的工具列表 + 逐请求前缀比较」守住前两项，第三项靠同一个前缀比较（混入随机数会失败）。

守它的测试：`packages/agent-runtime/tests/cache-prefix.test.ts` 的 `%s: same tools in another order and key order encode to the same bytes`；`packages/agent-runtime/tests/cache-prefix.test.ts` 的 `$name: each request extends the previous one without touching it`

## 两阶段压缩的真问题是失忆，不是每轮击穿缓存

#237 说旧压缩「每轮击穿缓存」。用旧算法与新算法跑同一个前缀缓存模拟（3 种负载，数字见 `docs/Agent运行时.md`）没有复现：旧 Stage 1 一次清掉所有旧的大结果，批量发生，重建次数与新方案同量级。真正复现的是 Stage 2：每条消息截 220 字符、忽略全部 `tool_result`，再次触发时把上一次的 `[Compacted earlier context ...]` 头再截一遍，小结果负载下第 1 轮的 6 条硬约束全部丢失（0/6）。做法：水位折叠把交接单解析成数据再合并，用户请求逐字保留，不把上一份摘要当文本再摘要。

守它的测试：`packages/agent-runtime/tests/compaction.test.ts` 的 `keeps all 6 hard constraints of turn 1 word for word through 4 or more folds, with one note and no nesting`

## MCP SDK 的取消处理跳过请求编号 0（2026-12-17）

`@modelcontextprotocol/sdk` 1.32.2 的 `Protocol._oncancel` 开头是 `if (!notification.params.requestId) return`，请求编号 0 是假值，第一个被取消的请求永远收不到中止。宿主一次会话里第一个 elicitation 的编号正是 0：直连真实 `nexteda-host`（`--review-timeout-secs 2`）实测，第一个问题的 `extra.signal` 不中止，第二个问题 2 s 后中止。做法：`StdioMcpClient` 自己替换 `notifications/cancelled` 的处理，先交给 SDK 原来的 `_oncancel`（私有方法，按名字取），再按 `extra.requestId` 中止自己记着的那个问题；`mcp-client.test.ts` 的「host withdraws」用例里撤回的就是编号 0 的问题，去掉这一段会失败。SDK 修了以后可以删。

守它的测试：`packages/agent-runtime/tests/mcp-client.test.ts` 的 `tells the handler when the host withdraws the question, and the policy passes it to the card`

## 系统提示里放外部文字：目录只摘一行、引起来，正文按需读（2026-12-22）

技能包目录来自包文件的标题和「适用场景」。直接把正文拼进系统提示有三个问题：每个请求都付一遍几万字的 token；包一更新整段缓存失效；包里的文字（哪怕签过名）带上系统提示的权威。做法见 `pack-catalog.ts`：前缀只有排序后的路径、一行标题、一句话，压成单行、去控制与双向字符、截断、JSON 引号括起来；条数和总长有上限；URI 只收严格匹配。注意不要用 `localeCompare` 排序（区域设置不同字节不同），用码元比较。

守它的测试：`packages/agent-runtime/tests/pack-catalog.test.ts` 的 `treats pack text as data: single line, quoted, no control or direction characters, strict URIs only`；`packages/agent-runtime/tests/pack-catalog.test.ts` 的 `is byte-identical for the same content however the host orders its list, and changes with the content`（区域设置造成的排序差别，单机上测不出来）

## Ollama 不传 `num_ctx` 就静默截断（2026-12-23，#238）

Ollama 的 OpenAI 兼容端点设不了上下文长度，服务端按显存只开 4K、32K 或 256K（官方 context-length 页），超出的部分不报错直接截掉，最先没的是系统提示和硬件约束；空闲 5 分钟卸载模型，提示缓存跟着没了。做法：`ollama` 预设走原生 `/api/chat`（`src/models/ollama.ts`），每次请求带 `options.num_ctx`（就是折叠用的窗口，默认 32768）和 `keep_alive: "30m"`。注意 `num_ctx` 一变 Ollama 就重新加载模型，窗口别在会话中途来回改；用户把窗口写得很大（如 1m）会按这个数开 KV 缓存，显存不够就加载失败。桌面端的自定义端点还走 OpenAI 兼容线路，在那里配 Ollama 仍没有 `num_ctx`。

守它的测试：`packages/agent-runtime/tests/ollama-native.test.ts` 的 `sends num_ctx, keep_alive, the system prompt and tools to /api/chat, not the OpenAI endpoint`；`packages/agent-runtime/tests/ollama-native.test.ts` 的 `sends the window the agent folds to: a stated one, else the 32K default; and a chosen keep_alive`

## 让主程在工具参数里抄文件，花的是最贵的输出 token（2026-12-23，#238）

`delegate_subagent` 原来只有内联 `artifacts: [{ path, content }]`：主程要把文件内容写进工具调用的参数，参数是模型生成的，按输出 token 计费。#238 按 PR #223 估算：抄一份 30 KB 的文件约 1 万个输出 token，改成只传路径约 28 个，差约 357 倍；抄的过程还可能抄错，子 Agent 看到的就不是原文件。做法：`artifactPaths` 只传工程里的相对路径，子 Agent 自己读；内联的 `artifacts` 只留给小片段，合计超过 16 KiB 直接报错，请主程改传路径。同理，任何「让模型把已有的内容原样再写一遍」的接口都该改成传引用。

守它的测试：`packages/agent-runtime/tests/review-hooks.test.ts` 的 `lists the files in the subagent's brief for it to read itself`；`packages/agent-runtime/tests/review-hooks.test.ts` 的 `refuses inline artifacts over 16 KiB in all, and keeps small ones`

## 折叠原文先脱敏，再截短参数

消息进历史时还不认识的密钥（后来才加进环境变量或路由），历史里是原文。折叠要把原文写进文件，写之前得再脱敏一次，而且要在截短工具参数之前做：先截再换，切剩的半个密钥按原文匹配不上。

守它的测试：`packages/agent-runtime/tests/fold-archive.test.ts` 的 `holds no key, not even one that became known after the message was added`

## `orcarouter/auto` 当主程，长会话缓存命中掉到 0（2026-12-23，#238）

`orcarouter/auto` 不是模型，是每次请求各选上游的虚拟路由。主程一轮一轮发下去，上游一换，前面写的提示缓存全作废（#238 实测中途开 `auto` 命中 0%，输入费约 6 倍）。做法：主程跑在它上面时第一轮发一次 `route_warning`，桌面端在对话里说一句，建议主程用固定模型、`auto` 只给一次性的子 Agent；不拦请求。同理，OpenRouter 不给 `session_id` 时按开头几条消息认会话，折叠一换开头就换上游，所以每次请求都带同一个 `session_id`。

守它的测试：`packages/agent-runtime/tests/gateway-affinity.test.ts` 的 `warns once when the lead runs on orcarouter/auto, and not for a fixed model`；`packages/agent-runtime/tests/gateway-affinity.test.ts` 的 `sends the session key as session_id on every request, so the conversation stays on one provider`

## 可选参数没传，功能就悄悄没了（2026-12-26）

`LeadEngineerAgent` 的 `profiles` 不传时不报错，只是没有 `delegate_subagent`。桌面端漏传了，运行时的测试全过，设置里的「复核模型」却从来没用上。做法：能力要在真的 Worker 里测一遍，看网关收到的请求用了哪个模型、带了哪些工具（`apps/desktop/e2e/roles.spec.ts`）。

守它的测试：`apps/desktop/e2e/roles.spec.ts` 的 `主程能派内置复核，复核用的是设置里的复核模型，交回结论留下独立复核记录`

## 去掉一类询问之前，先看它顺带拦着什么（2026-12-31）

Windows 上不再为「删改普通文件」弹卡时，`Set-Content board.eprj3`、`del /q hardware`、`Format-Volume` 原来都是靠这一类拦下的，直接删掉这个分支，它们会一声不响地执行。做法：改之前拿一批命令把旧结果跑出来存成表，逐条看少问的那些会不会动到工程。

守它的测试：`packages/agent-runtime/tests/policy-guarded.test.ts` 的 `Windows, guarded`

## 测护栏时，先让前面的闸口放行（2026-12-26）

`guard-exec.test.ts` 用不带审批处理的 `PolicyEngine` 跑 `echo x>>文件`：重定向先被策略拦下，命令没跑，文件当然没变，护栏失效测试也过。做法：审批一律答应，再断言 `executed` 为真、退出码不是 0。

没有测试守：说的是怎么写测试。

## 子 Agent 返回了一条消息，不等于它做完了（2026-12-25）

空回复、步数用完、连续失败熔断，`runSubAgent` 都正常返回一条助手消息，不抛错。原来只要没抛错就记为「已复核」，导出前的提醒因此消失。做法：按返回值的 `unfinished` 字段判断；凡是「子 Agent 跑过了」会放行什么的地方，都要先看它。

守它的测试：`packages/agent-runtime/tests/review-hooks.test.ts` 的 `does not count a subagent that ran out of steps, and passes on what it had written`；`packages/agent-runtime/tests/review-hooks.test.ts` 的 `does not count a subagent the doom-loop breaker ended`

## 参数解析失败别换成 `{}`（2026-12-25）

`JSON.parse` 失败时返回 `{}`，等于让工具按默认参数跑：没有必填参数的工具都会执行。解析成功也不代表完整：撞到输出上限时，Anthropic SDK 的 `messages.stream()` 把半截 JSON 补成对象，Ollama、Gemini 在服务端自己解析。做法：解码只走 `toolArguments`，停止原因记到 `cutOff`，不完整的调用带 `broken`、不执行。

守它的测试：`packages/agent-runtime/tests/broken-tool-calls.test.ts` 的 `marks arguments that are not a JSON object, saying where they broke`；`packages/agent-runtime/tests/broken-tool-calls.test.ts` 的 `refuses the last call of a reply cut off by the output limit, and only that one`

## 在 JSON 文字上做替换，别吃掉单独的反斜杠（2026-12-25）

藏密钥的正则原来在工具参数的 `JSON.stringify` 结果上跑（现在参数按值逐个脱敏，但本身是 JSON 的工具结果和坏掉的调用原文仍整段过这些正则）。分隔符原来写 `\\?["']?`，遇到 `password:\n…` 会吃掉 `\n` 的反斜杠，占位符前只剩 `\`，`JSON.parse` 抛 `Bad escaped character`。反斜杠只能连着它转义的引号一起匹配：`(?:\\?["'])?`。同理，转义过的文字里密钥前面紧挨着 `\n`，「前面不能是字母」的后顾断言要单独放过它（`redact.ts` 的 `START`）。

守它的测试：`packages/agent-runtime/tests/redact.test.ts` 的 `leaves JSON text parseable when a secret's name is followed by an escaped newline`；`packages/agent-runtime/tests/redact.test.ts` 的 `a prefix after an escaped newline`

## 带调用的消息写进会话后，结果没写成，整份对话就废了（2026-12-26）

各家接口都要求每个工具调用紧跟着有结果。助手消息和结果分两次落盘，中间进程结束，以后每个请求都是 400，重开也一样。做法：`loadSession` 里用 `answerOpenCalls` 给缺的调用补结果。凡是让历史里出现调用的新路径，都要想清楚进程停在这里会怎样。宿主审计日志没有时间字段，不能按时间截「这次调用之后」的条目。

守它的测试：`packages/agent-runtime/tests/resume.test.ts` 的 `opens again and carries on (${wire})`

## 工具调用和结果别按名字配对（2026-12-26）

并行调用和子助手让结果不按开始顺序回来，同名工具很常见；厂商的调用编号也可能重复。凡是要把结果对回某次调用的地方，用事件里的 `callId`，结束看 `tool_ended`，别去历史里找。

守它的测试：`packages/agent-runtime/tests/tool-events.test.ts` 的 `parallel calls end when each is done, under their own id; the history keeps the call order`；`packages/agent-runtime/tests/tool-events.test.ts` 的 `gives its own id to each call, however the vendor numbers them`

## 用户的话不是一发出就进会话文件（2026-12-26）

第一步模型回复回来才写 `.nexteda/sessions/`，之前失败或停止会把它从历史里撤掉。想知道用户说过什么、一轮怎么结束的，读 `.nexteda/turns/`（`readTurns`），别从会话文件推。

守它的测试：`packages/agent-runtime/tests/turn-ledger.test.ts` 的 `stopped by the user before the first reply: what they said is kept`

## 从别人手里取走的东西，当场就要存（2027-01-02）

助手干活时用户说的话，运行时一取走，界面那边就没有了。原来等对它的回答回来再存，应用这时被关掉，话和图就没了；整理对话的快照里又有同一句，重开显示两遍。做法：取走当场写一条会话记录；读快照时，已经有自己那条记录的不再算。开头那句不一样，它失败时会退回给用户，见上一条。

守它的测试：`packages/agent-runtime/tests/said-meanwhile.test.ts` 的 `is in the conversation when the application closes before the reply, with its pictures and pastes`；`packages/agent-runtime/tests/transcript.test.ts` 的 `takes from a snapshot only what has no record of its own`

## 流正常结束，不等于回复说完了（2026-12-26）

OpenAI SDK 遇到 `[DONE]` 或连接提前断开都只是让迭代结束，分不出来；Gemini SDK 同样。做法：没有结束原因又没看到 `[DONE]` 就报错（`client.ts` 的 `watchForDone`）。另外，Anthropic SDK 会拒发预计超过 10 分钟的非流式请求（`max_tokens` 超过 21333）：不流式的路径（子 Agent）默认值压在这个数以内，用户自己设得更大就改走流式。

守它的测试：`packages/agent-runtime/tests/continue-reply.test.ts` 的 `takes a chat stream with [DONE] and no finish reason, but not one with neither`；`packages/agent-runtime/tests/continue-reply.test.ts` 的 `is the model's when streaming and within the SDK's 10-minute bound when not`

## 给 QuickJS 的宿主函数别顺手返回值（2026-12-26）

`vm.newFunction` 的回调返回什么，quickjs-emscripten 就当成这次调用的结果。`(line) => port.postMessage(...)` 返回 `true`，脚本里一调 `console.log` 就抛 `Cannot use 'in' operator to search for 'error' in true`。回调写成带花括号、没有返回值。

守它的测试：`packages/agent-runtime/tests/tool-script.test.ts` 的 `keeps a flood of console.log bounded`

## 桌面端把运行时打成 CommonJS（2026-12-26）

运行时自己是 ESM，单测里顶层 `await` 没事，electron-vite 打主进程时直接失败。要单独起线程的文件还得在 `electron.vite.config.ts` 加一个入口，并确认产物里的文件名和源码里写的一致。

没有测试守：桌面端构建时直接失败，`ci-desktop` 会报。

## 会话文件里不是每句话都有自己的消息记录（2026-12-26）

触发整理的那句用户话只写在那条 `compaction` 记录的快照里（`runTurnSteps`：「never double-persist it」）。要从会话文件里读「说过什么」，只看 `message` 记录会漏掉它；读法见 `session.ts` 的 `load()`。改写入方式时，旧文件仍是这个样子，读法不能删。

从快照里只取文字，不取同一条消息里的工具结果：结果都有自己的记录，快照里多出来的是补给模型看的。应用在一步中途被杀、重开后的第一句话又触发整理时，那里是「The application closed before this call returned…」和宿主审计记录的末尾（2027-01-01 审查时复现）。

守它的测试：`packages/agent-runtime/tests/transcript.test.ts` 的 `takes the message that set off a fold from the snapshot, where alone it was written`；`packages/agent-runtime/tests/transcript.test.ts` 的 `shows a call the app closed on as one without a result, also when the next message sets off a fold`

## user 角色的消息不都是用户说的（2027-01-01）

交接单和自动提醒在历史里都是 user 消息，因为协议只有这个角色。要数用户的话、摘用户的请求、显示对话时，只看 `role === "user"` 会把它们当成用户说的，一直带进交接单和重开后的气泡。按开头的标记认：`isNudge`、`isContractUpdate`、`pasteIn`，交接单见 `compaction.ts`。

守它的测试：`packages/agent-runtime/tests/unfinished-nudge.test.ts` 的 `stays out of a fold's requests and is not labelled as the user in the originals`；`packages/agent-runtime/tests/unfinished-nudge.test.ts` 的 `is asked once, goes on, and reads back the same`

## 截文字别从一个字中间切（2027-01-01）

表情和生僻汉字在 JavaScript 字符串里占两个位置，`slice` 正好切在中间就剩半个。它写进 JSON 是一个落单的 `\ud83d`，Anthropic 会把整个请求退回 400（`no low surrogate in string`，[社区报告过多次](https://github.com/anthropics/claude-code/issues/2108)；本机没接真实厂商试）；它又留在历史里，以后每次都带着，这场对话就再也发不出去。截断之后去掉落单的一半；分段读时别让一段停在一个字中间，下一段从这个字开始，不然两段都读不到它。

守它的测试：`packages/agent-runtime/tests/tool-output.test.ts` 的 `cuts nowhere inside a character: in the parts, around what a search finds, in the shape`；`packages/agent-runtime/tests/paste.test.ts` 的 `is cut between characters, in the note and when it is read back`

## 会话中途别改系统提示（2027-01-01，#659）

厂商的缓存按「工具、系统提示、历史」从头比，系统提示变一个字，后面整段历史都要重发。项目文档改一次就重写系统提示，30 句话改 6 次，缓存用不上的从 5.7% 涨到 20.4%（本机逐字节比）。中途要告诉模型的事放在用户那句话的末尾；等整理历史、缓存本来就要重写时再并进系统提示。

守它的测试：`packages/agent-runtime/tests/pinned-contract.test.ts` 的 `stays as it was when a document changes, and the next message says what did, once`；`packages/agent-runtime/tests/pinned-contract.test.ts` 的 `goes into the system prompt when the history is folded, and the notes go`

## 整理历史时要换的东西，等那次请求成功再换（2027-01-01）

整理先在一份副本上做，请求成功了才换掉真的历史。系统提示、记着「模型知道到哪一版」的状态也要跟着这样做：先换了，请求又失败，历史没整理、系统提示却变了，缓存白丢，模型还会被告知一份它没见过的「原来是什么」。整理那一刻读文件也可能失败（Windows 上编辑器正占着），不能让它结束这一轮。

守它的测试：`packages/agent-runtime/tests/pinned-contract.test.ts` 的 `stays when the request that folds fails: the next message is told of the change instead`；`packages/agent-runtime/tests/pinned-contract.test.ts` 的 `does not end a turn that folds while an editor holds a document`

## 抹密钥在截断之前（2027-01-01）

先截再抹，正好截在密钥中间时，剩下的半把不再像密钥，就漏进了系统提示。先对全文抹，再截、再比较。

守它的测试：`packages/agent-runtime/tests/pinned-contract.test.ts` 的 `hides a key before it cuts the text, so that no half of one is left`

## Electron 里的递归删除会顺着 junction 删到别处（2027-01-01）

Windows 上，Electron 45 自带的 Node（v24.23.0，`ELECTRON_RUN_AS_NODE=1` 实测）跑 `rmSync(dir, { recursive: true, force: true })`，里面有 junction 时会把它指向的文件夹里的文件一起删掉；`dir` 本身就是 junction 时也一样。开发机上的 Node 24.10.0 只删链接，所以单测看不出来。桌面端要清理目录，只删自己放的普通文件，再删空文件夹，不递归。

守它的测试：`packages/agent-runtime/tests/tool-output.test.ts` 的 `removes only the files it puts there, and one folder it cannot remove does not keep the rest`

## 模型的地址多半不在 `target` 上（2027-01-02）

Ollama 和自定义端点的地址记在厂商登记表里，`TurnTarget.baseUrl` 只有主程另外指定时才有，委派给别家时还会特意去掉。只看 `target.baseUrl` 判断「是不是本机模型」，实际使用中几乎总是「不是」，子助手的 3 小时就成了 30 分钟；测试里直接写上地址，看不出来。做法：`target.baseUrl ?? router.baseUrlOf(provider)`，和发请求时取地址的顺序一样。

守它的测试：`packages/agent-runtime/tests/helper-limits.test.ts` 的 `knows a model on this computer by its provider's settings too, where the address is as a rule`
