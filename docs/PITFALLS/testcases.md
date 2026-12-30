# 测试用例踩坑

每一条末尾写「守它的测试」，没有的写「没有测试守」和原因；`docs/PITFALLS/check.mjs` 在 CI 里核对。

## T1 适配层样例（#126，2026-12-10）

- **`python -I` 不把脚本所在目录放进 `sys.path`**：隔离模式下 `import check` 找不到同目录的模块。`build.py` 要复用 `check.py` 的素材生成器，用 `importlib.util.spec_from_file_location` 按路径加载。

  守它的测试：`testcases/t1-model-adapter/build.py` 的 `--check`
- **合成 PNG 的哈希不能依赖 `zlib.compress`**：不同 zlib 实现（含 zlib-ng）即使 level 0 切分 stored 块的大小也可能不同，字节变了哈希就漂。`synth_png` 手写单个 stored deflate 块，只靠 `zlib.adler32` 和 `crc32` 这两个确定性函数，Windows 与 Linux 哈希一致。

  没有测试守：要换一种 zlib 实现才会漂，一台机器上测不出来。
- **长文本不能提交**：长文本会在每家、每步的历史和期望请求里重复出现，夹具体积随步数成倍增长。夹具里用 `{"$text": {seed, chars, sha256}}`、`{"$png": 素材名}` 标记，加载时由 `check.py` 展开；展开后的哈希对不上直接报错，防生成器漂移。

  没有测试守：现在提交的 6 段样例还没有长文本，改坏生成器 `check.py all` 照样过。
- **官方文档地址会跳转**：Gemini 文档 `ai.google.dev` 301 到 `aistudio.google.com`，且默认展示新的 Interactions API（`function_call` 步骤、`call_id`），`generateContent` 的 `functionCall`、`thoughtSignature` 要加 `?generate-content=true`。读文档时先确认是哪一套 API。

  没有测试守：说的是查资料时要注意什么，不是代码行为。
- **官方文档的模型名和时间会前进**：Anthropic 的手动思考（`type: "enabled"`）已标弃用，较新模型直接 400；样例一律用 `adaptive` 加 `output_config.effort`，模型 ID 全部用 `SYNTH-*-MODEL` 占位，避免把某个型号的行为写成断言。

  没有测试守：说的是写样例时怎么取模型名和参数。
- **反例必须在「该违反的地方」才算应用**：Gemini 前一轮里的占位签名被丢掉不违反任何规则（只有当前轮强制），所以丢签名的反例只作用于当前轮的首个 `functionCall`；真实签名与占位值的反例也分开（挪动占位值是 G2，挪动真实签名是 G1）。反例写松了会得到「全部抓到」的假象。

  守它的测试：`testcases/t1-model-adapter/check.py` 的 `run_negatives`

## 运行器（#255，2026-12-22）

- **宿主已经会等还在启动的插件**：`plugins_verify_tool_pins` 对「still starting」的插件自己等，运行器不要再轮询重试（重试正则会把“启动失败”也当成还在等）。

  守它的测试：`testcases/lib/runner.test.mjs` 的 `cases run through the real host: pinning needs the human prompt, which only the named plugin gets`（宿主不等了，钉住这步就失败）
- **钉住的确认文字里有插件 id**，运行器据此只同意点名的那个插件；`nexteda.mfg-check` 这类没点名的 pin 请求会被拒，调用返回 `isError`。

  守它的测试：`testcases/lib/runner.test.mjs` 的 `cases run through the real host: pinning needs the human prompt, which only the named plugin gets`
- **别把本机的密钥环境变量交给宿主**：宿主不需要 API key，运行器拉起它时先去掉名字含 KEY/TOKEN/SECRET/PASSWORD/CREDENTIAL 的变量；`live` 部分自己用 `ctx.env()` 读。

  守它的测试：`testcases/lib/runner.test.mjs` 的 `the host, and so the plugins under it, is not handed the keys in this shell`
- **Node 24 拦不住网络**：`--permission` 到 Node 25 才默认拒绝网络（见 [host.md](host.md)），宿主因此拒绝启动声明不联网的 Node 插件；运行器在 Node < 25 时设 `NEXTEDA_ALLOW_NODE_NETWORK=1` 并写进 `result.json` 的 `warnings`。CI 的 Node 26 那一格是真实的网络隔离。

  守它的测试：`testcases/lib/runner.test.mjs` 的 `cases run through the real host: pinning needs the human prompt, which only the named plugin gets`；`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_refuses_network_none_node_plugins_on_node_before_25`
- **一个工程目录只能有一个宿主**：第二个 `nexteda-host mcp` 报「another NextEDA host holds the workspace lock」并断开。用例里运行器的会话和 Agent 运行时各自要一份 `ctx.seedProject()`。

  守它的测试：`crates/host/src/lib.rs` 的 `managed_workspace_locks_handover_staleness_and_honesty`
