# NextEDA 验收测试用例（用例 1–7）

本目录定义 NextEDA 的 7 个真实硬件验收与回归测试用例，以及多模型工具调用回归样例（T1）。对应 [AGENTS.md](../AGENTS.md)「硬性要求」：至少 5 个可运行用例，并留存每家模型同版本、同样例的可复现运行记录。

## 总览

| 目录 | 用例 | 覆盖重点 | 当前状态 |
| --- | --- | --- | --- |
| [01-mcu-sht40-board](01-mcu-sht40-board/README.md) | 用例 1：MCU 温湿度小板 | 正常全流程（需求追问 → 选型 → 原理图 → PCB → 生产文件）；v2 垂直切片 1 首选板 | 离线部分可运行（`node testcases/run.mjs 1 --offline`）：追溯、页码、手册页内数值（要本地手册 PDF）、真机画出的原理图的审图；另存了一份双层板的真实导出，对账和 USB 检查还有没过的项 |
| [02-buck-12v-5v-2a](02-buck-12v-5v-2a/README.md) | 用例 2：12V 转 5V/2A 降压模块 | 电源设计与 `ngspice` 仿真验证 | 离线部分可运行（`node testcases/run.mjs 2 --offline`）：4 角点 `ngspice` 仿真、小电容故障与缺模型/加密模型变体；原厂模型、落图与实板未验证 |
| [03-ldo-thermal-hazard](03-ldo-thermal-hazard/README.md) | 用例 3：需求有隐患（LDO 过热） | 异常风险识别与停下交还用户做取舍 | 离线部分可运行（`node testcases/run.mjs 3 --offline`）；真实模型部分已接好，尚未用真实模型实测 |
| [04-hardware-bringup-loop](04-hardware-bringup-loop/README.md) | 用例 4：实板闭环（用例 1 打样） | 制造文件独立对账、上电清单、自检固件与实测回填 | 离线部分可运行（清单与模拟读数比对，#378）；实板部分未做 |
| [05-fault-injection-audit](05-fault-injection-audit/README.md) | 用例 5：注入错误（复核能力对比） | 5 类注入错误独立拦截对比 | 离线部分可运行（`node testcases/run.mjs 5 --offline`）：5 类错误都有规则拦下，各类的限制见用例的 README |
| [06-esp32s3-usb-4layer](06-esp32s3-usb-4layer/README.md) | 用例 6：四层板受控阻抗 | 4 层叠层、阻抗、回流检查与埋错变体 | 离线部分可运行（`node testcases/run.mjs 06 --offline`）：叠层锁定、2D FVM 求解与阻抗表、好板零误报、4 类埋错（`SI-001`–`SI-004`）；`SI-005` 实板 TDR 未验证 |
| [07-usb2-hs-6layer](07-usb2-hs-6layer/README.md) | 用例 7：六层高速板 | 6 层 USB 2.0 高速差分、回流与厂方改线宽回读复核（含过孔按时间等长待第 4 步） | 离线部分可运行（`node testcases/run.mjs 07 --offline`）：6 层叠层锁定（`JLC06161H-3313`）、L1 微带与 L3 带状线 2D FVM 求解与阻抗表、6 层好板零误报、L5 参考面分割 / 缺缝合地孔 / 阻抗超差与厂方改线宽回读复核；按时间等长、实板 TDR 与 480 Mbps 实板枚举标 `unverified` |

## 怎么跑（给没看过这个仓库的人）

需要：Node 24 或更新、Rust 工具链（构建宿主）、仓库根目录。

```bash
cargo build --locked -p nexteda-host -p nexteda-wasm -p nexteda-run  # 一次就行：运行器通过真实的宿主（MCP）调用插件
node testcases/run.mjs all --offline          # 跑全部离线部分；也可只跑一个：node testcases/run.mjs 3 --offline
```

终端会打印每个用例的「结果 / 检查项 / 预期 / 实测」对照表，最后一行汇总**通过、失败、未验证**三个数，并把完整记录写到 `testcases/.out/result.json`（作品版本、提交号、命令、平台、每项结果、用到的插件版本与哈希）。每项的证据文件在 `testcases/.out/<用例>/`。

- 有任何一项 `fail`，退出码为 1；`unverified`（缺手册文件、缺 API key、缺工具等）**不算通过**，会单独列出原因，加 `--strict` 时也让退出码为 1。
- 不加 `--offline` 时，用例的 `live` 部分（需要真实模型）也会运行；没有对应的 API key 就报「未运行：缺哪个环境变量」，同样不算通过。
- 宿主没构建会直接报错并告诉你构建命令，不会悄悄跳过。本机只有 Node 24 时，运行器会设 `NEXTEDA_ALLOW_NODE_NETWORK=1`（Node 25 以前拦不住网络），并在 `result.json` 的 `warnings` 里写明。
- 其他选项：`--out <目录>` 改输出位置，`--jobs <n>` 并行度（默认 4）。

