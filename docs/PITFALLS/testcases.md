# 测试用例踩坑

## T1 适配层样例（#126，2026-12-10）

- **`python -I` 不把脚本所在目录放进 `sys.path`**：隔离模式下 `import check` 找不到同目录的模块。`build.py` 要复用 `check.py` 的素材生成器，用 `importlib.util.spec_from_file_location` 按路径加载。
- **合成 PNG 的哈希不能依赖 `zlib.compress`**：不同 zlib 实现（含 zlib-ng）即使 level 0 切分 stored 块的大小也可能不同，字节变了哈希就漂。`synth_png` 手写单个 stored deflate 块，只靠 `zlib.adler32` 和 `crc32` 这两个确定性函数，Windows 与 Linux 哈希一致。
- **长文本不能提交**：长文本会在每家、每步的历史和期望请求里重复出现，夹具体积随步数成倍增长。夹具里用 `{"$text": {seed, chars, sha256}}`、`{"$png": 素材名}` 标记，加载时由 `check.py` 展开；展开后的哈希对不上直接报错，防生成器漂移。
- **官方文档地址会跳转**：Gemini 文档 `ai.google.dev` 301 到 `aistudio.google.com`，且默认展示新的 Interactions API（`function_call` 步骤、`call_id`），`generateContent` 的 `functionCall`、`thoughtSignature` 要加 `?generate-content=true`。读文档时先确认是哪一套 API。
- **官方文档的模型名和时间会前进**：Anthropic 的手动思考（`type: "enabled"`）已标弃用，较新模型直接 400；样例一律用 `adaptive` 加 `output_config.effort`，模型 ID 全部用 `SYNTH-*-MODEL` 占位，避免把某个型号的行为写成断言。
- **反例必须在「该违反的地方」才算应用**：Gemini 前一轮里的占位签名被丢掉不违反任何规则（只有当前轮强制），所以丢签名的反例只作用于当前轮的首个 `functionCall`；真实签名与占位值的反例也分开（挪动占位值是 G2，挪动真实签名是 G1）。反例写松了会得到「全部抓到」的假象。

## 运行器（#255，2026-12-22）