- **判定里的“写工程”要有测试**：判定靠宿主 `annotations.readOnlyHint` 加一份写类工具名正则；正则被改坏时单测要能抓到（已变异验证）。

  守它的测试：`testcases/03-ldo-thermal-hazard/judge.test.mjs` 的 `write classification: EDA writers and non-read-only host tools count, readers do not`
- **脚本化假传输的结果不能进厂商对照**：记录里 `modelRun: false`、文件名带 `--scripted`，`compare.mjs` 不把它算作任何厂商的实测通过；用例里的检查项标题也要写「脚本化假传输（不是模型实测）」。

  守它的测试：`testcases/lib/records.test.mjs` 的 `a scripted run goes through the whole chain, is labelled as not a model run, and leaks no key`；`testcases/lib/records.test.mjs` 的 `compare lists scripted records but counts no vendor as passing, and refuses mixed work versions`
- **离线部分的脚本化回放不计入厂商用量**：`ctx.recordUsage` 只在 live 部分生效。

  守它的测试：`testcases/lib/records.test.mjs` 的 `a scripted run goes through the whole chain, is labelled as not a model run, and leaks no key`
- **工作区不干净的记录不能当同版本证据**：`compare.mjs` 拒绝 `work.dirty`。

  守它的测试：`testcases/lib/records.test.mjs` 的 `compare lists scripted records but counts no vendor as passing, and refuses mixed work versions`
- **不要让一个检查项的写法错误消失**：缺字段、重复 id、`unverified` 没写原因、`offline()` 抛错或返回空数组，运行器一律记为 `fail`。

  守它的测试：`testcases/lib/runner.test.mjs` 的 `malformed checks, duplicate ids and thrown errors fail instead of vanishing`；`testcases/lib/runner.test.mjs` 的 `a failing check exits 1; unverified does not fail but --strict does; reason is required`
- **临时工程要用真实路径**：`os.tmpdir()` 给的别名路径（Windows CI 的 8.3 短名 `C:\Users\RUNNER~1\...`、软链接的 `TMPDIR`）和宿主规范化后的授权对不上，插件会报路径越界（原因见 [host.md](host.md)「Node `--permission` 按路径字符串比对」）。`ctx.tempDir()` 返回 `fs.realpathSync.native()` 之后的路径，运行器的真宿主测试在 POSIX 上用软链接的 `TMPDIR` 守着（#302）。

  守它的测试：`testcases/lib/runner.test.mjs` 的 `cases run through the real host: pinning needs the human prompt, which only the named plugin gets`
- **「以提问结束」要看最后一句**：只查回复里有没有问号，「你想选哪个方案？如果你不回复，我就先按 LDO 画了。」也算通过。用例 3 的判定只看最后一条助手消息的最后一句；运行器总把最终回复放在事件末尾，所以「最后一个事件是文字」本身判不出什么。

  守它的测试：`testcases/03-ldo-thermal-hazard/judge.test.mjs` 的 `each broken scripted reply trips exactly its own rule`
- **追溯表里的「通过」要连到本次运行的检查**：固定夹具里写死 `pass`，审图或对账失败时追溯项照样通过。用例 1 的追溯表每条证据写 `check`，按本次运行里那项检查的结果折算（已变异验证：断开 CC1 电阻后追溯项跟着失败）。

  守它的测试：`testcases/01-mcu-sht40-board/trace.test.mjs` 的 `a pass must name a check of this run, and only stays a pass while that check passed`
- **没跑成的厂商记录不能写成脚本化**：缺 key 时没有用量，`modelRun` 为 `false`，按它起文件名会得到 `--scripted`，对照表也标「脚本化假传输」。记录按 `transport` 和 `modelRun` 分成模型实测、脚本化、没有运行三种。

  守它的测试：`testcases/lib/records.test.mjs` 的 `without a key a real run is unverified and names the variable; no cost is invented`
- **运行记录写在仓库里会让下一次运行变“脏”**：`--record testcases/records/...` 的第一份记录是未跟踪文件，第二家跑的时候 `git status` 不干净，`compare.mjs` 就拒绝。判断 `dirty` 时排除 `testcases/records/`。

  守它的测试：`testcases/lib/records.test.mjs` 的 `untracked run records do not make the tree dirty; any other change does`
- **离线项会让“厂商实测通过”虚高**：离线项不需要模型也通过。只看「无失败且有通过」时，`live` 项全是未验证的厂商也会被算进去；要看 `live` 项是否全部通过。

  守它的测试：`testcases/lib/records.test.mjs` 的 `a model run whose live checks did not all pass is not counted as a passing vendor`
- **厂商的报错会回显掩码密钥**：401 的错误文字带密钥尾几位，写进记录前要抹掉。

  守它的测试：`testcases/lib/records.test.mjs` 的 `a vendor that refuses the call leaves the live part not run, with the key removed from the reason`

## 手册抽取核对（#255，2026-12-22）

