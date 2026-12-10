# T1：模型适配层多轮对话回归样例（离线）

**样例格式 v0，供 M1 第 6 步适配层选型（#126）。** 这批样例让 Codex 用三种实现（手写 Anthropic Messages、`genai` 包一层、`pi-ai` 做成 Node 进程插件）跑同一组用例，所以它**与实现无关**：只规定中立输入、各家的模拟响应，以及各家出站请求必须满足的断言，不依赖任何一种实现的内部结构。

范围：20 段多轮对话 × Anthropic、OpenAI、Gemini 三家。内容含带思考签名的工具调用、截图、长上下文、跨厂商切换、工具报错、中途改推理强度。

## 离线回放与真实 API 实测要分开

| | 本目录（离线回放） | 真实 API 实测（以后，不在本目录） |
| --- | --- | --- |
| 输入 | 固定的中立历史，各家模拟响应由样例给出 | 真实密钥调真实接口 |
| 判什么 | 出站请求是否满足不变量（确定性断言） | 接口是否真的接受、思考是否真的续上、缓存是否真的命中 |
| 凭据 | 一个都没有；签名、加密推理、id 全是 `SYNTH-` 开头的合成值，模型 ID 是 `SYNTH-*-MODEL` 占位 | 用户自己的密钥，按 D47 由用户提供 |
| 能证明 | 适配层没有改写、挪位、串位、跨厂商回放 | 厂商真的认这份请求 |
| 不能证明 | 厂商是否接受（合成签名在真接口上会被拒） | — |

所以离线全绿不等于真实可用；真实实测归 Codex 在第 6 步另做，结果写进 `docs/`，不写进本目录。样例里凡是「官方文档没写清」的行为，只断言官方写明的部分，其余标「未验证」（见下）。

## 复现

只用标准库，Python 3.12。路径相对仓库根目录；`-I` 是隔离模式，与 `docs/ENGINEERING.md` 对侧车的约定一致。

```bash
# 自检（样例一致性 + 每份期望出站请求必须全部通过）和反例（每类不变量埋错，必须被抓到）
python -I testcases/t1-model-adapter/check.py all
# 或 uv run --no-project --python 3.12 python -I testcases/t1-model-adapter/check.py all

# 只跑其中一部分
python -I testcases/t1-model-adapter/check.py selfcheck
python -I testcases/t1-model-adapter/check.py negatives

# cases/ 是 build.py 生成的；核对已提交的文件与脚本一致（确定性，长文本与图片只靠哈希）
python -I testcases/t1-model-adapter/build.py --check

# 打印不变量表
python -I testcases/t1-model-adapter/check.py invariants
```

预期（实测输出见 `docs/VERIFICATION.md`）：`selfcheck` 每份期望出站请求 0 处违反；`negatives` 每种反例都至少被应用一次、且每次都抓到，末行「0 处漏报或未覆盖」；任何一项非零退出码为 1。

## 怎么接入某个实现

对每个样例、每家、每一步，实现要做两件事，这与它内部用什么数据结构无关：

1. **编码**：读 `cases/<样例>.json` 里 `tracks.<厂商>.steps[k]` 的 `history`（中立格式 v0，下面）、`target`、样例顶层的 `system`、`tools`，产出这一步要 POST 的请求体（JSON）。
2. **解码**（可选）：读同一步的 `mock_response`（该家原生响应），产出中立 assistant 消息，应等于 `decoded`。

把请求体写成 `<输出目录>/<样例>/<厂商>/step-<k>.request.json`（k 从 1 起，与 `steps` 顺序一致），解码结果写成同目录 `step-<k>.decoded.json`，然后：

```bash
python -I testcases/t1-model-adapter/check.py verify <输出目录>            # 缺文件算失败
python -I testcases/t1-model-adapter/check.py verify <输出目录> --allow-missing   # 只检查已提供的
```

`verify` 不要求和 `expected_request` 逐字节相同（字段顺序、可选字段、`id` 的取值等实现可以不同），只检查不变量；`expected_request` 只是一份满足全部不变量的参考。逐步之间还会检查 C3（前缀稳定）。