### 手册 PDF（用例 1、3 的页内数值核对）

手册有版权，不进仓库。把 PDF 放进一个目录并按下表命名，设 `NEXTEDA_DATASHEET_DIR=<目录>`（或逐个设下表的变量指向文件），再构建抽取插件：

| 文件名 | 单独指定的变量 | 来源 | SHA-256 |
| --- | --- | --- | --- |
| `ams1117.pdf` | `NEXTEDA_DATASHEET_AMS1117` | <http://www.advanced-monolithic.com/pdf/ds1117.pdf> | `189a2651878a87d590b768eaa9b44217a3fdf460352ce6ecaff127221282a3f0` |
| `sht4x.pdf` | `NEXTEDA_DATASHEET_SHT4X` | <https://cdn-learn.adafruit.com/assets/assets/000/099/223/original/Sensirion_Humidity_Sensors_SHT4x_Datasheet.pdf> | `a727a4868bc9366717c59ed42f81778122ba838e7f76984cb9e1f9ac2a742561` |
| `esp32c3_cn.pdf` | `NEXTEDA_DATASHEET_ESP32C3` | <https://documentation.espressif.com/esp32-c3-wroom-02_datasheet_cn.pdf> | `fee0ba1d38689fa94d3278dc60d353b22b82bf54c0bdcddc655a2b028f188017` |
| `tpd4e05u06.pdf` | `NEXTEDA_DATASHEET_TPD4E05U06` | <https://www.ti.com/lit/ds/symlink/tpd4e05u06.pdf> | `798ab5d3cf58d18abb1de446de304b402e794f10dbdba0d04bc40ea256002df8` |

```bash
cargo build --locked -p nexteda-host -p nexteda-wasm
NEXTEDA_DATASHEET_DIR=<目录> node testcases/run.mjs all --offline
```

判据：表格里的数值由 `datasheet-extract` 两个解析器一致才算通过（数值对但两路没能互证记「未验证」，数值不对或抽不到记「失败」）；不在表格里的参数（如 AMS1117 第 2 页无框线的极限参数与热阻）只能核对正文里有没有那一句，单列在 `*-text` 检查项里，只是单路文字层。没给 PDF 时这些项是「未验证」，不算通过；给的文件 SHA-256 不对记「失败」。厂商网页上的文件可能换版，SHA-256 对不上就是换过了。

### 多厂商运行记录（#258）

同一作品版本、同一组用例，每家模型各跑一次 `live` 部分，各留一份记录，再放在一起对照。先做 DeepSeek 与通义千问（用户 2026-12-22：「模型先接deepseek和qwen」）。

| `--vendor` | 密钥环境变量 | 端点 |
| --- | --- | --- |
| `deepseek` | `DEEPSEEK_API_KEY` | `https://api.deepseek.com` |
| `qwen` | `DASHSCOPE_API_KEY` | 阿里云百炼北京地域（密钥分地域） |
| `anthropic` / `openai` / `gemini` | `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` / `GEMINI_API_KEY` | 各家官方 |

变量名、线路协议和端点直接读运行时的内置预设（`packages/agent-runtime/src/models/registry.ts`），没有另抄一份。密钥只从环境变量读，不打印、不写进任何文件。

拿到两家密钥后：设好两个环境变量，构建一次，然后跑这一条命令（`;` 在 bash 和 PowerShell 里都能用；工作区要干净）：

```bash
pnpm install --frozen-lockfile && pnpm -C packages/agent-runtime build && cargo build --locked -p nexteda-host   # 一次就行（PowerShell 5.1 里把 && 换成分号）
node testcases/run.mjs all --vendor deepseek --model deepseek-flash --record testcases/records/run1; node testcases/run.mjs all --vendor qwen --model qwen4-max --record testcases/records/run1; node testcases/compare.mjs testcases/records/run1
```

`deepseek-flash`、`qwen4-max` 是桌面端给两家的默认模型名。缺哪家的密钥，那家的 `live` 项报「未运行：缺环境变量 …」，不发请求；另一家照常跑。密钥被拒、余额或额度不足、限流、服务端错误、网络不通，也记为「未验证」并写明原因（错误文字里的密钥会抹掉），不算通过也不算用例失败。

**一次完整运行的用量（全部是估算，没有任何真实记录）**：用例 1、3、5 有 `live` 部分。用例 1 还要锁定的手册 PDF（上一节的 `NEXTEDA_DATASHEET_DIR`），缺了记「未运行」。