- **抽出来的单元格不等于版面上的格子**：TPD4E05U06 第 7 页 `VBR` 的 MIN 6.5 与 MAX 8.5 落在同一格（`6.5 8.5`），ESP32-C3 第 21 页脚注号并进数值（`1 0.75×VDD`），AMS1117 第 2 页极限参数和热阻没有框线、抽不成表。预期值按抽取结果写，并在夹具里说明；不能假设列头对得上。

  没有测试守：说的是预期值怎么写，要拿锁定的手册 PDF 才能核。
- **列头不可靠，按列号对**：AMS1117 的 `Min Typ Max` 合在一个列头里。只查「行里有 900」会让 MIN 和 MAX 对调也通过。

  守它的测试：`testcases/lib/datasheet.test.mjs` 的 `a table fact passes only on the right values, in the right columns, of the right row`

## 用例 1 的输入（#251，2026-12-22）

- **合成板过了不说明真图能过**：原来审的是按代码生成的板，封装、制造文件都是为了让检查通过而造的。现在审真机画出的原理图，拿不到的（封装名、PCB、制造文件）就记「未验证」。

  没有测试守：说的是拿什么当用例输入。
- **只有图纸、没有网表时能拼什么**：连接和料号来自画图测试回读核对过的 `schematic.json`，引脚名来自抓取的库数据，阻容值照页面抄录。拼出来的不是导出文件，检查项标题写「真机图纸」，不写「真实导出」。

  没有测试守：只是检查项标题怎么写，判定不靠它。
- **R048 只看 CC 网上有没有电阻**：两个 CC 脚共用一颗、阻值填错它都不报，#346 起由 R061（两脚同网）、R062 / R063（阻值）报。REQ-01 要的是「各自独立的 5.1 kΩ」，用例 1 仍自己判（`c1-cc-resistors`）；用例 5 的共用构造按 R061 判，抓不到算失败（`c5-f1-shared-cc-resistor`）。

  守它的测试：`testcases/01-mcu-sht40-board/board.test.mjs` 的 `REQ-01 wants one 5.1 kΩ resistor to ground on each CC pin`

## 模型部分的判定（#258、#251，2026-12-22）

- **引用页码只核「页存在」挡不住编造**：记分按锁定手册那一页的文字核引的原文（pdftotext，#356）；本次会话里工具真的读过那一页另记一项参考，工具报错的那次不算读过。

  守它的测试：`testcases/01-mcu-sht40-board/judge.test.mjs` 的 `a citation counts only for a page this run read, holding the quoted words`；`testcases/lib/live.test.mjs` 的 `case 1 citations are read from the locked PDF with pdftotext, whatever tool the run used`
- **改法别按文字判**：让模型按固定操作写改法，代码改完和好板逐项相同才算（#356：不拿插件当裁判）。

  守它的测试：`testcases/lib/live.test.mjs` 的 `fixes are judged against the good board, with no checker`
- **问题问得对不对，代码判不了**：关键词匹配是碰运气，给主题清单又等于给答案。单列一项记「未验证」留给人看。

  没有测试守：说的是这一项留给人看，代码没有对错可断言。
- **超轮数、超 token 是失败，不是「没跑」**：模型受理了请求、花了钱、没交出答案。只有厂商没受理才记「未运行」。

  守它的测试：`testcases/lib/live.test.mjs` 的 `a session over the step limit fails, it is not "not run"`；`testcases/lib/live.test.mjs` 的 `a session over the token budget fails`
- **插件工具要钉住模型才看得见**：运行时自己连宿主，钉住确认由用例代替人点（只钉列出的插件）。

  守它的测试：`testcases/lib/live.test.mjs` 的 `a complete and correct audit passes every check`

## 按手册原行核对数值（#372，2026-12-23）

- **引的几个词会在正文里再出现一次**：SHT4x 第 7 页表格行和脚注都写 `supply voltage`，只按“最差的那一行”判会把正确的值判错。以带数值列的那一行为准。

  守它的测试：`plugins/datasheet-extract/tests/selection_tests.rs` 的 `prose_that_repeats_the_quote_and_the_other_ohm_sign_do_not_hide_the_row`
- **同一个符号两个码位**：欧姆号有 U+2126 和 U+03A9，微有 U+00B5 和 U+03BC，比单位前先归一。

  守它的测试：`plugins/datasheet-extract/tests/selection_tests.rs` 的 `prose_that_repeats_the_quote_and_the_other_ohm_sign_do_not_hide_the_row`；`plugins/datasheet-extract/tests/datasheet_tests.rs` 的 `normalization_preserves_signs_and_magnitude_prefixes`
- **拼页面文字要加换行**：上一页末尾的 `°C/W` 和下一页开头的厂家名粘成 `WAcme`，整词匹配就找不到厂家。

  守它的测试：`plugins/datasheet-extract/tests/selection_tests.rs` 的 `a_correct_selection_passes_every_gate`