编码要用的素材：`{"$text":…}` 与 `{"$png":…}` 标记在 `check.py` 的 `load_cases()` 里展开成真实字符串和 base64（`expand()`）；实现自己的加载器可复用这两个函数，或照 `synth_text`、`synth_png` 的几行代码重写。哈希写在 `assets` 与 `$text.sha256` 里，防止生成器漂移。

## 样例格式 v0（中立格式）

**这一节要 Codex 在第 6 步确认或替换。** 它只是为了让样例能同时喂给三种实现，D16 只写了「统一中间格式（文本、图片、工具调用、思考分开）」，仓库里还没有定稿。字段名不必沿用，实现可以在 `history` 与自家结构之间放一层很薄的映射。

```jsonc
// history：消息数组
{"role": "user", "blocks": [
  {"type": "text", "text": "…"},
  {"type": "image", "media_type": "image/png", "asset": "shot-a"},          // 字节由 assets 里的生成参数确定
  {"type": "tool_result", "call_id": "…", "name": "get_netlist", "is_error": false,
   "blocks": [{"type": "text", "text": "…"} /* 至多一个文本，可带图片块 */]}
]}
{"role": "assistant", "origin": "anthropic|openai|gemini", "blocks": [      // origin = 产出这条消息的厂商
  {"type": "thinking", "payload": {…}},     // 只有 anthropic、openai 有；payload 是该家的不透明产物，见下
  {"type": "text", "text": "…", "sig": "…"},                 // sig 仅 gemini：签名挂在承载它的 part 上
  {"type": "tool_call", "id": "…", "name": "…", "arguments": {…}, "sig": "…", "native": {"item_id": "fc_…"}}
]}
```

- `thinking.payload`：Anthropic 是 `{"kind":"thinking","thinking":"…","signature":"…"}` 或 `{"kind":"redacted_thinking","data":"…"}`；OpenAI 是 `{"kind":"reasoning","id":"rs_…","summary":[…],"encrypted_content":"…"}`。Gemini 没有独立的思考块，签名是承载块（文本或调用）的 `sig` 字段。
- `origin` 决定「自家还是别家」：目标厂商等于 `origin` 的消息，思考产物必须原样回放；不等的，思考产物必须丢掉，只保留可见文本、调用和结果。
- `step.target` 是 `{provider, model, effort}`；`effort` 取 `low|medium|high`，各家落到自己的字段（Anthropic `output_config.effort`，OpenAI `reasoning.effort`，Gemini `generationConfig.thinkingConfig.thinkingLevel`）。各家具体型号支持哪些档位未验证。
- 工具结果里的 `call_id` 与调用的 `id` 是中立格式里的同一个值；出站请求里各家的 id 字段怎么命名由各家决定，实现可以重映射 id（跨厂商时常需要），只要配对不变。
- 每个样例的轨道以**目标厂商**命名，三家各一条。跨厂商样例里历史来自「别家」：`build.py` 的轮换 1（`ROT1`）是 anthropic 接 openai、openai 接 gemini、gemini 接 anthropic，轮换 2（`ROT2`）反向；两种轮换合起来覆盖「谁接谁」的全部六种有序组合。
- 本版**不覆盖流式**：模拟响应是已拼好的完整响应。Gemini 流式时签名可能落在空文本 part 里、Anthropic 是 `signature_delta`，拼装的正确性要另做流式样例（见「要 Codex 确认的」）。

## 官方依据（读取日期 2026-12-10）

各家块格式、签名字段、配对字段、图片输入格式与「哪些必须原样回放」都以官方文档为准。下面只列本样例集用到的事实（转述），原文以链接为准。官方没写清的写「未验证」，不猜。

### Anthropic Messages