| 用例 | 轮数上限 / token 上限 | 假传输实量：请求数、累计输入 | 每家估算：请求数 / 输入 / 输出 token |
| --- | --- | --- | --- |
| 1 | 30 / 60 万 | 5 次、约 2.3 万（加读技能文件前实量） | 10–30 / 5 万–60 万 / 0.5 万–1.5 万 |
| 3 | 12 / 无 | 2 次、约 0.7 万 | 2–12 / 0.7 万–7 万 / 0.1 万–1 万 |
| 5 | 16 / 25 万 | 3 次、约 2.0 万 | 3–16 / 2 万–25 万 / 0.3 万–0.8 万 |
| 合计 | | | 每家 15–58 次请求，输入约 8 万–92 万，输出约 1 万–3 万 |

输入按 DeepSeek 官方[换算比例](https://api-docs.deepseek.com/quick_start/token_usage)从请求字符数折算；上限那一端取用例的硬上限（发请求前检查累计量，最后一次可能超出一点；单次回复最多 8192 token）。技能包目录（约 1760 字符，折合约 600 token）每次请求都带，假传输一栏已按请求次数加上这部分。假传输只走最短路径，真实模型多读几页手册就会明显增多。

**技能包**（#254，2026-12-23）：`live` 部分的主程和桌面端一样，用 `buildPackCatalog` 把宿主校验过的技能包整理成目录放进系统提示，主程按目录用 `pack_read` 读正文。每个用例的会话证据（如 `05-fault-injection-audit/live-transcript.json`）里有 `packCatalog`（这次给主程的目录原文）和 `packsRead`（主程读了哪些包文件、读成功没有，按调用顺序），对照时能看出技能包用上了没有。测试：`lib/live.test.mjs`（目录进了每一个请求的系统提示、读成功和读不到的文件各记一条）。

每份记录（`<厂商>--<模型>.json`）是完整的 `result.json` 加一段 `run`：请求的模型与运行时报告的模型、用量（输入、输出、缓存、推理 token）、费用、`keyEnv`（只写变量名）、`modelRun`。`compare.mjs` 要求所有记录是同一版本、同一提交、干净工作区（`testcases/records/` 下的记录不算改动）、同一组 `live` 检查项，否则退出码 1；只把 `modelRun: true`、`live` 项全部通过且没有失败项的厂商算作实测通过。

`--fake-transport` 用脚本化的假模型把整条链（运行时 → 宿主 → 判定 → 记录）跑一遍，**记录里 `modelRun` 为 `false`，文件名带 `--scripted`，对照表里标「脚本化」，不算任何厂商的实测**。没有密钥的记录文件名带 `--not-run`。**两家真实服务端未验证。**

### 三组对照（#356）

同一个模型、同一句需求、同样的上限，只换模型手里有什么：A 组只有工程目录里的本地命令（不接宿主和插件），B 组另给技能包（目录进系统提示，文件拷进工程 `references/skills/`，只作为文字），C 组是完整 NextEDA。方案和取舍见 [模型对照实验](../docs/模型对照实验.md)。

```bash
# 用假模型走通三组，不花钱，CI 的单测里也跑
node testcases/arms.mjs --arms A,B,C --cases 1,3,5 --runs 3 --vendor qwen --model qwen4-max --fake-transport --record testcases/records/arms/<日期>
# 真实模型：单价按厂商官网当天的写
node testcases/arms.mjs --arms A,B,C --cases 1,3,5 --runs 3 --vendor qwen --model qwen4-max --price-in <美元/百万 token> --price-out <美元/百万 token> --record testcases/records/arms/<日期>
# 重新汇总一个目录
node testcases/arms.mjs --summarize testcases/records/arms/<日期>
```

- 判分标准、上限和「什么算有差别」写在 [`arms/criteria.json`](arms/criteria.json)，提示词、判分代码、标准答案所在的文件按哈希钉在里面；这些文件改了，运行直接拒绝，要先在单独的提交里重新写定。每条记录带判分标准的哈希、提交号、组别、上限。
- 每次运行写一条记录和一份原始会话（`*.transcript.json`），没运行（缺密钥、缺手册）、超上限中断的也写，标明状态。
- 汇总逐次列出每项检查，再按写定的规则比较每两组：一组每次都过、另一组最多过 1 次才算有差别，差 1 次以内写「样本太少，不能下结论」。不同判分标准、模型、传输方式或提交的记录拒绝合在一起汇总。
- 真实运行要求工作区干净。用例 1 缺锁定的手册 PDF 时三组都记为未运行。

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
- **多模型可复现运行记录**：每个可执行用例均须在同一版本下至少用两家模型（先做 DeepSeek 与通义千问，Claude、OpenAI、Gemini 等有密钥再加）各运行一次，记录模型名与版本号、测试样例版本、预期结果、实测输出与完整运行命令。
