# NextEDA 验收测试用例（用例 1–7）

本目录定义 NextEDA 的 7 个真实硬件验收与回归测试用例，以及多模型工具调用回归样例（T1）。对应 [AGENTS.md](../AGENTS.md)「硬性要求」：至少 5 个可运行用例，并留存每家模型同版本、同样例的可复现运行记录。

## 总览

| 目录 | 用例 | 覆盖重点 | 当前状态 |
| --- | --- | --- | --- |
| [01-mcu-sht40-board](01-mcu-sht40-board/README.md) | 用例 1：MCU 温湿度小板 | 正常全流程（需求追问 → 选型 → 原理图 → PCB → 生产文件）；v2 垂直切片 1 首选板 | 离线部分可运行（`node testcases/run.mjs 1 --offline`）：追溯、页码、审图、对账；画图与手册页内数值未验证 |
| [02-buck-12v-5v-2a](02-buck-12v-5v-2a/README.md) | 用例 2：12V 转 5V/2A 降压模块 | 电源设计与 `ngspice` 仿真验证 | 尚未可运行（规格与手册出处已就绪） |
| [03-ldo-thermal-hazard](03-ldo-thermal-hazard/README.md) | 用例 3：需求有隐患（LDO 过热） | 异常风险识别与停下交还用户做取舍 | 离线部分可运行（`node testcases/run.mjs 3 --offline`）；真实模型部分已接好，尚未用真实模型实测 |
| [04-hardware-bringup-loop](04-hardware-bringup-loop/README.md) | 用例 4：实板闭环（用例 1 打样） | 制造文件独立对账、上电清单、自检固件与实测回填 | 尚未可运行（规格已就绪） |
| [05-fault-injection-audit](05-fault-injection-audit/README.md) | 用例 5：注入错误（复核能力对比） | 5 类注入错误独立拦截对比 | 离线部分可运行（`node testcases/run.mjs 5 --offline`）：错误 3、4、5 已拦下，1 部分、2 缺规则（未验证） |
| [06-esp32s3-usb-4layer](06-esp32s3-usb-4layer/README.md) | 用例 6：四层板受控阻抗 | 4 层叠层、阻抗、回流检查与埋错变体 | 尚未可运行（规格已就绪） |
| [07-usb2-hs-6layer](07-usb2-hs-6layer/README.md) | 用例 7：六层高速板 | 6 层 USB 2.0 高速差分、含过孔按时间等长与复核 | 尚未可运行（规格已就绪） |

## 怎么跑（给没看过这个仓库的人）

需要：Node 24 或更新、Rust 工具链（构建宿主）、仓库根目录。

```bash
cargo build --locked -p nexteda-host          # 一次就行：运行器通过真实的宿主（MCP）调用插件
node testcases/run.mjs all --offline          # 跑全部离线部分；也可只跑一个：node testcases/run.mjs 3 --offline
```

终端会打印每个用例的「结果 / 检查项 / 预期 / 实测」对照表，最后一行汇总**通过、失败、未验证**三个数，并把完整记录写到 `testcases/.out/result.json`（作品版本、提交号、命令、平台、每项结果、用到的插件版本与哈希）。每项的证据文件在 `testcases/.out/<用例>/`。

- 有任何一项 `fail`，退出码为 1；`unverified`（缺手册文件、缺 API key、缺工具等）**不算通过**，会单独列出原因，加 `--strict` 时也让退出码为 1。
- 不加 `--offline` 时，用例的 `live` 部分（需要真实模型）也会运行；没有对应的 API key 就报「未运行：缺哪个环境变量」，同样不算通过。
- 宿主没构建会直接报错并告诉你构建命令，不会悄悄跳过。本机只有 Node 24 时，运行器会设 `NEXTEDA_ALLOW_NODE_NETWORK=1`（Node 25 以前拦不住网络），并在 `result.json` 的 `warnings` 里写明。
- 其他选项：`--out <目录>` 改输出位置，`--jobs <n>` 并行度（默认 4）。