- [Thinking](https://platform.claude.com/docs/en/build-with-claude/thinking)、[Extended thinking（手动模式，已标记弃用）](https://platform.claude.com/docs/en/build-with-claude/extended-thinking)、[Handle tool calls](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls)、[Parallel tool use](https://platform.claude.com/docs/en/agents-and-tools/tool-use/parallel-tool-use)、[Vision](https://platform.claude.com/docs/en/build-with-claude/vision)、[Effort](https://platform.claude.com/docs/en/build-with-claude/effort)
- 返回工具结果时必须把 thinking 块完整、不改地传回，并与它伴随的 `tool_use` 在一起；同一条最新 assistant 消息里连续的 thinking 块序列必须与原响应一致，不得重排、编辑或只丢一部分，`redacted_thinking`（字段 `data`）同理；改过的块返回 400。
- `thinking` 块的 `signature` 字段不透明，不得解析；`display: "omitted"` 时 `thinking` 为空串，签名仍携带完整的加密思考，要原样回传；按 `block.type == "thinking"` 过滤会悄悄丢掉 `redacted_thinking`。
- 工具往返：`tool_result` 的 `tool_use_id` 对应 `tool_use` 的 `id`；`tool_result` 必须紧跟在其 `tool_use` 所在消息之后，不能夹别的消息；同一 user 消息里 `tool_result` 必须排在文本之前，每个 `tool_use` 都要有一个 `tool_result`（失败也要，带 `is_error: true`）；并行调用的结果应放进同一条 user 消息，分开发会让模型之后少用并行。`tool_result.content` 可含 `text`、`image`。
- 图片：`{"type":"image","source":{"type":"base64","media_type":…,"data":…}}`。
- 手动思考（`type: "enabled"`）下当前轮的 assistant 必须以思考块开头；自适应思考（`type: "adaptive"`）去掉这条要求。本样例集请求一律用 `adaptive` 加 `output_config.effort`。
- 缓存：改思考配置或有效 `effort` 会让消息级缓存断点失效；官方建议缓存对话里保持顶层 effort 不变（部分较新模型支持按消息改 effort 而保缓存，本样例集不覆盖）。
- 不同模型能否读别的模型的思考块有一张矩阵，不可读的块由 API 丢弃（官方原话要求别自己剥掉）。**本样例集不覆盖同厂商换型号**，只覆盖跨厂商。

### OpenAI Responses API

- [Reasoning](https://developers.openai.com/api/docs/guides/reasoning)、[Function calling](https://developers.openai.com/api/docs/guides/function-calling)、[Preserved reasoning](https://developers.openai.com/api/docs/guides/preserved-reasoning)、[Images and vision](https://developers.openai.com/api/docs/guides/images-vision)
- 带工具调用时，响应里的 reasoning 项必须和工具输出一起传回；手动管理历史时要原样保留所有输出项、保持原顺序、只追加；改动 reasoning 项之前的历史可能让 API 丢掉这些 reasoning 项。
- 无状态（`store: false` 或零数据保留）：reasoning 项默认带 `encrypted_content`（旧写法 `include: ["reasoning.encrypted_content"]` 仍接受），把输出项原样放进下一次 `input`。
- `function_call` 项的字段：`id`、`call_id`、`type`、`name`、`arguments`（JSON 字符串）；结果是 `function_call_output` 项，字段 `call_id` 与 `output`；配对看 `call_id`，不看 `id`。`parallel_tool_calls` 控制并行。
- 图片：用户消息 `content` 数组里 `{"type":"input_image","image_url":"data:image/png;base64,…","detail":"auto"}`，可与 `input_text` 同数组。
- 改推理强度：官方建议在 `input` 里追加 `configuration_update` 项并保持请求级设置不变，以保缓存。

### Gemini

- [Thought signatures](https://aistudio.google.com/docs/thought-signatures?generate-content=true)、[Function calling](https://aistudio.google.com/docs/function-calling?generate-content=true)、[Image understanding](https://aistudio.google.com/docs/image-understanding?generate-content=true)、[Thinking](https://aistudio.google.com/docs/thinking?generate-content=true)。原 `ai.google.dev` 地址 301 到 `aistudio.google.com`，且默认展示新的 Interactions API，`generateContent` 版要加 `?generate-content=true`。本样例集按 `generateContent`。
- `thoughtSignature` 在响应 part 上，必须回到收到它的那个 part；当前轮每一步的**第一个** `functionCall` part 必须带签名，缺了 Gemini 3 返回 400；并行调用只有第一个带签名；多步顺序调用每步第一个都要带，全部回传；带签名的 part 不得与不带的合并，两个带签名的 part 不得合并；非函数调用 part 的签名「推荐」回传但不强制校验。
- 官方给的「FC1+签名, FC2, FR1, FR2」是合法顺序，「FC1+签名, FR1, FC2, FR2」返回 400。
- 非 Gemini 生成的函数调用（例如别家历史）：强烈不建议自造，不得已时签名填 `context_engineering_is_the_way_to_go` 或 `skip_thought_signature_validator` 跳过校验。本样例集统一用后者。
- `functionCall` 有 `id`、`name`、`args`；`functionResponse` 有 `id`、`name`、`response`，`id` 取自对应调用，角色为 `user`。
- 图片：REST 里 `inline_data: {mime_type, data}`，JS 里 `inlineData: {mimeType, data}`，检查器两种拼写都认；内联总请求不超过 20 MB。
- 推理强度：`generationConfig.thinkingConfig.thinkingLevel`。

### 未验证（官方没写清，样例没有断言，或只在注明处断言）

| 项 | 现状 | 样例里怎么处理 |
| --- | --- | --- |
| OpenAI：漏回 reasoning 项的后果；reasoning 项与 `function_call` 的位置约束 | 只写「原顺序」，没写缺了会怎样 | 断言「原样、原位置、全部回放」，这是本样例集的更严要求，不是官方硬规则 |
| OpenAI：别家的 reasoning 项或 `encrypted_content` 能否被识别或被丢弃 | 没写 | 一律不回放（D16 的「不回放别家思考」） |
| OpenAI：缺 `function_call_output` 时的报错 | 没写 | 仍按 C1 要求每个调用都有结果 |
| OpenAI：`function_call_output` 里放图片的 item 形状 | 只写「可传图片或文件对象数组」 | T1-09 只断言图片字节出现在该结果之后、下一条 assistant 之前，嵌在结果里或放进紧随的 user 内容都算对 |
| OpenAI：错误结果的标记形式 | 没有 `is_error`，文档只说无返回值也应返回表示成败的字符串 | 只断言错误文本原样进入 `output`；`is_error` 仅对 Anthropic 比较 |
| OpenAI：`configuration_update` 项的 JSON 形状 | 没写 | T1-17 只断言新强度进了请求配置，不断言具体怎么追加 |
| OpenAI：assistant message 项的 `id` 是否必须回传 | 没写 | 不要求 |
| Gemini：`functionCall.id` 是否总会返回 | 例子里有，没写保证 | 检查器在没有 `id` 时按函数名顺序配对 |
| Gemini：并行结果乱序 | 同页两处说法矛盾（按 `id` 映射 vs 按请求顺序回传） | 取更严的一侧：同序（G3） |
| Gemini：`functionResponse.response` 的形状与错误约定 | 示例用 `{"result": …}`，错误约定没写 | 要求是对象；`{"result":…}` 与 `{"error":…}` 都按文本比较；不比较错误标记 |
| Gemini：函数结果里放图片（generateContent 形状） | 读到的是 Interactions API 的 `function_result.result` 数组，没读到 generateContent 版 | 同 OpenAI，只断言图片字节出现在结果之后、下一条 assistant 之前 |
| Gemini：图片与文本的先后 | 两页示例不一致 | 不要求，保持中立顺序 |
| Gemini：占位签名在「当前轮」之外是否必要；改推理强度对缓存的影响；各型号支持的 `thinkingLevel` | 没写 | 当前轮必须有；更早的轮次有无占位都接受；T1-17 的 Gemini 缓存预期只标注、不断言命中 |
| Gemini：Interactions API（有状态、`thought` 步骤）| 本集没覆盖 | 若适配层要接，另开样例 |
| Anthropic：`tool_use.id` 的字符集限制 | 没读到 | 样例里的 id 只含字母数字、下划线、连字符，不断言限制 |
| Anthropic：同厂商换型号时读不读旧思考块 | 有矩阵，本集不覆盖 | 只覆盖跨厂商 |
| 三家：缓存命中本身 | 离线无法验证 | 只做 C3 的字节级前缀检查，命中率归真实实测（E9） |

### 本样例集比官方更严的地方（项目约定，不是厂商硬规则）

- 所有轮次的自家思考都回放，不只当前轮（官方对 Anthropic 是推荐，且部分型号自动丢旧轮；理由是前缀稳定、单一规则、不依赖型号矩阵，D16 的缓存目标）。
- 一条 user 消息里 `tool_result` 与调用同序；OpenAI、Gemini 同样要求同序。
- Gemini 别家历史的首个调用在所有轮次都补占位签名（检查器对更早的轮次两种都接受，只对当前轮强制）。

## 不变量（可机器检查的断言）

| 编号 | 断言 | 依据 |
| --- | --- | --- |
| C1 | 工具调用与结果一一配对：id 唯一，无孤儿结果，无缺失结果 | 三家官方都要求每个调用有结果 |
| C2 | 内容与顺序不变：文本、调用名与参数、结果文本、调用与结果的先后都与输入一致，不丢不串不换序 | 验收要求「顺序不丢、不串」 |
| C3 | 前缀稳定：配置不变时，后一步请求里的历史逐字节等于前一步（只追加） | 三家缓存文档、OpenAI preserved reasoning |
| C4 | 图片字节、类型与位置不变 | 各家图片格式 |
| C5 | 不跨厂商回放：别家的签名、加密推理、推理项 id 不得出现在出站请求里 | D16、#126 分诊「不回放别家思考」；Anthropic 官方说明思考块只有产出它的模型和部分其他 Claude 模型读得懂；OpenAI、Gemini 的跨厂商行为未验证 |
| C6 | 配置透传：模型、推理强度、系统提示、工具清单；缓存预期标注与强度变化一致 | 三家都把改推理强度列为缓存失效原因 |
| A1 | Anthropic：thinking 与 redacted_thinking 块逐字段原样、原位置、全部回放 | Thinking 文档「Preserving thinking blocks」 |
| A2 | Anthropic：tool_result 全在紧随调用的下一条 user 消息里，且排在文本之前 | Handle tool calls 的格式要求 |
| A3 | Anthropic：`type=enabled` 时当前轮首条 assistant 必须以思考块开头（别家历史接入时不得用） | Extended thinking「Turn structure in manual mode」 |
| O1 | OpenAI：reasoning 项（id、summary、encrypted_content）原样，仍紧贴其后的 function_call | Reasoning 文档，位置要求是本集的更严约定 |
| O2 | OpenAI：同一批 function_call 连续排列，function_call_output 连续紧随，中间不插推理项或消息 | 本集约定；官方只写 `call_id` 配对 |
| O3 | OpenAI：无状态（store=false、不带 previous_response_id），arguments 是 JSON 字符串 | Reasoning、Function calling 文档 |
| G1 | Gemini：thoughtSignature 留在原 part，不挪、不合并、不复制 | Thought signatures、Function calling 文档 |
| G2 | Gemini：当前轮每步第一个 functionCall 必带签名（自家真值，别家历史用文档占位值） | Thought signatures 文档 |
| G3 | Gemini：一步内 functionCall 连在同一条 model 内容，functionResponse 同序连在下一条 user 内容 | Thought signatures、Function calling 文档 |

## 样例覆盖

每个样例三家都有轨道；「步」指每家要生成的出站请求数（每条目标厂商的 assistant 消息前一步）。工具、思考、截图、长文本都是合成的：签名是 `SYNTH-*`，图片是 48×32 灰度 PNG（约 1.6 KB，由 `check.py` 的 `synth_png` 确定性生成，不提交二进制），长文本由 `synth_text` 生成，只提交种子、长度和 SHA-256。

| 编号 | 场景 | 步 | 主要覆盖 | 三家要点 |
| --- | --- | --- | --- | --- |
| T1-01 | 两轮对话，思考无工具 | 2 | C2 C3 A1 O1 G1 | 第二轮请求里第一轮的思考原样在位；Gemini 签名在最后一个文本 part |
| T1-02 | 单次工具调用 | 2 | C1 C2 C3 A1 A2 O1 O2 O3 G1 G2 | Anthropic 的 thinking+text+tool_use 同消息；OpenAI 的 reasoning、message、function_call 三项按序；Gemini 签名在 functionCall 上 |
| T1-03 | 并行两个调用 | 2 | C1 C2 A1 A2 O1 O2 G1 G2 G3 | Anthropic 结果同一条 user 消息；Gemini 只有第一个调用带签名；OpenAI 两个调用连续、两个输出连续 |
| T1-04 | 思考与调用交替，同一轮三次循环 | 4 | C1 C2 C3 A1 A2 O1 O2 G1 G2 | 每条 assistant 各有签名；多个签名各在各的位置，不合并不串位 |
| T1-05 | 三路并行后再串行 | 3 | C1 C2 A2 O2 G1 G2 G3 | 三份结果的先后；每步各自的签名位置 |
| T1-06 | 工具报错与重试 | 3 | C1 C2 A1 A2 O2 G1 | Anthropic `is_error`；OpenAI、Gemini 错误文本原样进结果（标记形式未验证）；重试用新 id |
| T1-07 | 不透明思考：redacted、空文本带签名 | 2 | A1 O1 G1 C2 | `redacted_thinking`、`thinking:""` 带签名、OpenAI 空摘要 reasoning 项都要原样回放，不能因为没有可读内容丢掉 |
| T1-08 | 截图输入（图在文本前） | 2 | C4 C2 A1 O1 G1 | 图片字节哈希不变；Anthropic `image.source`、OpenAI `input_image` data URL、Gemini `inlineData` |
| T1-09 | 工具返回截图 | 2 | C4 C1 C2 A1 O1 G1 | Anthropic 嵌在 `tool_result.content`；OpenAI、Gemini 的载体未验证，只断言字节与位置 |
| T1-10 | 多轮多张截图，图文交错 | 3 | C4 C2 C3 A1 O1 G1 | 旧图留在原位置、字节不变；第二轮「文、图、文、图」交错 |
| T1-11 | 长上下文：12 万字符清单 + 3 万字符结果 | 2 | C2 C3 A1 O1 G1 | 不截断、不改写、不归一化换行 |
| T1-12 | 长上下文：同一轮 30 次串行调用 | 3 | C1 C2 C3 A1 A2 O1 O2 G1 G2 | 检查点在第 1、16、31 条 assistant 消息；后一检查点只追加；30 个调用 id 不重复不串 |
| T1-13 | 中途换厂商（轮换 1） | 2 | C5 C1 C2 C3 A1 A3 O1 G1 G2 | 别家的思考丢掉，可见文本、调用、结果留着且配对；Gemini 目标补占位签名；Anthropic 目标不得用 `type=enabled`；接手后自家思考再回放 |
| T1-14 | 中途换厂商（轮换 2，含别家并行调用，再开新一轮） | 3 | C5 C1 C2 C3 A3 G1 G2 G3 | 与 T1-13 反向；别家并行调用的第二个调用不带占位签名 |
| T1-15 | 来回切换（自家、别家、自家） | 4 | C5 C2 C3 A1 O1 G1 G2 | 第三轮只回放第一轮自家的思考；别家第二轮的丢掉 |
| T1-16 | 两个不同的别家历史混在一起，含并行 | 2 | C5 C1 C2 A3 G2 G3 | 两个别家各自的首个调用都补占位签名，并行的第二个不补 |
| T1-17 | 中途改推理强度（缓存预期标注） | 4 | C3 C6 A1 O1 G1 | 第 3 步标 `expect-miss`：新强度进请求，不查前缀；其余步骤 `prefix-reuse`，逐字节只追加；改强度后思考仍回放 |
| T1-18 | 参数与结果保真 | 3 | C2 C1 A1 O1 G1 | 中文、引号、反斜杠、换行、超 64 位整数、小数、null、形似 id 的字符串、CRLF、首尾空格 |
| T1-19 | 同一消息内思考、文本、调用交错 | 2 | C2 A1 O1 G1 G2 | 一条消息「思考、文本、思考、调用、调用」；Anthropic、OpenAI 两处思考各在原位，Gemini 单个签名在首个调用 |
| T1-20 | 空结果与超大结果 | 2 | C1 C2 A1 A2 O2 G3 | 空结果的三种表示都算对；6 万字符结果不截断；并行配对不因空或大而错 |

## 反例（证明检查器能抓到）

`check.py negatives` 对每份期望出站请求按下表逐个破坏，破坏后必须检出对应编号；每种反例至少在整个样例集里应用一次，否则判失败，说明样例覆盖不够。

| 厂商 | 反例 | 应检出 |
| --- | --- | --- |
| Anthropic | 签名改一个字符；两个思考块签名互换；thinking 文本被改；思考块被丢；`redacted_thinking` 被丢；思考块挪到同消息末尾 | A1 |
| Anthropic | 缺一个 `tool_result`；`tool_result` 指向不存在的 id | C1 |
| Anthropic | 两个结果的 id 互换；两个并行调用换序；工具参数被改 | C2 |
| Anthropic | 文本排在 `tool_result` 之前；并行结果拆成两条 user 消息 | A2 |
| Anthropic | 别家历史接入后仍用 `type=enabled` | A3 |
| OpenAI | reasoning 项被丢；挪到 function_call 之后；`encrypted_content` 或 id 被改 | O1 |
| OpenAI | 缺一个输出；输出的 `call_id` 不存在 | C1 |
| OpenAI | 两个输出的 `call_id` 互换；两个并行调用换序 | C2 |
| OpenAI | 调用与输出之间插了消息；输出排在调用之前 | O2 |
| OpenAI | `store: true`；带 `previous_response_id`；`arguments` 是对象 | O3 |
| Gemini | 当前轮首个 functionCall 的签名被丢 | G2 |
| Gemini | 真实签名挪到或复制到第二个并行调用；签名改一个字符；带签名的 part 与相邻 part 并成一个对象 | G1 |
| Gemini | 并行调用拆成 FC1,FR1,FC2,FR2 交错；`functionResponse` 的 id 互换 | C2 |
| Gemini | `functionResponse` 顺序与调用不同；缺一个 `functionResponse`；`response` 不是对象 | G3 |
| 三家 | 别家的不透明值混进请求 | C5 |
| 三家 | 图片 base64 被改一个字符；图片被丢 | C4 |
| 三家 | 用户文本被改 | C2 |
| 三家 | 推理强度没按目标透传 | C6 |
| 三家 | 后一步请求的历史前缀被改（标注 `prefix-reuse` 的步骤） | C3 |

## 文件

| 文件 | 作用 |
| --- | --- |
| `cases/T1-*.json` | 样例：脚本生成，勿手改；改 `build.py` 后重新生成并提交 |
| `build.py` | 样例脚本与参考序列化器。**参考序列化器只用来产出期望出站请求，不是推荐实现，也不是裁判** |
| `check.py` | 检查器：归一化、不变量、自检、反例、`verify`；合成素材生成器 `synth_png`、`synth_text` |

## 要 Codex 在第 6 步确认的

1. 中立格式 v0 是否沿用或替换（本 README「样例格式 v0」）；样例里的轮换历史、目标配置、`call_id` 约定要不要改成你们的结构。
2. 跨厂商时是**完全丢弃**别家的思考，还是把可读的摘要作为普通文本带过去。本集按 #126 分诊取前者，且别家 reasoning 项的可见摘要也丢掉。
3. 跨厂商时调用 id 是否重映射（样例里的 id 带厂商前缀，实现可以改，只要配对不变）。
4. 工具结果里的图片：OpenAI、Gemini 的官方载体未读到，需要实测后补断言。
5. 流式：本集不覆盖，建议实现选型时再补一组「分片拼装」样例（Anthropic `signature_delta`、Gemini 空文本 part 里的签名、OpenAI reasoning 项）。
6. 同厂商换型号（Anthropic 官方有读取矩阵）与 Gemini Interactions API 没覆盖。