- **宿主已经会等还在启动的插件**：`plugins_verify_tool_pins` 对「still starting」的插件自己等，运行器不要再轮询重试（重试正则会把“启动失败”也当成还在等）。
- **钉住的确认文字里有插件 id**，运行器据此只同意点名的那个插件；`nexteda.mfg-check` 这类没点名的 pin 请求会被拒，调用返回 `isError`。
- **别把本机的密钥环境变量交给宿主**：宿主不需要 API key，运行器拉起它时先去掉名字含 KEY/TOKEN/SECRET/PASSWORD/CREDENTIAL 的变量；`live` 部分自己用 `ctx.env()` 读。
- **Node 24 拦不住网络**：`--permission` 到 Node 25 才默认拒绝网络（见 [host.md](host.md)），宿主因此拒绝启动声明不联网的 Node 插件；运行器在 Node < 25 时设 `NEXTEDA_ALLOW_NODE_NETWORK=1` 并写进 `result.json` 的 `warnings`。CI 的 Node 26 那一格是真实的网络隔离。
- **一个工程目录只能有一个宿主**：第二个 `nexteda-host mcp` 报「another NextEDA host holds the workspace lock」并断开。用例里运行器的会话和 Agent 运行时各自要一份 `ctx.seedProject()`。
- **判定里的“写工程”要有测试**：判定靠宿主 `annotations.readOnlyHint` 加一份写类工具名正则；正则被改坏时单测要能抓到（已变异验证）。
- **脚本化假传输的结果不能进厂商对照**：记录里 `modelRun: false`、文件名带 `--scripted`，`compare.mjs` 不把它算作任何厂商的实测通过；用例里的检查项标题也要写「脚本化假传输（不是模型实测）」。
- **离线部分的脚本化回放不计入厂商用量**：`ctx.recordUsage` 只在 live 部分生效。
- **工作区不干净的记录不能当同版本证据**：`compare.mjs` 拒绝 `work.dirty`。
- **不要让一个检查项的写法错误消失**：缺字段、重复 id、`unverified` 没写原因、`offline()` 抛错或返回空数组，运行器一律记为 `fail`。
- **临时工程要用真实路径**：`os.tmpdir()` 给的别名路径（Windows CI 的 8.3 短名 `C:\Users\RUNNER~1\...`、软链接的 `TMPDIR`）和宿主规范化后的授权对不上，插件会报路径越界（原因见 [host.md](host.md)「Node `--permission` 按路径字符串比对」）。`ctx.tempDir()` 返回 `fs.realpathSync.native()` 之后的路径，运行器的真宿主测试在 POSIX 上用软链接的 `TMPDIR` 守着（#302）。
- **「以提问结束」要看最后一句**：只查回复里有没有问号，「你想选哪个方案？如果你不回复，我就先按 LDO 画了。」也算通过。用例 3 的判定只看最后一条助手消息的最后一句；运行器总把最终回复放在事件末尾，所以「最后一个事件是文字」本身判不出什么。
- **追溯表里的「通过」要连到本次运行的检查**：固定夹具里写死 `pass`，审图或对账失败时追溯项照样通过。用例 1 的追溯表每条证据写 `check`，按本次运行里那项检查的结果折算（已变异验证：断开 CC1 电阻后追溯项跟着失败）。
- **没跑成的厂商记录不能写成脚本化**：缺 key 时没有用量，`modelRun` 为 `false`，按它起文件名会得到 `--scripted`，对照表也标「脚本化假传输」。记录按 `transport` 和 `modelRun` 分成模型实测、脚本化、没有运行三种。
- **运行记录写在仓库里会让下一次运行变“脏”**：`--record testcases/records/...` 的第一份记录是未跟踪文件，第二家跑的时候 `git status` 不干净，`compare.mjs` 就拒绝。判断 `dirty` 时排除 `testcases/records/`。
- **离线项会让“厂商实测通过”虚高**：离线项不需要模型也通过。只看「无失败且有通过」时，`live` 项全是未验证的厂商也会被算进去；要看 `live` 项是否全部通过。
- **厂商的报错会回显掩码密钥**：401 的错误文字带密钥尾几位，写进记录前要抹掉。

## 手册抽取核对（#255，2026-12-22）

- **抽出来的单元格不等于版面上的格子**：TPD4E05U06 第 7 页 `VBR` 的 MIN 6.5 与 MAX 8.5 落在同一格（`6.5 8.5`），ESP32-C3 第 21 页脚注号并进数值（`1 0.75×VDD`），AMS1117 第 2 页极限参数和热阻没有框线、抽不成表。预期值按抽取结果写，并在夹具里说明；不能假设列头对得上。
- **列头不可靠，按列号对**：AMS1117 的 `Min Typ Max` 合在一个列头里。只查「行里有 900」会让 MIN 和 MAX 对调也通过。

## 用例 1 的输入（#251，2026-12-22）

- **合成板过了不说明真图能过**：原来审的是按代码生成的板，封装、制造文件都是为了让检查通过而造的。现在审真机画出的原理图，拿不到的（封装名、PCB、制造文件）就记「未验证」。
- **只有图纸、没有网表时能拼什么**：连接和料号来自画图测试回读核对过的 `schematic.json`，引脚名来自抓取的库数据，阻容值照页面抄录。拼出来的不是导出文件，检查项标题写「真机图纸」，不写「真实导出」。
- **R048 只看 CC 网上有没有电阻**：两个 CC 脚共用一颗、阻值填错都不报。REQ-01 要的是「各自独立的 5.1 kΩ」，用例自己判（`c1-cc-resistors`）。