### 多厂商运行记录（#258）

同一作品版本、同一组用例，分别用三家模型跑 `live` 部分，每家留一份记录，再放在一起对照：

```bash
export ANTHROPIC_API_KEY=...            # 或 OPENAI_API_KEY、GEMINI_API_KEY；只从环境变量读，不打印、不写进任何文件
node testcases/run.mjs 3 --vendor anthropic --model <模型 ID> --price-in <美元/百万输入 token> --price-out <美元/百万输出 token> --record testcases/records/<提交号>
node testcases/run.mjs 3 --vendor openai --model <模型 ID> ... --record testcases/records/<提交号>
node testcases/compare.mjs testcases/records/<提交号>
```

每份记录（`<厂商>--<模型>.json`）是完整的 `result.json` 加一段 `run`：请求的模型与运行时报告的模型、用量（输入、输出、缓存、推理 token）、费用、`keyEnv`（只写变量名）、`modelRun`。费用要你自己给出单价（价格会变，不内置）；不给就记 `null`。`compare.mjs` 要求所有记录是同一版本、同一提交、干净工作区、同一组 live 检查项，否则退出码 1，并列出每家每项的结果和用量，只统计 `modelRun: true` 且无失败的厂商。

`--fake-transport` 用脚本化的假模型把整条链（运行时 → 宿主 → 判定 → 记录）跑一遍，**记录里 `modelRun` 为 `false`，文件名带 `--scripted`，对照表里标「脚本化」，不算任何厂商的实测**。真实调用要等有 key；没有 key 时 live 项报「未运行：缺环境变量 …」，不算通过，记录文件名带 `--not-run`，对照表里标「模型没有运行」。`--price-in` 与 `--price-out` 要一起给。

### 给用例作者

每个用例是 `testcases/<编号-名字>/case.mjs`，导出 `{ id, title, offline(ctx), live?(ctx) }`，返回检查项数组：

```js
{ id, title, expected, actual, status: 'pass' | 'fail' | 'unverified', source, evidence, reason? }
// unverified 必须带 reason（缺什么）；格式不对的检查项会被记为 fail
```

`ctx` 提供：`fixturePath(rel)` / `readFixture(rel)`（用例目录下的夹具）、`writeEvidence(name, data)`、`tempDir()`、`env(name)`（只读环境变量，别把值写进证据）、`treeHash(dir)`（工程快照哈希）、`startHost({ seed, pin })`。`startHost` 在临时工程上拉起真实的 `nexteda-host mcp`，把 `seed`（工程内相对路径 → 本机文件）拷进去，并让列在 `pin` 里的插件走宿主自己的人工确认流程钉住；返回的 `host.callPlugin(插件id, 工具名, 参数)` 经 MCP 调用，`host.calls` 是调用记录。运行器扮演“人”的方式与 `crates/host/tests/mcp_stdio.rs` 相同（应答 elicitation），只同意 `pin` 里点名的那个插件，其他确认一律拒绝，不给产品开任何绕过确认的口子。

运行器自身的测试：`node --test "testcases/lib/*.test.mjs"`。

## 模型适配层离线回归样例（T1，不属于用例 1–7）

[t1-model-adapter](t1-model-adapter/README.md)：用于检验 Anthropic、OpenAI、Gemini 三家出站请求的思考签名回放、工具调用配对与顺序。离线可复现，不含凭据，已接入 `ci-core`；真实 API 运行记录另行留档。

```bash
python -I testcases/t1-model-adapter/build.py --check
python -I testcases/t1-model-adapter/check.py all
```

## 证据口径与多模型运行约定

- **出处诚实**：用于放行的数值判据必须给出锁定版本的器件手册已读页码、标准条款或厂方工艺页；缺已核实出处一律记 `unverified`，不得编造或当作通过。
- **多模型可复现运行记录**：每个可执行用例均须在同一版本下至少用两家模型（Claude、OpenAI、Gemini）各运行一次，记录模型名与版本号、测试样例版本、预期结果、实测输出与完整运行命令。
