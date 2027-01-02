# 嘉立创 CLI 适配器

`plugins/eda-jlceda` 的调研、实测和实现记录，2026-12-15 以后的。有哪些工具看 [`tool-surface/eda-jlceda.json`](../tool-surface/eda-jlceda.json)，怎么验看 [VERIFICATION](VERIFICATION.md)，坑看 [PITFALLS/eda](PITFALLS/eda.md)。

v0 时期（`4.1.123`，包名 `nexteda-eda`）的调研和实测原始记录不在这里，在 [archive/v0-legacy 的同名文件](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md)。那里的命令在 main 上跑不了。

## 现在怎么工作（2026-12-30 起，#579）

插件编成 WebAssembly，和谁的插件都一样：看不到用户的文件，起不了程序，联不了网。原来是宿主旁边的一个本机程序，自己找、自己起嘉立创，直接改工作副本，改坏了自己往回放；别人的插件都做不到。

- **改的是一份副本的副本。** 每次调用宿主把工作副本抄一份给插件（[插件规范](插件规范.md)）。插件改完、关掉工程重开、回读和要求的一样，才告诉宿主「这个文件夹改了」，宿主这时才放进工作副本。出了任何错，工作副本一个字节都不动，所以没有「结果不明」，也没有撤回的代码：改了参数直接再来。
- **嘉立创由宿主起。** 清单里写着 `lceda-pro`（或 `easyeda-pro`），宿主按对所有插件一样的规则找（[用户插件](用户插件.md) 第十四节），找不到就请用户指一次位置。插件只拿到输出和退出码。嘉立创第一次用会拉起一个常驻的后台服务，清单写了 `leavesRunning`，调用结束不动它。
- **编辑器会话**：一次调用里读的几步共用一个无头会话；改图、改后回读各开各的；调用结束全部关掉。开着的会话记在插件自己的数据文件夹里，插件中途被停掉，下一次调用先关掉遗留的。记录不是自己这个进程的，过 15 分钟才动，免得关掉正在用的；编辑器说已经不是我们开的，不动。
- **新版客户端**：4.1.123 是核对过的一版。4.1.148 变了 6 个声明，逐个看过，不影响我们的用法（见「4.1.148 改了什么」），记在 `api.json` 的 `later` 里，新旧两种声明都认，别的变化照样停用。4.x 的新版第一次用时逐个比对用到的接口（118 次查询，一次问 8 个），结果存在数据文件夹里，同一版只比一次，插件更新带来新的核对清单（`api.json` 变了）才再比；没比完的下次接着比，不算「接口变了」。变了的只停用用到它的工具，每个打开工程的工具都用到的变了才整个拒绝。大版本变了直接拒绝，等人重新核对。
- **`jlceda_self_test`**：客户端升级后试一遍哪些还能用。给了工作副本就连读板、DRC、导出、改图回读一起试，试的改动不留下。新版第一次只比接口，那已经占掉一次调用能起的 200 次程序里的 119 次，其余的再调一次才试。
- **代码**：`process.rs` 起命令行、认版本；`session.rs` 会话和送脚本；`project.rs` 工程和文件清单；`drift.rs`、`capability.rs` 接口比对；`tools.rs` 工具。

真机：2027-01-01 在 Windows、`4.1.148.7025a4ca`、半离线、窗口开着时整套跑过，11 项全过。平时的测试和 CI 用假的命令行（`tests/common/mock_lceda.rs`），查不出真编辑器的变化，所以换了客户端版本就再跑一遍 `node scripts/live-jlceda.mjs`，见 [VERIFICATION](VERIFICATION.md)。多页工程只画一页、macOS 和 Linux 上的真机没跑过。

下面是按时间记的调研和实测，里面的 `live_mcp_*`、`outputDir`、`unknown_outcome` 是当时的名字。讲旧程序怎么起、怎么共用会话、怎么撤回的几节已删，要看翻这份文件在 2026-12-30 之前的历史。

### 4.1.148 改了什么（2027-01-01，`4.1.148.7025a4ca`，半离线）

用到的接口一个没删，6 个声明变了：

| 接口 | 变化 | 我们怎么用 |
| --- | --- | --- |
| `PCB_Document.importChanges` | 去掉第二个参数 `force`，说明改成「跳过导入确认，自动全量导入」 | 仍传 `true`：旧版要它，新版不看 |
| `PCB_PrimitiveLine.create`、`getAll`，`PCB_PrimitiveArc.getAll` | 层的类型从 `TPCB_LayersOfLine` 换成 `TPCB_LayersOfCopper` | `create` 只在铜层布线，`getAll` 不传层 |
| `PCB_PrimitivePolyline.create`、`getAll` | 层的类型换成 `TPCB_LayersOfPolyline`，仍含第 11 层板框 | `create` 只画板框，`getAll` 不传层 |

- 这 6 个新声明记在 `templates/v1/api.json` 的 `later` 里：和 4.1.123 的一样，或者和这里记的一样，都算核对过；再变成别的样子照样停用。以后核对新版，往 `later` 里加一项，不动原来的。
- 声明没变、真机上才跑出来的有四处：刚开的会话还不知道谁登录了，工程编号跟着文件夹走，没有外框的符号不给引脚几何，器件之间太近也报违规。见 [踩坑](PITFALLS/eda.md)。
- `SYS_Environment.getUserInfo` 是这次新用到的，声明取自 4.1.148；4.1.123 的方法清单里有它，但声明没核对过（本机没有那一版了）。

## 证据的对象指纹（#357 第 3 步，2026-12-23；已撤，#588）

工具 `jlceda_object_fingerprints` 只给宿主用，在板子的副本上给器件、网络、过孔、铺铜算指纹。2026-12-30 连同代码一起删了，原因和替代办法见 [证据体系重构](证据体系架构重构.md#重新导出没变下游结论就还有效)。

## v2 Layer 2 标准 MCP 封装、宿主工作副本接入与视觉 Diff（#228，2026-12-14）

### 调研与实测依据

对应 [NextEDA v2 架构设计](架构设计.md)（L4）、[插件规范](插件规范.md)（第四节；v2 演进为 `pack` + `process` 两层活跃插件，`wasm` 保留为契约槽位）与 #228 决策 D1、D2、D5：

1. **只走官方 CLI 单一入口（已本机实测 `4.1.123.e61f456f`）**：实测将 `.eprj3` 移出 `D:\LCEDA\projects` 到任意 `<project>/hardware/<board>/` 仍可经 `lceda-pro open --path`、`invoke` 写入并 `save()` 落盘（`p1.esch2` `304 B → 595 B`，原根目录零残留）；`lceda-pro --mcp stdio` 缺少隔离副本/球权/回读保护，故绝不手写 `.eprj3` 源文件、绝不裸接官方 `--mcp`。（更正，2026-12-16，`4.1.128.eafc08c8`：原文「在 Windows 管道返回空」不对。它的 stdout 第一行是一个空行 `\r\n`，跳过后正常应答，见 [#232 调研](#232-解除-m0-限制与按能力域抗改版2026-12-16)。）
2. **常驻标准 MCP 进程通信开销实测**：采用官方 Rust SDK [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk) `3.13.0`（Apache-2.0，与 `crates/host` 共用工作区依赖），本机复测 debug 二进制经 Node.js stdio 客户端 5 轮×100 次 `jlceda_diff_snapshots` 往返中位数 **`0.285 ms`**（暖态 Rust 原生对照约 `0.092 ms`），可独立隔离外部软件而几乎无 IPC 负担。
3. **官方渲染导出 API 实测查询（`lceda-pro doc api`，2026-12-14，`4.1.123.e61f456f`）**：以下 3 个接口在官方帮助中均标注 `visibility: "beta"`，现已一并纳入 `templates/v1/api.json` 静态签名基线（共 **41** 个已审查方法签名，已于 2026-12-14 通过本机只读 `current_api_matches_the_reviewed_surface` 全量复核，耗时 73.35 s 零漂移）：
   - `eda.sch_ManufactureData.getSvgFile(fileName?)`（自 EDA `v4.1.23`，beta）：导出原理图 SVG（多图页返回 `.zip`）；
   - `eda.sch_ManufactureData.getPngFile(fileName?, { width, height })`（自 EDA `v4.1.23`，beta）：导出最高 4096 px 原理图 PNG（官方备注警示与 `getSvgFile` 多页同名 `schematic.zip`，需分别命名为 `schematic-svg` / `schematic-png` 并按 ZIP 魔数 `PK\x03\x04` 与压缩包成员校验保留真实扩展名防覆盖）；
   - `eda.pcb_ManufactureData.getPdfFile(fileName?, ...)`（自 EDA `v4.1.68`，beta）：导出 PCB PDF（亦可能返回 `.zip`）。
4. **SDK 去耦合**：将 EDA 领域类型（`PartIdentity`、`SupplierRef`、`AdapterOperation`、`AdapterFailure`、`AdapterError`）迁回 `plugins/eda-jlceda/src/types.rs`，保持 `crates/plugin-sdk` 仅承接通用插件清单、权限、签名与六级证据契约。

### 审查实测（PR #231，2026-12-15，本机已自动升级到 `4.1.128.eafc08c8`）

- **新版兼容放行（真机）**：`jlceda_probe` 返回 `compatible_with_warning`：41 项已审签名零变化，新增 7 项（`SCH_SourcePrimitiveComponent.addCbbCircuitFromFile` 等），19 个顶层类型不再列出（全为 `IPCB_3DPreview*` 等未使用类型）。新版首次连接要跑完整静态比对，实测 **64.8 s**；同一 MCP 服务进程内第二次只需 **3.3 s**（复用比对结果，按 CLI 路径与 `--help` 首行作键）。常见 MCP 客户端默认 60 s 请求超时，首个调用仍可能超时，见 PR #231 审查评论。
- **宿主式工作副本全流程（真机）**：`live_mcp_runs_every_tool_on_a_host_style_workcopy` 把临时工程复制到 `%TEMP%\…\.nexteda\workcopy\run-1\hardware\<name>\`（不在编辑器项目根下），经 `nexteda-eda-jlceda mcp` 子进程依次跑 probe、read、check、render、apply（两只 C25804 电阻 + `M0_LINK` 网络，带改前/改后渲染）、再读、diff、export：语义 Diff 为 `partsAdded`/`placementsAdded` = `R1,R2`、原理图与 PCB 网络各新增 `M0_LINK`，与再读后 `jlceda_diff_snapshots` 结果一致；改后原理图 PNG 2048×701、SVG 6.7 KB、PCB PDF 266 KB；空板 PNG 只有 20×20（`getPngFile` 按内容裁切）；制造导出 4 份文件且网表含 `R1.2 R2.1`；源工程逐字节未变。全程 507 s（含 fixture 的两次完整 API 比对）。
- **渲染输出**：任一产物校验失败，整个文件夹丢弃；PCB PDF 失败时返回编辑器给出的原因 `pcbPdfError`，不再吞掉。

## #232 解除 M0 限制与按能力域抗改版（2026-12-16）

用户 2026-12-16 原话：「提吧，我们这边也做好」「然后我们这边要全力推进开发了」。本机嘉立创已自动升级到 `4.1.128.eafc08c8`（半离线），下文以本机实测为准；issue 里 `4.1.123` 的数字只作参照。

### 调研：issue 说法逐条核对

| issue 说法 | 本机核对（Windows，`4.1.128.eafc08c8`） | 处理 |
| --- | --- | --- |
| `--mcp stdio` 首行多吐一个空行，跳过后可正常通信 | 属实。stdout 第一行是 `\r\n`；`initialize` 返回 `serverInfo {name:"JLCEDA Pro", version:"4.1.128.eafc08c8"}`；工具 3 个：`lceda-pro.help`、`lceda-pro.discover`、`lceda-pro.call`。本文 #228 一节「在 Windows 管道返回空」的旧结论已更正。 | 更正文档 |
| 单进程 `--mcp stdio` 做静态 `doc api` 探测，比逐次起 CLI 快 6.5–10.3× | 同一份 66 次查询（目录 1 + 类 24 + 方法签名 41，即 `api.json` 的全部基线）：逐次 CLI 65.17 s，单进程 MCP 11.84 s（含初始化 0.7 s），快 5.5×。MCP 回的是 `content[0].text` 里的 `{"ok","path","data"}`，不是 CLI 的 `value`；65 项 `data` 与 CLI 的 `value` 序列化后逐字相同，目录那 1 项只差某条类型注释的 2 个字符，714 个类型名完全相同。 | 采纳，PR 1 |
| 单个非核心域签名变更只降级对应工具，不全盘拒连 | 现状：`ApiDrift::is_breaking` 只要已审类里有方法不再列出（包括模板根本没调用的）、或任一签名变化，就整个拒连。 | 采纳，PR 1 |
| 主版本跃升（如 `5.x`）默认只读保护并提示用户确认 | 与 2026-12-15 的决定不一致：主版本变化直接拒绝，等人重新审基线（#244，用户原话见 #228）。 | 不采纳，维持拒绝 |
| Linux 启动 `lceda-pro` 要 `env_remove("ELECTRON_FORCE_IS_PACKAGED")` | Windows 上设 `ELECTRON_FORCE_IS_PACKAGED=true`（另试 `ELECTRON_RUN_AS_NODE=1`）跑 `--help`、`doc api` 均正常；没找到 issue 说的社区出处。 | 暂不加，等 Linux 复现或出处 |
| 引入 `mode query` 识别 `OFFLINE`/`HALF_OFFLINE`/`ONLINE`，不在 `target.js` 硬要求半离线 | 本机返回 `{"mode":"HALF_OFFLINE"}`，帮助写 offline / half_offline / online。硬要求半离线的不止 `target.js`：`process.rs::checked_endpoint` 和 `create.js` 也要求。 | PR 3 一起改 |
| `invoke --args` 受 Windows 约 32 KB 命令行上限限制 | `invoke --help` 原文写明此上限，超限在起进程时报 `ENAMETOOLONG`、没有 JSON 包络；`--args` 只能走命令行，`--code-file` 可读文件。 | PR 3：参数写进代码文件 |
| 热会话复用把 294 器件板的读取从 14.3 s 降到 1.07 s | 不符（2026-12-17 复测，官方 4 层参考板 294 器件的临时副本）：同一会话里本适配器的读模板第一次 17–19 s、之后 6–8 s（脚本本身 5.8–6.4 s），不是 1.07 s；开会话加等工程树约 12–16 s。经 MCP 的 `jlceda_read_board` 原来每次 50–52 s，见下方 PR 2 实现记录。 | PR 2 按实测做，见实现记录 |
| 选型、`SCH_Source*`、PCB 命令组等新接口的耗时与行为 | 未复测。 | PR 4 动手前逐项复测 |

### 实现记录：动作参数改走代码文件，取消 M0 批量上限（#232 PR 3b）

- **原因**：模板参数原来走 `invoke --args`，在命令行上。官方 `invoke --help` 写明 Windows 命令行约 32 KB 的上限在 CLI 启动前就生效，超限时起进程报 `ENAMETOOLONG`，没有 JSON 包络。另外 M0 的「每批 1–3 项、`--args` 最多 472 字节」只是 4.1.123 夹具的测量值，不是协议上限（见上文 #43 的说明）。垂直切片一张小板就有几十个放件和连线，要拆成十几批，每批都要重开回读一次。
- **调研（本机 4.1.128.eafc08c8，无头会话、不开工程）**：
  - `--code-file` 读文件，不受命令行长度限制。参数放在文件第一行 `const __NEXTEDA_ARGS__ = JSON.parse("<JSON 文本>");`，1 KB、40 KB、400 KB 都能原样读到。
  - 代码文件超过 1,048,576 字节时 CLI 返回 `CODE_TOO_LARGE`（`code exceeds 1048576 bytes`）。
  - 用 `JSON.parse` 解析字符串字面量，而不是直接写对象字面量：`__proto__` 键实测仍是自有属性，没有污染原型；U+2028/2029、`"`、`\`、`</script>`、中文都原样读到。
  - 不传 `--args` 时 `__CLI__.args` 是 `undefined`，模板不再读它。
- **做法**：
  - `session::code_file` 拼出完整代码文件（参数行 + 模板），超过 1 MiB 就报错，不发给 CLI。模板读 `__NEXTEDA_ARGS__`，`invoke` 不再传 `--args`。
  - 每批上限改为 100 项；编辑预算改为 30 s 加每项 2 s。
- **实测定上限**（`live_mcp_applies_a_batch_past_the_old_m0_limits`，`NEXTEDA_EDA_BATCH=3,12,24`，同一个临时工程的三份宿主式副本，每份一次 `jlceda_apply_changes`，经 MCP，不带渲染）：

| 改动项数 | 参数字节 | 整个调用耗时 |
| --- | --- | --- |
| 5 | 501 | 107.3 s |
| 23 | 2,320 | 115.9 s |
| 47 | 4,780 | 109.1 s |

  三次都是 `verified`，放件、PCB 摆放、网络数都对。整个测试用了 404.90 s；夹具工程测完已删除，`D:\LCEDA\projects` 的目录列表前后相同，`session list` 里 20 个会话都是 CLI 自己开的，没有打开的。耗时几乎不随项数变：每项明显少于 0.5 s，时间主要花在开会话、读、重开回读这些固定步骤上。所以每项预算取 2 s（约为测得上界的 4 倍），上限 100 项：编辑预算 230 s，加上周围约 110 s，仍在宿主单次调用的 10 分钟超时之内。
- **测试**：
  - 单测 `the_code_file_cap_counts_utf8_bytes_of_the_whole_file`（恰好 1 MiB 通过，多 1 字节拒绝）、`arguments_ride_in_the_code_file_as_json_text`、`a_larger_edit_gets_more_time`。
  - `invalid_and_unsupported_batches_are_rejected_before_dispatch` 改为：100 项（远超原 472 字节）一批通过；101 项和超过 1 MiB 的批在派发前返回 `Unsupported`。
  - 两个 mock CLI 遇到命令行带 `--args`、或代码文件不以参数行开头时，都返回 `INVALID_ARGS`，所以所有 mock 测试都会检查新的传参方式。
  - mock 记录编辑的 `--timeout`：一项改动是 30,000 ms（32 s 减去留给 CLI 的 2 s）。
- **没做的**：这一批还是 M0 的编辑模板：放件排成一行，连线只建两端的新命名网络。多端网络、网络标签、指定坐标留给 PR 4 的 `jlceda_apply_schematic`，它会沿用这里的传参方式。

### 编辑器会话的几个实测（2026-12-17 与 12-25，`4.1.128.eafc08c8` 半离线，294 器件的参考板）

- `open` 1.3–3.5 s；等工程树就绪 7–16 s；读模板第一次 17–19 s，之后 6–8 s。所以一次调用里读的几步共用一个会话。
- 起一次 `lceda-pro` 本身要 0.9–1.4 s。同样的查询经常驻的官方 `--mcp stdio` 只要 0.06–0.07 s；插件请宿主起的程序一问一答，用不上那条路，比对接口改成一次问 8 个。
- `open` 打开的文件夹工程和编辑器双向同步。会话开着时删掉工程目录，约 2 s 后原路径出现一个编辑器占着的 SQLite 文件，`close`、`abort` 都一样。会话开着时目录不能重命名。
- 带工程的会话从出现在列表里起就有 `path`；没有工程的（查料、停在首页）`path` 是 `null`。
- `open` 还没返回时进程就死了，会话号没拿到，记不下来，这种会话要手工 `session close`。

### 实现记录：选型搜索 `jlceda_search_parts`（#232 PR 4a）

> 2026-12-25 起查法和返回格式已换，见下面「先按编号和完整型号查料」。本节的调研仍然有效。

垂直切片 1（`testcases/01-mcu-sht40-board`）第 2 步要按立创料号选型。这个工具让 Agent 不开任何工程就能查系统器件库，拿到候选清单，再去核对手册。

- **调研（本机 4.1.128.eafc08c8，半离线，无头会话、不开工程）**：
  - 官方推荐给 CLI 自动选型的 `LIB_Device.batchSearchDevices`（beta，v4.1.103 起）在本机无论怎么传参（默认、`uid:'lcsc'`、单个词）都报 `INTERNAL_ERROR`：`unexpected batch-search response shape: "result.lists" is not an array`，不可用。
  - 改用 `LIB_Device.search`，一个词查一次。官方说明里写它是模糊搜索，可能返回社区伪编号（如 `C99xxxxxxx`）或近似型号。
  - 实测每个词 0.27–0.47 s（编辑器内计时），7 个词一次 `invoke` 约 3.7–3.9 s。每条结果自带 `supplierId`、`manufacturer`、`manufacturerId` 和 `otherProperty`（`Supplier Footprint`、`JLCPCB Part Class`、`Datasheet` 等），不用再按料号取详情。
  - 实际结果：`ESP32-C3-WROOM-02-N4` 的第二条是 `C9900000362`；`AMS1117-3.3` 的前三条里有 `C9900003397`；`10k 0402` 前三条全是不相干的器件；查 `C6186` 会带出 `C618634` 等前缀相近的料号。结果里没有库存和价格。
  - 官方说明还提到冷启动后约 2 s 内库列表仍在初始化，会抛 `DOCUMENT_NOT_READY`。本机这次没碰到，但模板照样处理。
- **做法**：
  - 新模板 `search.js`，对应新能力域 `part_search`。它只调 `LIB_Device.search`，在不带工程的无头会话里跑，不经过 `common.js`。遇到 `DOCUMENT_NOT_READY` 返回 `pending`，Rust 侧每秒重试一次，最多 10 次。
  - Rust 侧 `search.rs` 核对每个词都按顺序答了，并给每个候选标上三个字段：
    - `exactLcsc`、`exactMpn`：料号或型号与查询词相同（不分大小写）；
    - `communityNumber`：`C99` 开头、至少 9 位数字。这条规则来自官方说明加本机所见，现行立创料号最多 8 位。
  - 不替 Agent 挑选。工具描述写明：结果是模糊排序，没有库存和价格，选定前要核对手册。
  - 限额：一次最多 20 个词，每词 1–10 条（默认 5），每个词去掉首尾空白后 1–128 个字符。
  - 工具标 `readOnlyHint: true`、`openWorldHint: true`：插件自己不联网，但编辑器会去问在线器件库。
- **基线**：`templates/v1/api.json` 加了 `LIB_Device.search` 的签名（`LIB_Device` 的方法清单里本来就有 `search`）。签名取自本机 4.1.128 的 `doc api`，因为本机已经没有 4.1.123。4.1.123 走精确匹配，不做比对，那个版本上的这个签名「未验证」。插件清单 `files` 加了 `search.js`，`contentSha256` 也随之更新。
- **契约**：新增 MCP 工具会改变 `tools/list`，宿主钉住的摘要会变，挂 `contract`，由用户合并。
- **测试**：
  - 单测 `community_numbers_are_marked_and_real_ones_are_not`、`answers_must_match_the_queries_in_order`。
  - 跨进程 `parts_are_searched_without_opening_a_project`，覆盖：
    - 标记字段正确、查询词会去空白；
    - 只起一个会话，不跑工程脚本；
    - 库列表加载中时重试；
    - 答非所问（顺序换了）时报错；
    - 十种不合格参数都在开会话之前就拒绝。
  - `a_drifted_search_signature_turns_off_only_part_search`：`LIB_Device.search` 的签名变了时，只有 `part_search` 降级，工具返回 `unsupported`，也不开会话。
  - 工具列表测试核对了两个注解。
  - `single_units.cjs` 的 `search.js reads its keywords from the code file and keeps the editor order` 直接在 Node 里跑模板：参数从 `__NEXTEDA_ARGS__` 读、每词截到 `limit` 条、`DOCUMENT_NOT_READY` 返回 `pending`、不是数组就报错。mock CLI 不执行模板，这几处只有它能抓到（审查时补，见下）。
- **真机**（`live_mcp_searches_the_part_library`，不开工程）：查 `SHT40-AD1B-R2`、`C6186`、`ESP32-C3-WROOM-02-N4`、`TPD4E05U06`，每词 5 条，整个调用 28.5 s，其中约 15 s 是新版 CLI 首次连接时做的静态 API 比对。
  - `C2909890` 标为 `exactMpn`，`C6186` 标为 `exactLcsc`，`C2934560` 标为 `exactMpn`；`C9900000362` 标为 `communityNumber`。
  - `TPD4E05U06` 带出 `C125795`、`C5337182` 等 5 个封装或厂家不同的候选。
  - 跑完没有打开的会话。
- **变异对照**（每处改完重编译再跑，跑完改回）：

| 去掉的检查 | 失败的测试 |
| --- | --- |
| `exactLcsc` / `exactMpn` 标记 | `parts_are_searched_without_opening_a_project` |
| 社区伪编号标记 | `community_numbers_are_marked_and_real_ones_are_not` |
| 答案与查询词逐个对上 | `parts_are_searched_without_opening_a_project` |
| 库列表加载中重试 | 同上 |
| 查询词长度上限 | 同上 |
| 每词条数范围 | 同上 |
| `part_search` 能力门控 | `a_drifted_search_signature_turns_off_only_part_search` |
| `openWorldHint` | `jlceda_mcp_stdio_lists_tools_and_computes_semantic_diff` |
| 模板改回读 `__CLI__.args` | `search.js reads its keywords from the code file and keeps the editor order` |
| 伪编号规则去掉 `99` 开头 | `community_numbers_are_marked_and_real_ones_are_not`（审查时加了反例 `C100000000`） |

- **没做的**：
  - 不查库存、价格和换料费：`search` 的结果里没有这些。用例 1 要的「库存及换料费信息」需要另找来源，留待后续。
  - 全离线模式下 `search` 会不会报 `UNSUPPORTED` 未验证：本机是半离线，`mode query` 三态排在后面。
- **审查时改的**（2026-12-17，变基到 #288 之后的 `main`）：#281 合入后参数改走代码文件，`search.js` 原来读的 `__CLI__.args` 在真机上会是 `undefined`，改为读 `__NEXTEDA_ARGS__`；#271 合入后工具都经 `lend` 借会话，搜索也改用它（保留的会话照样交回，不被搜索关掉）。这两处改动之后没有在真机上重跑 `live_mcp_searches_the_part_library`，「真机」一条是改动之前的结果。

### 实现记录：`jlceda_check_design` 的整板级违规（#232，2026-12-22）

- **原因**：原理图和 PCB 的网表不一致时，官方 DRC 给一条 `Import Changes` / `Netlist Error`，说的是整块板：`obj1` 是空串，位置填 (0,0)。`check.js` 要求每条违规都有对象名，遇到它就让整次检查失败，报 `insufficient DRC position or identity`，其余违规和叠层也一起丢了。刚画完原理图、还没更新 PCB 的工程必然碰到；官方 4 层参考板（294 器件）也是这一条。
- **改法**：整板级违规照原样返回，`position` 改成 `null`，免得有人去 (0,0) 找问题。带对象的违规仍然必须有坐标。
- **顺带收紧**：官方类型里 `state` 还可能是 `notChecked`、`checking`、`incomplete`，`failedItems` 大于 0 表示有规则没查成。这些以前会当成正常结果返回，现在报 `incomplete DRC`。官方说明里写着这种情况会抛 `INCOMPLETE_RESULT`，真机上没有遇到过，未验证。
- **工具描述**写明：有违规不算调用失败；`checks.erc` 为空且 `checks.drc.state` 是 `passed` 才算通过；坐标单位 mil；默认 ERC 规则查不出悬空脚。描述变了，挂 `contract`。
- **真机**（4.1.128.eafc08c8，临时副本，经 MCP 子进程）：4 层参考板 50.2 s（含首次静态 API 比对）、画好用例 1 原理图的工程 30.9 s，都返回 1 条整板级违规、ERC 0 条；改之前两个都失败。
- **测试**：`single_units.cjs` 的 `check.js returns board-wide violations…`，违规样例取自真机输出。变异对照 7 处全部被抓到。

### 实现记录：导出时按整圈比较器件角度（#232）

- **问题**：板上只要有转了 270° 的器件，`jlceda_export_manufacturing` 就报 `orientation mismatch <位号>`，什么都导不出来。画布把 270° 读成 `-90`，官方坐标文件写 `270`，原来的核对直接比两个数。2026-12-22 在用例 1 的临时板上发现（`4.1.128.eafc08c8`，半离线），D1、J1、U1 三个器件都是这样。
- **做法**：`export.rs` 的 `same_angle` 判断两边相差是否为整圈，容差 0.001°。面别照旧要一致。差半圈、差 0.1° 或角度不是数，仍然拒绝。
- **测试**：单测 `a_part_angle_matches_whole_turns_apart_and_nothing_else`，13 组角度和面别。变异 7 处全部被它抓到；首轮「不折算整圈」没被抓到，补了 `-180` 对 `270` 等两组后抓到。
- **真机**：同一块板（25 个器件，3 个转 270°）改前报错，改后导出 `design.asc`、`bom.csv`、`positions.csv`、`gerber.zip`，47.2 s。另一份副本把 D2 换到底面并转 30°、C7 换到底面并转 270°，也导出成功（35.1 s），坐标文件里两个器件的角度和面别与画布一致。
- 官方 4 层参考板 `rev3-4layer` 当时仍导不出：`U6` 只在 PCB 上，原理图里没有。后来查明 `U6` 是印在板上的二维码，不该拦，见下一节。

### 实现记录：板上印的二维码不再挡住导出（#446，2026-12-25）

- **问题**：导出要求 PCB 和原理图的器件一一对应。官方四层板的 `U6`（封装 `JLC-QRCODE-5x5`，底面）是一个没有焊盘的器件，只印图案，原理图里本来就没有，整块板因此什么都导不出来。
- **做法**：PCB 上有、原理图没有的器件，一个焊盘都没有才放行，并在返回里用 `printed` 列出位号；有焊盘的照旧拒绝。原理图有、PCB 没有的照旧拒绝。
- **怎么认定没有焊盘**：要两处都这么说。画布接口 `PCB_PrimitiveComponent.getAllPinsByPrimitiveId` 对没有焊盘的器件返回 `undefined`（实测 294 个有焊盘，只有 `U6` 是 `undefined`），接口读失败也可能是这个样子，所以再看官方坐标文件里这一行的 `Pins` 是不是 `0`。
- **坐标文件照原样**：官方文件里有 `U6` 这一行，BOM 里没有。它不用贴装，交给打样厂前要知道这一点，所以返回里列出来，工具描述也写明。
- **测试**：`export.rs` 两项（只放行列出来的、坐标文件说有焊盘就拒绝），`export_template.cjs` 一项，`tests/reading.rs` 的导出加了一个 `U6`。变异 14 处全部抓到。
- **真机**（4.1.128.eafc08c8，四层板临时副本，经真宿主）：读板 50.6 s，导出 39.8 s，5 个文件齐全，`printed` 是 `["U6"]`；随后 `mfg_cross_check` 4.3 s，719 个焊盘、388 个金属化孔，0 条发现。
- **对账跟着改**：`U6` 按位号看像有极性的芯片，原来会多出两条「方向没核实」。现在只有板上有（原理图器件清单给了、里面没有它）、坐标文件的 `Pins` 是 `0`、快照里也没有焊盘时，才不再要求核实方向；角度和坐标照样比对。同一份真机文件上，跳过的检查从 264 条变成 262 条，其余不变。反过来，原理图里有引脚、板上却一个焊盘都没有的器件（封装丢了焊盘），原来对账没有明确的报错，新增 `MFG-030`（P0）；四层板和用例 1、5 上都是 0 条。

### 实现记录：导出 `.enet`，过孔孔径留出接口的舍入（#365、#234，2026-12-23）

- **`.enet`**：`jlceda_export_manufacturing` 多写一个 `board.enet`，审图 `schreview_run` 直接读它。以前导出里没有这个文件，Agent 审图要靠人从编辑器里另存。
  - 来源是官方 `getNetlistFile("board","JLCEDA")`，字节原样写出。这个接口在 PCB 页面激活时返回 `undefined`，要先切到原理图页，所以在模板里排在读 PCB 之前。
  - 写出后用 `serde_json` 解析，和同一次读到的原理图逐项比：器件、立创编号、每个网络的引脚。多一个、少一个、重复一个都拒绝导出。没有立创编号的器件，文件里写空还是缺字段都接受（真机没有这样的样例，未验证）。
  - `projectId` 每个工程不同，其余内容和 2026-12-22 单独导出的那份逐字段相同。
- **过孔孔径**：官方布线引擎打的过孔是 0.305 mm（12.008 mil），PCB 接口把孔径舍入到 0.1 mil，读出来是 12；钻孔文件里写的是真实值。原来按 0.00005 mm 比孔径，于是只要引擎打过一个过孔，就报 `missing via drill`，什么都导不出来。现在孔径允许差 0.05 mil（0.00127 mm），坐标不放宽。
- **测试**：单测 `the_editor_netlist_must_match_the_schematic`（1 份正确、10 种改坏、缺器件、不是 JSON）和 `a_via_hole_may_differ_by_the_rounding_of_the_pcb_api_and_no_more`（7 种孔径、1 种偏位）；跨进程 mock 里核对返回的每个文件都在，网表不符时拒绝且不留文件夹。变异对照 11 处，全部抓到；首轮「导出时不核对 `.enet`」没被抓到，补了跨进程用例。
- **真机**（4.1.128.eafc08c8，临时工程）：
  - 引擎布过线的板（48 个过孔，其中 4 个 0.305 mm）：改前报 `missing via drill`，改后导出 5 个文件，61.2 s（含首次静态 API 比对）。
  - 用例 1 的成品板（25 个器件、62 个过孔）：45.6 s 导出。再经真实宿主跑一遍：建工作副本、导出，把返回的 `board.enet` 直接交给 `schreview_run`，读出 25 个器件、14 个网络，P0 / P1 为 0。
  - 只有一个引脚的网络（给 U3 第 5 脚加标签 `LONELY`）：PADS 网表和 `.enet` 都列出它，整张表一致，新的比对不会误拒。
- **没做的**：引脚坐标、原理图页的 SVG、DRC 结果没有放进这个导出，改由下一节的 `jlceda_export_schematic` 写出。

### 实现记录：给审图导出整张原理图 `jlceda_export_schematic`（#365，2026-12-23）

审图只拿到网表时看不到三样东西：引脚有没有打「不连接」标记、官方检查报了什么、器件画在图上哪里。所以 R005 跳过，每条发现都没有截图，还会把故意不接的脚报成悬空。这个工具把审图要读的东西一次写进一个文件夹。

#### 调研（`4.1.128.eafc08c8`，半离线，无头会话，临时工程）

| 要什么 | 用哪个官方接口 | 实测 |
|---|---|---|
| 每页图纸 | `sch_ManufactureData.getSvgFile` | 一页给一个 SVG；多页给一个 ZIP，成员名是 `SCH_<原理图>_<序号>-<页名>_<日期>.svg`。12 页的工程里序号、成员顺序都和页顺序一致，每页的内容也对得上。`getExportDocumentFile` 能单独导一页，但官方标了 4.1 起废弃，没有用 |
| 器件、引脚、不连接标记 | `sch_PrimitiveComponent.getAll()`、`getAllPins()` | 不带参数只给当前页，所以逐页打开再读 |
| 器件在图上的位置 | `sch_Primitive.getPrimitivesBBox([id])` | 一次一个约 40 ms；16 个一批并行，294 个器件连同图纸 3.6 s |
| 连线、标签、电源符号、端口 | `sch_PrimitiveWire.getAll()`、`getAll()` 里的 `netflag`、`netport`、`short_symbol` | 编辑器把碰在一起的线存成一个图元，所以一个图元就是一片连着的线。标签放到线上就成了线的名字；放在空处的标签没有接口能列出来 |
| 官方检查 | `sch_Drc.check(true,false,true)` | 一次查整张原理图，每条带页的 ID |
| 网表、BOM | `getNetlistFile("board","JLCEDA")`、`getBomFile("design","csv")` | 包含所有页 |

`sch_SourceNet.getConnections` 和 `sch_SourceDrc.check` 在这个版本里还没有实现，调用就报错。上游审图工具自带的采集器会直接打开用户的原工程，早先已经从插件里删掉，不用它（见[补丁说明](../plugins/review-schematic/PATCHES.md) 0001）。

另外查到两件事，都会让结果出错：

- **写网表会改工程。** 图上有 `R?` 这类没编号的器件、或者没有唯一 ID 的器件时，`getNetlistFile("board","JLCEDA")` 会替它们编号、补 ID 并存盘。`ANT`、`R1?` 不动。
- **一个器件可以画成几个符号。** 双运放 LM358 的两半位号和唯一 ID 都相同，子部件名不同。

#### 做法

- 一次会话：先读整张原理图（检查、网表、BOM、图纸），再逐页读器件和连线。从第一页开始，多页图不用指定页名。不读 PCB，所以还没布板、或者 PCB 和原理图对不上的工程也能审。
- 写出的文件：`board.enet`、`bom.csv`、`drc.json`（官方结果原样）、`pins.json`、`geometry.json`（格式是审图引擎本来就读的那种）、`wiring.json`（哪片线叫什么名字、接到哪些引脚）、每页一个 `page-N.svg`。
- 有没编号的器件就不导出，返回 `unsupported` 并写明有几个、怎么处理。读之前先查，所以工程不会被改。
- 图上有错不拒绝，找错正是审图要做的事。网表和图页对不上的器件列进 `incomplete`：没有出现在图上、位号不同、两个器件用了同一个 ID。
- 几个符号组成的器件合成一条：引脚合并，位置取能框住这一页上所有符号的框。

#### 实测（临时工程的宿主式工作副本，经 MCP 子进程）

`4.1.128.eafc08c8`，全程无头窗口。真机测试 `live_mcp_exports_a_schematic_for_review` 在 6 份工程副本上通过，每份都核对了三件事：网表里的器件都在图上、位号一致；除 `.eprj3` 以外副本的文件一个字节没变；原工程没变。

| 工程 | 页 | 器件 | 官方检查 | 用时 |
|---|---|---|---|---|
| 官方 4 层参考板 | 1 | 294 | 0 条 | 53.2 s |
| 用例 1 的成品板 | 1 | 25 | 0 条 | 47.0 s |
| 两页的图 | 2 | 25 + 2 | 1 条 | 50.8 s |
| 十二页的图 | 12 | 25 | 19 条 | 65.7 s |
| 带短接符、总线和悬空标签的图 | 1 | 32 | 1 条 | 48.4 s |
| 带双运放 LM358 的图 | 1 | 26 | 0 条 | 49.0 s |

用时含每个进程第一次的静态接口比对；同一进程里第二次起，25 个器件的图约 30 s。第七份副本留了两个 `U?`，返回 `unsupported`，没有写文件。

渲染看过两张截图：4 层板 U1 的红框正好框住符号；LM358 的红框把两半都框进去。

把导出的文件夹直接交给审图引擎（`--mode standard --no-ai`），和只给网表比：

| 工程 | 只给网表 | 给整个文件夹 |
|---|---|---|
| 官方 4 层参考板 | 跳过 R005、R026；30 条发现都没有截图 | 没有跳过的规则，30 条都有截图；多报出 19 条 P2「引脚悬空」（R002） |
| 用例 1 的成品板 | 13 条「引脚悬空」，都是打了不连接标记的脚；23 条都没有截图 | 这 13 条没了；剩下 10 条都有截图 |

#### 测试与变异对照

- 单测 5 项（`src/review.rs`）、模板测试 5 项（`tests/review_template.cjs`）、跨进程 mock 1 项，另外扩了能力门控和图页选择的测试。
- 变异对照 31 处。首轮 27 处被抓到；漏网 4 处里，3 处补了测试后抓到，1 处是多余的判断，删掉了。

#### 没做的

- 放在空处、没碰到任何线的标签查不出来：编辑器不提供读取接口。
- 层次图的块符号没有真机样例，只把它们列在 `wiring.json` 的 `other` 里。
- 4 层板的审图运行目录约 34 MB，因为引擎给每条截图都带上整页图纸。没有改。

### 决定：写入走官方编辑器接口，不手写 `.eprj3`（2026-12-22）

实测对比后继续走官方编辑器接口：同一块用例 1 的板，接口写入 18.6 s，25/25 个器件带立创料号，回读网表一致；直接生成 `.eprj3` 只要 0.46 s，但 25 个器件都没有料号，改已有工程时把编辑器里加的走线和过孔静默丢掉。数据和做法见 [#232 的评论](https://github.com/Gred666/NextEDA/issues/232#issuecomment-7947879007)。

### 实现记录：读板子几何 `jlceda_read_board` 的 `geometry`（#232、#228）

制造校对（`mfg_cross_check`）和阻抗检查（`imp_check_board`）要板框、层数、焊盘、走线、铺铜和禁布区，原来的读板只有六张表。

#### 做法

- 传 `geometry: true`，写两个文件，回包只有路径、摘要和 `incomplete`。不传时输出和原来一样。
  - `board-snapshot.json` 给 `mfg_cross_check` 的 `boardSnapshot`：原来的六张表（mil），加 `layerCount`、`boardOutline`、`holes`（过孔、钻孔焊盘、画出来的圆孔、槽）、`cutouts`，每个器件多 `footprint` 和 `pads`。2026-12-24（#446）再加 `layers`（工程在用的图层和颜色）和每个器件的 `box`（编辑器选中器件时的框，毫米，含丝印、不含位号文字，读不到时是 `null`），给 `mfg_draw_board` 画图用；用例 1 的 25 个器件多花约 0.4 s，四层板 295 个约 0.7 s。
  - `pcb-geometry.json` 给 `imp_check_board` 的 `pcbGeometry`：`traces`、`planes`（铺好的铜，挖空放在 `voids`）、`vias`、`pads`、`keepouts`，毫米。
- 文件写进宿主运行目录的新文件夹。它不改工程，和其它写运行目录的检查工具一样标 `readOnlyHint: true`。
- `incomplete` 列出文件里缺什么：`planeLayer`（负片层，接口不给铜）、`unpouredCopper`（铺铜没有重建过）、`boardOutline`（没有板框或不闭合）。依赖这几项的检查结论不能当证据。
- 没有网络的铜写成 `N/C`，不留空，免得被阻抗检查当成地。
- 读不懂就报错，不猜：未知图层、未知轮廓指令、贝塞尔曲线、铺好的铜跑到铺铜框外、器件焊盘和封装对不上。
- 新能力域 `board_geometry`。它降级时只停 `geometry: true`，普通读板照常。

#### 编辑器的单位和方向（4.1.128.eafc08c8，都用导出的 Gerber、钻孔文件对过）

- 轮廓坐标和画布一样 Y 向上（官方说明写的是 Y 向下）；`ARC`、`CARC` 正角度都是逆时针；`R` 从左上角往下画，并绕这个角旋转。
- 铺好的铜，坐标和线宽都以 10 mil 为单位，其它图元是 1 mil。
- 底面器件先左右镜像、再旋转。焊盘坐标舍入到 0.1 mil。
- 贴片焊盘也可能带一个孔径，实际不钻孔；只有多层焊盘才钻。
- 封装里画的定位孔（USB-C 座的两个）不在 PCB 图元列表里，只能从封装源里读，再按器件位姿变换。变换对不对，用同一封装的焊盘坐标逐个核对。

#### 实测

经 MCP 子进程读临时副本，再与同一块板导出的 Gerber、钻孔文件比：

| 板子 | 用时 | 两个文件 | 孔（一一对应，差 < 0.003 mm） | 每层 2000–3000 个随机点，有铜没铜不一致的 |
| --- | --- | --- | --- | --- |
| 用例 1，双层 | 66.4 s（含首次静态 API 比对） | 41 KB、75 KB | 9/9 | 0 |
| 同一块板加两种圆弧 | 42.1 s | 41 KB、77 KB | 9/9 | 0 |
| 四层变体：负片层、槽、斜孔、底面 USB-C | 34.2 s | 42 KB、100 KB | 13/13 | 负片层标 `planeLayer`；其余只有 1 点，在散热连接的线头上 |
| 官方四层参考板，294 个器件 | 47.5 s | 411 KB、1.03 MB | 390/390 | 0 |

用例 1 和官方四层板的文件都交给两个检查插件真跑过（MCP 子进程），两边都接受。检查结果里有 3 处误报出在检查插件，已记到 #345：过孔在两个钻孔文件里各出现一次、被数了两遍；C2286 的封装名对不上基线；走线经过自己过孔的隔离环被当成跨分割。

#### 测试与变异对照

- 单测 6 项（`src/geometry.rs`），期望值取自导出的 Gerber 和钻孔文件；模板测试 2 项（`tests/geometry_template.cjs`）；mock 跨进程 `board_geometry_goes_into_files…` 1 项，另在能力域降级测试里加了一条。
- 变异对照 40 处。第一轮有 5 处没抓到（圆弧弯向、无网络铜的写法、铺铜越界的另外三边、器件焊盘的空网络、封装源最后一行），各补了断言后抓到。能力域检查在工具入口和读取函数里各有一道，只去掉里面那道不会失败，去掉入口那道才失败。

#### 没做的

- 负片层的铜读不出来，只会标出来。
- 盲埋孔只在数据里标 `blind`，没有拿真板验证过。

### 实现记录：画 PCB `jlceda_apply_pcb` 和飞线 `jlceda_read_ratlines`（#234）

原理图画出来以后，PCB 只能改位号和属性，不能摆件、布线、铺铜。这一步让 Agent 能把用例 1 的板子画到「剩飞线」为止；自动布线另开 PR。

#### 调研（4.1.128.eafc08c8，半离线，无头会话，临时工程）

官方撤销 `rollbackCommandGroup` 返回 `true`，但网络类只撤了一半，改过的规则没回来，铺好的铜也没了；不存盘直接关窗，没调 `save` 的改动过约 35 s 也会落盘。两条都不能用来撤回，所以改动只在副本上做，不合格就不收（现在由宿主做）。

实测到的编辑器行为，检查都是按这些定的：

- 走线和过孔的网络名写什么都收，所以网络在不在要自己查。
- 同一网络的走线相交、相接时会被切开，宽线会把压着的窄线吃掉，圆头盖住的那截也算；0.1 mil 及以下的碎段重开后会丢。所以走线按「铜盖住了哪里」比，不按根数比。
- 同一位置能悄悄叠两个过孔；删一个不存在的 ID 也返回 `true`；零长度的走线会抛异常。
- 从原理图更新只动器件和网表，已有的走线和过孔原样留着，连网络名都不改。原理图里删掉的器件、标了「不转到 PCB」的器件会从 PCB 上去掉。
- 移动器件时，走线留在原地。
- 轮廓里有贝塞尔曲线会卡死编辑器，见 [PITFALLS](PITFALLS/eda.md#用贝塞尔曲线建图元会卡死编辑器2026-12-22)。

#### 做法

- **一次调用一组改动，全有或全无**。参数和执行顺序：`updateFromSchematic`、`layerCount`、`remove`、`netClasses`、`outline`、`parts`（坐标、旋转、换面）、`keepouts`、`tracks`、`vias`、`pours`，最后重新铺铜、存盘。单位都是 mil，Y 向上，和读板的坐标一样。
- **写之前全部查完**（`src/layout.rs`），一次列出所有问题，工程没动过：没有的网络、器件、图层、ID，同一位置的过孔，重复列出的器件，圈不出面积的区域，放不下的圆角，网络同时属于两个网络类，占用已有规则名的网络类等。路径只收直线；收到 `"C"` 会说明这是贝塞尔曲线、会卡死编辑器，没有发给它。
- **写后**：关掉会话，重开，读整块板，和「原来的板加上请求」逐项比：层数、器件的位置角度面、网表、板框、走线、过孔、铺铜、禁布区、网络类和它的规则。多出来的也算不一致。
- **不收的**：写入报错、回复丢了、回读不一致，返回 `failed`；设了 `rollbackOnDrcRegression` 而 DRC 出了新违规，返回 `rolled_back`，带每条新违规的规则、坐标、两边是谁、差多少。工作副本都没动过。
- **什么算新违规**：同一条规则、同一层、同两样东西、位置相差不到 20 mil，就是原来那条；两个焊盘或两个器件之间的，器件搬走了也还算原来那条。没布完的连接（`No Connection`）不算违规，在 `unrouted` 里单独数。
- **`jlceda_read_ratlines`**：只读，返回还差多少条连接、每个网络几条，前 200 条带两端坐标和引脚（`U1.3`）。
- 两个新能力域 `pcb_layout`、`ratlines`。`jlceda_apply_pcb` 标 `destructiveHint`，桌面端按这个标注弹「删除或覆盖文件」的决策卡（`packages/agent-runtime/src/policy.ts`）。

#### 实测（临时工程的宿主式工作副本，经 MCP 子进程，2026-12-22 至 23）

`live_mcp_lays_out_testcase_1` 通过，全程 441.0 s（含先画原理图）。请求在 `tests/fixtures/case1-layout.json`：

| 步骤 | 用时 | 结果 |
| --- | --- | --- |
| 更新到 PCB、电源网络类、圆角板框、天线禁布区、25 个器件、两面铺地 | 83.5 s | `verified`，新违规 0 条、警告 0 条 |
| `jlceda_read_ratlines` | 29.5 s | 与上一步的 `unrouted` 一致，还差 42 条，GND 只差 1 条 |
| 故意短路：一条横穿的 GND 走线，同时改网络类、搬器件换面、加过孔和禁布区，开着 `rollbackOnDrcRegression` | 123.0 s | `rolled_back`，列出间距为 0 的违规；副本里每个文件和这次调用前逐字节相同 |

另外手动跑过：

- 故意摆成器件重叠的板：`verified`，如实报出 8 条违规和坐标；改位置、R9 换到底面、加重叠走线后降到 2 条；按网络删 VBUS 走线，5 段剩 3 段。
- 带前后渲染的一次改动（4 个过孔、1 条走线）138.1 s，图上位置都对。
- 改网络类前后把整套规则读出来比：别的规则都在，数值差不到 0.000001 mm；规则集的名字从「JLCPCB Capability(Two Layers Board)」变成「自定义配置」，差分对间距的上限从 `0` 变成空。从原理图更新、改成 4 层都不动规则。

#### 测试与变异对照

- 单测 11 项（`src/layout.rs`），模板测试 5 项（`tests/layout_templates.cjs`），对着假命令行跑整个工具的 3 项（`tests/editing.rs`）。
- 变异对照 83 处。第一轮有 8 处没抓到：7 处补了断言后抓到（旁边平行的走线、别的网络的走线、过孔外径、撤回后 DRC 条数、路径里多报一次、和默认规则重名的网络类、空的铺铜）；另 1 处说明「弧线单独比」这段代码是多余的，删了。

#### 没做的

- 走线、铺铜、板框只收直线（板框另有圆角矩形），不能画弧线；已有的弧线照样核对、可以删。
- 不能动丝印文字，器件挪近后位号可能压在一起。
- 只在 PCB 上有、原理图里没有的器件，更新时会不会被去掉没测到：编辑器接口建不出这种器件。两种结果都接受，会列在 `semanticDiff` 里。
- 一次最多 3000 项，没有拿这么大的改动在真机上跑过。
- 自动布线、扇出：另开 PR。

### 实现记录：画原理图 `jlceda_plan_schematic` / `jlceda_apply_schematic`（#232 PR 4b）

`jlceda_apply_changes` 还是 M0 的编辑模板：放件排成一行，连线只建两端的新网络，画不出能看的图。这一步让 Agent 能把用例 1 的原理图真正画出来。

#### 调研：写入走哪条官方接口（本机 4.1.128.eafc08c8，半离线，无头会话，临时工程，2026-12-22）

只比官方编辑器接口，不直接写 `.eprj3`。

| | `SCH_Primitive*`（画布） | `SCH_Source*`（源数据） |
| --- | --- | --- |
| 放 10 个电阻 | 4146 ms | 157 ms |
| 画 20 根线 | 368 ms | 237 ms |
| 位号 | 只得到 `R?`，要再改一次 | 放件时直接给 |
| 要先打开图页 | 要 | 不要，参数里写明工程、原理图、图页 |
| 失败怎么报 | 抛异常或返回空 | `{ok:false, error.code}` |
| 官方标注 | beta，写着「写盘场景请改用 Source」 | `public`，写着「推荐给 CLI」 |

定用 `SCH_Source*`。标不连接（`SCH_SourcePin.setNoConnect`）是 beta，其余写入接口都是 `public`。用例 1 要的操作官方接口都做得到，没有需要交回的缺口。

实测到的行为，方案都是按这些定的：

- **坐标**：单位 10 mil，Y 向上。姿态先逆时针旋转、再左右镜像，8 种组合逐一对过引脚坐标。A4 图框是 x 0–1170、y 0–825，标题栏在右下角。
- **连通只看几何和名字**：
  - 电源、地符号直接压在引脚上不连通，官方 ERC 还会报 `OVERLAPPIN`；中间隔一段线才连通。
  - 线从引脚上穿过不连通，引脚必须是线段的端点。
  - 两个导线对象只共用一个端点也不连通，同一个对象里的几段才连通；分开的对象靠网络名相连。第一版把相接的线写成几个不带名字的对象，J1 的 3 个外壳脚因此掉进 `$1N75`，是写后回读抓出来的。
  - 不同网络的线搭在一起会被静默合并，接口照样返回 `ok:true`。
- **网络名**：导线上的名字会被转成大写，符号上的不会，所以带小写的名字会裂成两个网络。`+3V3`、`USB_D+`、`~RST`、`A.B`、中文等 18 种名字都能原样回读。
- **改属性**：`update` 会整张覆盖属性表，而且只要带了编辑器自己维护的键（`Symbol`、`Footprint`、`Unique ID` 等 9 个）就整个拒绝，所以要先读、合并、去掉这些键再写。
- **官方 ERC 查不出悬空脚**：新工程的默认规则下，悬空引脚、10 个没编号的 `R?` 都报 0 条。ERC 为空不能说明没有漏接，工具要自己列。

#### 做法

- **两个工具**，参数相同（改图的多 `render`）：
  - `jlceda_plan_schematic` 只读：返回能不能画、全部问题、每个新器件的外框和各引脚坐标。Agent 靠它知道符号多大、引脚在哪，反复调版面不用用户逐次批准。
  - `jlceda_apply_schematic` 写入：标 `destructiveHint`，桌面端按这个标注弹「删除或覆盖文件」的决策卡（`packages/agent-runtime/src/policy.ts`）；改了什么由插件用中文说（`src/words.rs`），连同前后渲染图在转正时上决定卡。属性、不接标记和连线不在器件和网络的对比里，另外说；改的是「值」时写明料号没换，因为买哪颗只看料号。
- **参数**：`parts`（位号、立创料号、坐标、旋转、镜像）、`nets`（网络名加引脚列表，画成网络标签或电源/地/模拟地/保护地符号）、`wires`（经过引脚或坐标点的线，不在一条线上时自动加拐角）、`noConnect`、`properties`，以及 `board`、`page`。引脚写 `U1.3` 或 `U1.VDD`：先按编号找，找不到再按名称，同名引脚全部连上。
- **写之前全部算完**（`src/schematic.rs`）。`resolve.js` 查器件和符号几何，规划器算出每个引脚的位置和每段线，一次列全所有问题。有问题就返回 `failed`，工程没有动过：
  - 位号重复（含别的图页和 PCB 上已有的）、料号查不到或对应多个器件、坐标不在 5 的格点上；
  - 引脚不存在、已经在别的网络上、又要连又标不连接；
  - 器件重叠、引脚重合、线穿过器件；
  - 线会碰到别的网络的线或引脚；
  - 网络名带空格、小写字母，或以 `$` 开头。
  - 只影响美观的列成 `warnings`：符号压住器件或另一个符号、器件出了图框。
- **写入**（`draw.js`）：放件后立刻核对位号和引脚坐标与计划一致，再画线、放符号、标不连接、改属性，最后存盘。
- **写后**：关掉会话，重开回读（`inspect.js`）。整张网表必须等于「原有的加上请求的」，新器件的料号、坐标、旋转、镜像、不连接标记、属性要对得上，原有器件和 PCB 不能变。有一处不同就返回 `failed`，逐条写明差在哪。写入时丢了回复也是 `failed`。工作副本都没动过。
- **结果**：`semanticDiff`、前后渲染图、`warnings`，以及 `openEnds`：没接也没标不连接的引脚、只有一个引脚的网络。
- **限额**：一次最多 100 个器件，引脚加线最多 1000 条。
- **不更新 PCB**：从原理图导入 PCB 归 `jlceda_apply_pcb`。
- **指定图页**：`target.js` 现在接受图页名；只有一页时可以不写，有多页又没写时报错并列出所有页名。其它工具还没有 `page` 参数，遇到多页的板子仍然报错。
- 新能力域 `schematic_draw`，`api.json` 加 `SCH_Primitive` 类和 4 个签名（取自本机 4.1.128）。新增工具会改变 `tools/list`，挂 `contract`。

#### 夹具

`testcases/01-mcu-sht40-board/schematic.json`：`request` 是整张图的参数（25 个器件、15 组网络、2 条线、16 条不连接、1 条属性），`netlist` 是按引脚编号手写的目标网表（14 个网络、79 个引脚）。后面的 PCB 步骤和用例接着用它。它是工具的测试输入，不是评审过的设计：阻容值没有逐条对手册页码，不能拿来放行用例 1。

#### 实测

`live_mcp_draws_testcase_1`（临时工程的宿主式工作副本，经 MCP 子进程）通过，全程 351.68 s：

| 步骤 | 用时 | 结果 |
| --- | --- | --- |
| `jlceda_plan_schematic` 整张图 | 58.0 s | 可画，没有问题和警告（含新版 CLI 首次连接的静态 API 比对，约 12–15 s） |
| `jlceda_apply_schematic` 整张图，带前后渲染 | 110.3 s | `verified`，`openEnds` 两项都为空 |
| `jlceda_read_board` 另开会话再读 | 31.7 s | 网表与 `netlist` 完全一致 |
| 在画好的图上再加一个电容、改一条属性 | 80.5 s | `verified`，只多 1 个器件、改了 2 个网络 |

渲染图逐块看过：没有器件、符号、标签互相压住。夹具工程唯一命名，测完已删除。

官方 ERC（`SCH_Drc.check`，对画好的同一张图单独跑）：0 条。`jlceda_check_design` 这时会失败，报 `insufficient DRC position or identity`：PCB 还没有从原理图导入，官方 DRC 给出一条整板级的 `Import Changes` 违规，它没有对象名，被现有模板当成数据不全。另开 PR 修。

#### 测试与变异对照

- 单测 12 项（`src/schematic/tests.rs`）。`testcase_1_is_drawn_as_its_netlist_says` 用真机录下的器件几何规划整张图，再按上面实测的连通规则算出网表，与手写的目标网表比对。
- 模板测试 4 项（`tests/schematic_templates.cjs`，在 Node 里直接跑模板）、跨进程 mock 测试 3 项。
- 变异对照 49 处，全部被测试抓到。第一轮有两处没抓到（引脚重合、符号让开相邻标签），各补了测试。「有问题就不写」在两个地方都有检查，单独去掉一处不会失败，两处一起去掉才失败。

#### 没做的

- 不能移动已有器件（删除器件与断开引脚见下文「删除器件与断开引脚」）。
- 多部件符号（一个器件分几个单元）还不能放；图上已有的可以读、连线、标不连接、改属性，见下面「画成几个单元的器件」。
- 有多个图页时，官方渲染导出的是 ZIP，带渲染改图未验证。
- 文字标注、总线、网络端口没有做。

### 实现记录：在没有器件的图页上画，不再误报（#375，2026-12-25）

多页工程里往一页空白页画东西，每次都返回 `unknown_outcome`，把原有页上的每一条网络都列成「unexpected」，副本因此报废。真机复现：两页工程（第 1 页 25 个器件，第 2 页空白）的临时副本，`jlceda_plan_schematic` 在 `P2` 放一颗 C14663，结果 `drawable:true`；接着 `jlceda_apply_schematic`，116.6 s 后得到 `unknown_outcome`，`detail` 写 `net +3V3: missing [], unexpected [C2.1 C3.1 …]`，共 14 条网络。

- **根因**：`common.js` 的 `schematic()` 在当前页没有器件时不取网表，直接当没有网络。但网表是整张原理图的，别的页有网络（见 [`PITFALLS/eda.md`](PITFALLS/eda.md)「原理图接口默认只看当前页」）。写前读空白页得到「没有网络」，写后这页有了器件、取到整张网表，比对就把别页的网络都算成这次多出来的。
- **改法**：不管当前页有没有器件都取网表，取不到就报 `missing netlist`。官方接口在空工程上也给网表文件（实测 183 字节，只有文件头，解析为没有网络），所以单页空工程不受影响。
- **测试**：模板测试 `a page without parts has the nets of the other pages`（`tests/single_units.cjs`）；真机测试 `live_mcp_edits_one_page_of_several`（`NEXTEDA_EDA_PROJECT` 指向多页工程，`NEXTEDA_EDA_PAGE` 指定页）。
- **真机**（4.1.128.eafc08c8，隐藏运行，上面那份两页工程的临时副本，经 MCP 子进程）：在 `P2` 放 C99，两脚各接一个新网络，`verified`（127.7 s），语义差异只有 `partsAdded:[C99]` 和两个新网络，`openEnds` 列出这两个单脚网络；源工程逐字节不变。同一工程在 `P1` 上加电容也是 `verified`（120.6 s）。
- **没做**：`jlceda_read_board`、`jlceda_check_design`、`jlceda_export_manufacturing`、`jlceda_render_visuals`、`jlceda_read_ratlines`、`jlceda_apply_pcb` 没有 `page` 参数，多页工程上直接拒绝（`select one schematic page: P1, P2`），不是误报，但用户带来的多页工程还读不了。

### 实现记录：删除器件与断开引脚（#375，2027-01-01，WASM 版）

原理图工具原来只能加。审图查出「两个 CC 脚共用一颗电阻」这类问题后，没法在原图上原地修改。本版按 #638 / #639 / #644 / #647 后的 WASM 插件架构重新实现（前序非 WASM 草稿见 PR #575）。

#### 调研（`4.1.128.eafc08c8` 2026-12-25 与 `4.1.148.7025a4ca` 2027-01-02，无头会话，临时副本）

| 调用 | 实测 |
| --- | --- |
| `SCH_SourcePrimitiveWire.removePinWires`（J1 的 CC2 脚） | 删掉引脚上的整个导线对象。对象上还接着别的引脚时会一起断开 |
| `SCH_SourcePrimitiveComponent.update` 改 `x` | 器件移动，**连线不跟着走**，两个脚都从网络上掉下来 |
| `SCH_SourcePrimitiveComponent.remove`（`withWires:true`） | 器件和脚上的导线对象删掉；导线另一头的电源、地符号留在原处悬空 |
| `removeNetFlag`、`SCH_SourcePrimitiveWire.remove` | 可用；画布图元 ID 和源数据 ID 是同一个 |
| `createNetPort` + `remove` / `removeNetFlag`（`4.1.148`，2027-01-02） | `netport` 的 `getState_ComponentType()` 为 `"netport"`，`getState_Net()` 与 `getState_Name()` 均为端口网络名；`SCH_SourcePrimitiveComponent.remove` 可正常删掉 `netport`，`removeNetFlag` 对 `netport` 报 `PRIMITIVE_TYPE_MISMATCH` |

#### 做法

- **工具输入**：`jlceda_plan_schematic` / `jlceda_apply_schematic` 新增 `remove`（要删除的器件位号列表）与 `disconnect`（要断开的引脚列表，如 `J1.B5`、`J1.CC2`）。执行顺序先删后画：在 `draw.js` 中先删 `remove.wires`、`remove.symbols`（`netflag` 走 `removeNetFlag`，其余走 `remove`）、`remove.parts` 并 `persist()`，再放新器件、画线、放符号、标不连接、改属性。
- **逐段删线规划器**（`src/schematic/removal.rs`）：不用 `removePinWires` 和 `withWires`。从每个要删/断的引脚沿导线向外走到下一个保留引脚、接点或符号为止，只剪该支路，并移除不再连接保留引脚的悬空符号；部分裁剪的导线对象整条删除后原样重画剩余连通段；保留引脚脚上的线全剪掉了就补同名标签（电源、地符号直接压在脚上也补：没有线，符号接不上脚，这时符号一并删掉）；保留导线若失去邻接符号带来的网络名则带原几何与网名重画。要删的器件的脚正好顶着一个保留的脚时，器件照删，这一点上的线和符号都留给保留的脚。
- **安全拒绝项**：两个引脚直接顶在一起没有导线时拒绝用 `disconnect` 断开；仅靠无名导线（`$1N…`）相连的保留引脚被切开时在规划阶段直接拒绝并写明受影响的分组与处理方法；名字只写在符号上且包含小写字母（如 `Vin`，编辑器会把导线网名转大写）导致无法局部重画的网络同样在规划阶段拒绝，这个网络别的图页上还有脚时一并写明；要剪的线另一头是短接符（`short_symbol`）或模块（`block_symbol`）时拒绝，因为它连着什么这里读不出来，也从不删它们；补的标签放不下时，写明它是替哪个脚补的、怎么自己画。
- **副作用与回读核验**：规划与执行返回的 `warnings` 列出删/断后只剩单脚的命名网络、断开后未接的保留引脚、删掉重放的器件（提示 PCB 视为新器件）、别的图页上还有单元的器件；`openEnds` 新增 `danglingWires`，给的是坐标。写后关会话重开回读（`inspect.js`），`Plan::differences` 逐项核对全部网络、已删对象确实消失、未点名器件/导线/符号与 PCB 三表均无意外变动；新线的端点落在旧线中间时编辑器会把两根并成一个图元，旧线的每一段都还在、网名没变就算没动。WASM 模式下任一写入错误或回读不符都直接返回失败，由宿主自动丢弃本次副本，原工作副本零改动。
- **用户决定卡与工具发现**（`src/words.rs`、`src/tools.rs`）：不改动桌面端与运行时；由插件在 `Changes` 中用中文说清删了哪些器件、哪些是删掉后重新放的、每个网络断开了哪些脚、删掉和剪短了几处连线、删掉几个符号、悬空导线的坐标；没有网名的网络按脚对应前后（重画后编号会变），要留意的最多列 12 条，其余说有几条。工具标题是每次调用都给用户看的步骤名，所以写成「排原理图怎么画（也能删除、断开）」「在嘉立创里画原理图（也能删除、断开）」：只画不删时不会说成删除，也和 `jlceda_apply_changes` 的「在嘉立创里改原理图」分得开，渐进式工具发现按「删除」「断开」「remove」「disconnect」仍可直接命中。
- **API 基线**：`templates/v1/api.json` 补入 `SCH_SourcePrimitiveComponent.remove`、`SCH_SourcePrimitiveComponent.removeNetFlag`、`SCH_SourcePrimitiveWire.remove` 三个签名，自动纳入 `Capability::SchematicDraw` 漂移检查。

#### 测试与变异对照（2027-01-01，Windows）

- 离线测试：`cargo test --locked -p nexteda-eda-jlceda`（库单测 118 项、跨进程 mock 27 项、工具面快照 1 项）、`NEXTEDA_TEST_WASM` 跑真实编译的 `nexteda-eda-jlceda.wasm`（27/27）、`cargo test --locked -p nexteda-host --test jlceda_stdio`（真实宿主 + WASM 插件，且在本机 `4.1.148` 上通过 API 探测）、`node --test "plugins/eda-jlceda/tests/*.cjs"`（43/43）、`pnpm -C packages/agent-runtime exec vitest run tests/tool-disclosure.test.ts`（12/12）及真实 `tool-surface/*.json` 中英文搜索实测均通过。
- 变异对照 8 处（无名线拆开拒检、小写符号网名拒检、T 形接点停止条件、替换器件 `beside_nets` 属性/不接标记处理、回读核对已删导线、连线与符号的卡片文案、`danglingWires` 卡片文案、`draw.js` `netflag` 走 `removeNetFlag`）全部被对应测试击杀（8/8）。

#### 审查时改的（2027-01-02，离线）

- 用随机图核对「没点名的脚，改前改后在同一个网上」：5 颗器件、最多 4 组导线落在 5×5 的格点上，有十字、线中间碰到脚、一点两个脚、两根同名线端点相接、网名只在符号上，随机删件、断脚，按上面「两根线端点重合」实测出的连通规则算回读结果。同样的 2152 次删改，原来的规划器画 1005 次、其中 25 次画完才发现回读对不上（看过的几次都是电源、地符号直接压在保留的脚上），拒绝 1147 次，多数是把要删的器件的脚也当成「顶着保留的脚，断不开」；改后画 1894 次，回读全对得上，拒绝 258 次。这条测试留在 `whatever_is_cut_the_other_pins_keep_their_nets`。
- 去掉任一处审查修法，都有对应的测试失败（15/15）。
- 300 颗器件、3000 段线的图页上，规划一次删改 2.2 秒以内（调试构建）。

#### 真机实测（2027-01-02，Windows，嘉立创 EDA 专业版 `4.1.148.7025a4ca`，半离线，真实 WASM 插件 `NEXTEDA_TEST_WASM`）

下面前两条先由作者在 `ba040785` 上跑过（用时是那次的），审查改完规划器后又在 `c06702f8` 上各跑一遍，都通过（两条共 865 s）；第三条是审查时加的。模块（`block_symbol`）没在真机上试过：`lib_Cbb.search` 一个复用模块都没找到，要先在库里建一个才放得出来。

仅在临时新建的空白工程副本（`NEXTEDA_EDA_SEED`）上顺序运行（`--test-threads=1`），测试前后均确认用户窗口不受影响、无残留 CLI 会话，原空白工程逐字节不变：

- `removing_and_disconnecting_work_on_all_wire_shapes`：**通过**（238.8 s）：8 颗电阻覆盖 3 脚直连线 `BUS_A`（删 `R3` 局部截断重画保 `R1.2`/`R2.2`）、T 形接点 `T_NET`（断 `R6.1` 保 `R4.2`/`R5.1`）、电源符号 `+3V3`（断 `R4.1` 删悬空 `netflag` 保 `R1.1`）与端口符号 `PORT_A`（断 `R7.1` 经 `SCH_SourcePrimitiveComponent.remove` 删悬空 `netport` 保 `R8.1`）；规划 `removes.parts=["R3"]`、`removes.symbols=3`，执行回读 `verified`（`jlceda_plan_schematic` 23.2 s、`jlceda_apply_schematic` 49.6 s）。
- `testcase_5_shared_cc_resistor_is_fixed_in_place`：**通过**（307.9 s）：在用例 1 临时副本上注入用例 5 共用 CC 电阻故障（省略 `R2`，将 `J1.CC2`、`D1.D2-` 并入 `CC1`，150.9 s），导出后 `review-schematic`（`--mode standard`）准确报出 `R061`；单次 `jlceda_apply_schematic` 原地断开 `J1.CC2`/`D1.D2-`、补放 `R2` 并连回 `CC2`/`GND` 返回 `verified`（66.0 s）；回读网表与 `testcases/01-mcu-sht40-board/schematic.json` 完全一致，其余 24 颗器件坐标与料号丝毫未动；重跑 `review-schematic`（`--mode standard`）后 `R061`、`R048` 均归零。
- `pins_keep_their_nets_when_a_page_drawn_by_hand_is_cut`：**通过**（377.0 s）：用画布接口造一张手画的图，再一次断 `R2.1`、删 `R4` 和双单元运放 `U1`、画一根新线接到旧线中间。地符号直接压在 `R1.2` 上，线剪掉后补了 `GND` 标签、符号删掉；`R4.1` 顶着 `R3.2`，删掉 `R4` 后 `R3.2` 还在 `TOUCH`；`U1` 两半一起删掉；新线和旧线并成一个图元，没被误报；断 `R8.2` 时因线另一头是短接符而拒绝。其余网络不变，返回 `verified`（87.6 s）。
- 对照：同一张图上只删 `R1.2` 到 `R2.1` 的线，地符号留在原处，导出的网表里 `GND` 整个没了。原来的规划器以为 `R1.2` 还连着，就不会补标签。

#### 未做

- 移动已有器件不在本次范围内。
- 一个多单元器件的单元分在几页时，只删得掉这一页上的单元，结果里会写明别的页上还有哪些脚。

### 实现记录：按编号读元件库 `jlceda_read_parts`（#372、#369）

选型检查的料号、引脚两关要对照元件库读回，之前这份 JSON 靠模型从别处抄，插件核不出真假。现在由这个工具读回并写成文件。

- **做法**：新模板 `parts.js`，能力域 `part_read`（和 `part_search` 分开，一边签名变了不连累另一边）。`lib_Device.getByLcscIds` 取厂家、型号、封装和手册链接，只认 `Supplier Part` 和编号一致的那一条；`lib_Symbol.get` 加 `getGeometry` 取引脚。和查料一样跑无头会话、不开工程。一次最多 20 个编号。
- **输出**：返回每颗的读回结果，并把 `{<编号>:{manufacturer,mpn,package,pins}}` 写成运行目录里的 `library.json`。库里没给的字段不写；查不到的编号记 `error`、不进文件；多单元符号和没有符号的记 `pinsError`。文件不覆盖。
- **实测**（4.1.128.eafc08c8，半离线，冷启动）：用例 1 的 5 个编号加 1 个不存在的 `C7`，一次调用 54.6 s（含起编辑器和等库加载）。`C125795` 的库条目没有厂家和手册链接；`C165948` 读出 16 个引脚（`A1B12` 这类合并脚号和 4 个同号类的 `EH`）。结果存成 `testcases/01-mcu-sht40-board/fixtures/library-readback.json`。
- **没做**：按完整型号读回仍是先 `jlceda_search_parts` 找到编号再读；多单元符号的引脚读不出。

### 实现记录：先按编号和完整型号查料（#369，2026-12-25）

原来只有模糊搜索，每个词最多 10 条，AMS1117-3.3、SS34、AO3400A 这三种最常用的料排不进去，模型只能从不相干的结果里挑。

**调研**（4.1.128.eafc08c8，无头会话，不开工程）

| 接口 | 实测 |
| --- | --- |
| `LIB_Device.getByLcscIds` 按编号 | 准。但返回条数不超过问的编号个数，而一个编号可能有几条记录：问 `C15127`、`C20917`，回来两条都是 `C15127`，`C20917` 悄悄没了 |
| 同上，只问 `C15127` | 只回一条没有型号的旧记录 `AO3401A_P`，正在用的 `AO3401A` 回不来 |
| `LIB_Device.search` 用完整型号 | 能找到，但位置靠后：C6186 在第 21 条，C20917 在第 22 条，C8678 在第 48 条 |
| 同上，型号后面加封装或厂家 | 更差：`SS34 SMA`、`AMS1117-3.3 SOT-223` 前 20 条都没有型号一致的 |
| `searchByProperties`、`batchSearchDevices` | 仍然不能用：前者按型号返回 0 条或不相干的，后者报错 |

**做法**

- `library.js`：按编号查时多带一批不存在的编号，回来的条数少于问的个数，才算全部回来了。同一编号有几条记录时取有型号的那条。`jlceda_read_parts`、放器件（`resolve.js`、`edit.js`）、查料共用这一份，原来都会漏。
- 官方说明里，请求失败也返回空列表。所以每次多问一个一定有的 `C25744`，连它都没有就报错，不当成「库里没有」。
- `search.js`：查询是编号就按编号查（立创编号不以 0 开头，`C0402` 按关键词查）；其余整页搜索，每页 100 条，最多 3 页，找到型号一致的就停。含空格的不会是型号，只看第一页。
- `search.rs` 判断结果属于哪一种，写在 `match` 里：

| `match` | 意思 |
| --- | --- |
| `lcsc` | 就是这个编号的料 |
| `exact` | 型号完全一致（不分大小写），各厂家的都列 |
| `similar` | 没有一致的，这些只是相近，不能顶替 |
| `none` | 库里没有符合的 |

- 查询可以写成 `{ "query": "SS34", "package": "SMA" }`。封装按名字的字母段和数字段比：`SOT23` 能对上 `SOT-23-3L`，`SMA` 对不上 `SMAF`。库里没写封装的保留。
- 去掉的不悄悄丢，`dropped` 写明各去掉几条：社区伪编号、没有立创编号的、封装不符的（列出最多 5 种封装名）。没列完的写在 `notListed`，库里没翻完的写 `moreInLibrary`。
- 嘉立创基础库的排前面；相近的里面，型号以查询词开头的排前面；其余按编辑器的顺序。
- 每条只留编号、型号、厂家、封装、是否基础库、一句说明（最多 100 字）。引脚、手册链接、封装按编号用 `jlceda_read_parts` 取。

**前后对照**（4.1.128.eafc08c8，同一台机器，经 MCP 子进程；10 个常见需求，目标料事先选定、编号和型号都先用 `jlceda_read_parts` 读回核对；`limit` 为 10，改前是 `main`（`946b90ef`）的查料代码；样本小，只说明方向）

| 目标（编号） | 查询 | 改前名次 | 改前字符 | 改后名次 | `match` | 改后字符 |
| --- | --- | --- | --- | --- | --- | --- |
| AMS1117-3.3（C6186） | 3.3V LDO SOT-223 | 无 | 5448 | 无 | similar | 2248 |
|  | AMS1117-3.3 | 无 | 5291 | 1 | exact | 2221 |
| SS34（C8678） | 40V 3A 肖特基二极管 SMA | 无 | 5497 | 无 | similar | 1937 |
|  | SS34 | 无 | 5640 | 1 | exact | 2089 |
| AO3400A（C20917） | N沟道MOS管 30V SOT-23 | 无 | 796 | 无 | similar | 413 |
|  | AO3400A | 无 | 5717 | 1 | exact | 2401 |
| AO3401A（C15127） | P沟道MOS管 30V SOT-23 | 无 | 796 | 无 | similar | 413 |
|  | AO3401A | 3 | 5840 | 1 | exact | 2529 |
| ESP32-C3-WROOM-02-N4（C2934560） | ESP32-C3 模组 4MB | 1 | 1372 | 1 | similar | 578 |
|  | ESP32-C3-WROOM-02-N4 | 1 | 1341 | 1 | exact | 504 |
| SHT40-AD1B-R2（C2909890） | 温湿度传感器 I2C DFN | 无 | 5226 | 无 | similar | 1890 |
|  | SHT40-AD1B-R2 | 1 | 792 | 1 | exact | 455 |
| TYPE-C-31-M-12（C165948） | Type-C 母座 16P | 无 | 4500 | 无 | similar | 2434 |
|  | TYPE-C-31-M-12 | 1 | 2991 | 1 | exact | 452 |
| TPD4E05U06DQAR（C125795） | USB ESD 保护阵列 4路 | 无 | 234 | 无 | none | 249 |
|  | TPD4E05U06DQAR | 2 | 6263 | 2 | exact | 1739 |
| 0402WGF1002TCE（C25744） | 10k 0402 电阻 1% | 无 | 5962 | 无 | similar | 2254 |
|  | 0402WGF1002TCE | 1 | 754 | 1 | exact | 440 |
| CL05B104KO5NNNC（C1525） | 100nF 0402 电容 | 无 | 5472 | 1 | similar | 2018 |
|  | CL05B104KO5NNNC | 1 | 737 | 1 | exact | 415 |

| 10 个需求合计 | 改前 | 改后 |
| --- | --- | --- |
| 关键词：目标料在前 10 条 / 排第一 | 1 / 1 | 2 / 2 |
| 完整型号：目标料在前 10 条 / 排第一 | 7 / 5 | 10 / 9 |
| 关键词返回字符数 | 35303 | 14434 |
| 完整型号返回字符数 | 35366 | 13245 |
| 按立创编号查（改前不能按编号直查） | — | 10 / 10，每条 332–458 字符 |
| 一次调用 1 个词（含起、关编辑器会话） | 15–26 s | 19–29 s |
| 一次调用 10 个词 | 20 s | 22–25 s |

耗时两边差别主要是机器当时的负载：时间几乎全花在起编辑器会话上，改后的脚本要多读几页（每页 100 条），10 个词一批时慢 1–5 s。

- 按完整型号查，10 个目标料都列出来了，9 个在第 1 条（`TPD4E05U06DQAR` 有别家的同型号排在前面）。按关键词查仍然很差，所以工具说明写明先编号、再完整型号、最后才用关键词，并且编号不能凭记忆报。
- 另外按编号读回 20 种常用料，全部对上型号，包括原来会漏的 `C15127`、`C20917`、`C8678`、`C6186`，一次 2.7 s。
- 2026-12-26 审查实测（`4.1.128.eafc08c8`，无头会话）：`getByLcscIds` 内部按 100 个编号分块、每块各自截断。单次问 100 个真实编号加 111 个占位（共 211 个）时，因 `C15127` 有 2 条记录，首块 100 个编号被截成 100 条悄悄漏掉 `C125795`（100 < 211 未察觉）；100 个占位后跟 5 个真实编号也只回 5 条漏掉 `C20917`。改由 `library.js` 分批（每批最多 40 个编号、单次请求总长 ≤ 100、满额折半、每批只取本批编号防 `C25744` 重复）后，同一组 100 个真实编号分 3 批（40+40+20，ask 长度 90/91/51）共 306 ms，回 101/101 条、100/100 颗全部唯一解析。

**测试**：`search.rs` 8 项，模板 2 项，跨进程 1 项，真机 1 项（`live_mcp_searches_the_part_library`：9 个查询，加上表 10 个需求的完整型号）。变异 39 处，首轮漏 3 处，补了测试后全部抓到。

**没做**：没有库存和价格；封装只比名字，不认识 `SOP-8` 和 `SOIC-8` 这类同封装的不同叫法，去掉的名字会列出来。

### 实现记录：画成几个单元的器件（2026-12-24）

双运放 LM358 的两半各画一个符号，位号都是 `U4`。原来的读板按位号判重，碰到就报 `missing or duplicate designator`，读板、改图、导出全部用不了。真机复现过。

编辑器接口的行为见 [`PITFALLS/eda.md`](PITFALLS/eda.md)「多单元符号的引脚接口给的是整个符号的脚」。做法：

- `schematic()` 把同位号、同符号、子部件名各不相同的几个符号合成一个器件：`id`、位置、料号取编号最小的那一半，`pins` 是全部引脚，坐标取它所在那一半的，`units` 列出每一半的 `id`、位置、子部件名、料号和引脚号。只画一个符号的器件没有 `units`，其余和以前一样。
- 同位号但符号不同，或两个符号是同一个子部件，仍然拒绝，错误里写明位号。
- 只放了一半的器件，只列放了的那一半的脚。以前会把没放的那几个脚也列出来，坐标还和别的脚重合。
- 画图时每一半的外框都要避开；不连接标到引脚所在的那一半；属性每一半都写，回读也逐一核对。
- 语义差异里第二半的变化写成 `LM358AWPT.2 x` 这样的字段。

真机（`4.1.128.eafc08c8`，隐藏运行，用例 1 的临时副本里加了一颗 LM358，经真宿主）：读板通过，8 个脚的坐标和画布一致；更新到 PCB 后 `U4` 进板，导出五份文件通过，BOM 里 `U4` 只占一行。一次 `jlceda_apply_schematic` 里把第二半的 6、7 脚连成 `BUF`，把第一半的 1 脚标成不连接，再写一条属性，结果 `verified`（172.2 s），再读板 `BUF` 正好是 `U4.6`、`U4.7`。

顺带改了一处说法：静态接口比对没做完（例如机器太忙超时）时，原来的错误开头是「has breaking API drift」，桌面端按这句判成版本不兼容。现在写 `could not compare the API of CLI …, so nothing was run; try again`。

没做：放置多单元的新器件；同一个引脚号画在几个单元上（例如每个单元都画电源脚）按一个引脚算，这种符号没有真机样例，未验证。

## 自检要多久（#376，2026-12-25，旧程序，Windows，4.1.128，单图页种子）

三次六项全过，中位 376 秒，那时机器忙：版本与接口比对 45 秒，读元件库约 27 秒，读板 64 秒，DRC 31 秒，导出原理图 32 秒，改图并重开回读 168 秒。现在每一项单独开会话，会慢一些，没有量过。

每次调用都要认版本、问 `doctor`、问 `mode query`，每个进程约 2 秒，三个同时起；先后起要 8.8 秒，同时起 4.4 秒（中位）。`mode query` 会顺带拉起没在跑的本地服务，旁边那个 `doctor` 可能看得太早：它说没连上时再按顺序问一遍。

### 实现记录：官方 CLI 改坏大段文字（2026-12-25）

一次查 10 个关键词时报「没有回答 "肖特基二极管 SMA"」，单独查又正常。原因是回答很大时，官方 CLI 会改掉个别字，不报错。

**最小复现**（4.1.128.eafc08c8，无头会话，不开工程）

```js
// lceda-pro invoke --session <ID> --code-file big.js > out.json
return Array.from({length: 4000}, (_, i) => i + "阻".repeat(17));
```

- 回答应为 230940 字节。实际少了两个「阻」：第 2278 行那个在第 131065 字节，另一个在第 196602 字节。
- 坏处的原始字节：`e9 98 bb ef bf bd ef bf bd e9 98 bb`，应为 `e9 98 bb e9 98 bb e9 98 bb`（只截了坏字前后）。退出码 0，标准错误为空，跑 3 次坏的位置相同。

**是谁改坏的**

- 是官方程序。让 CLI 把标准输出直接写进文件，不经过我们的读取代码，文件里已经是 `ef bf bd`。我们读的时候是整份读完再按 UTF-8 严格解码，拆断的字符会报错，不会变成 U+FFFD。
- 坏的位置每隔 65536 字节一处，和「每 64 KB 一块、各块单独解码，落在分界上的字被拆成两半」一致。按这个规律预先算出位置再实测，换 3 种字符（2、3、4 字节）、4 种偏移，12 组全部对上。落在 CLI 里还是编辑器那一端没有分清，两端都是官方程序。

**两个方向都坏**

| 方向 | 大小 | 坏掉的 |
| --- | --- | --- |
| 回答 | 51–71 KB | 没坏（分界上正好没有字） |
| 回答 | 231 KB | 2 个字 |
| 回答 | 463 KB | 4 个字 |
| 代码文件（含参数） | 54 KB | 没坏 |
| 代码文件（含参数） | 219 KB | 收到 3–8 个 U+FFFD |
| 代码文件（含参数） | 661 KB | 收到 12–17 个 U+FFFD |

代码文件那边更严重：一次画很多器件、带中文属性时，坏字会直接写进图里。

**做法**

- 参数写进代码文件时，ASCII 以外的字都写成 `\uXXXX`；模板本身只准用 ASCII，有测试拦着。
- 脚本的回答由 `answer.js` 转成只含 ASCII 的 JSON 文本，`invoke` 再解析一次。
- 回答里还出现 ASCII 以外的字，说明路上被改过，整份不用，报 `the official CLI damaged it at byte …`。写操作遇到这种情况按「结果未知」处理，重开核对。
- 代码文件的上限仍是 1 MiB，但一个中文字现在占 6 字节，原来占 3 字节，全是中文的参数能放的字数减半。

**修后实测**：同一份 4000 行，发进去再原样要回来，5 组（「阻」3 种偏移，「😀」「é」各 1 种，每组 163–299 KB）一字不差（`live_large_texts_arrive_whole_in_both_directions`）。每次调用 2–3 s，改前改后没有可见差别。

**没做**：没有向官方报告这个问题，要用户同意。`doc api` 等其他命令的输出没有处理：`doc api` 有 75 KB，这次没看到坏字；比对接口签名只用英文名字。

### 实现记录：回答超过 8 MiB 时分段取（#446，2026-12-25）

官方四层参考板（294 个器件）的 `jlceda_render_visuals` 在 `main` 上报 `RESULT_TOO_LARGE`：原理图 SVG、PNG 和 PCB PDF 共 6,487,675 字节，base64 后 8,650,236 字节，编辑器要一次交回。

**上限实测**（4.1.128.eafc08c8，无头会话，不开工程）：

| 回答 | 结果 |
| --- | --- |
| 8,388,000 个 `a` | 收到，8,388,053 字节 |
| 8,388,700 个 `a` | `RESULT_TOO_LARGE: result exceeds 8388608 bytes`，退出码 1 |
| 4,194,304 个 `a` 加 2,200,000 个 `"`（共 639 万字） | 同上：引号转义后占 2 字节，按 JSON 文本算超了 |

**做法**

- `answer.js` 转成 ASCII 后的回答不超过 400 万字就照旧直接交回；更长的存进编辑器的 `globalThis.__NEXTEDA_LEFT__[key]`，只交回 `{key, length}`。400 万字最坏全是引号，转义后 800 万字节，加两端引号仍在 8 MiB 以内；编译期断言守着这条关系，单测守着 `answer.js` 和 `session.rs` 用同一个数。
- `session.rs` 的 `fetch_left` 每次 `invoke` 取 400 万字，核对每段的长度，最后一段的脚本顺带删掉存着的回答。拼好后和普通回答一样整份查有没有被改过的字再解析。
- 取到一半失败，存着的回答留到这个会话关掉；经宿主时每次调用结束就关会话。

**实测**

- `live_mcp_renders_a_project`（四层板的宿主式临时副本，经 MCP 子进程）：通过，91.5 s，三个文件都写进运行目录，源工程逐字节未变。
- `live_long_answers_come_whole_in_pieces`：1400 万字的回答分 4 段取回，一字不差；有两段的分界正好切在转义的引号和转义的汉字中间。

**测试**：`parts_read_by_number_leave_the_library_file_the_selection_check_takes`（mock：按 `0..4000000`、`4000000..末尾` 两段取回，只在最后一段删，少一个字整份拒绝）、`answer.js` 的阈值两侧（`single_units.cjs`）、`the_editor_keeps_an_answer_one_piece_cannot_carry`。变异对照 8 处（不取、从不删、每段都删、不核长度、每段少取一字、改 `PIECE`、改 `answer.js` 的阈值、存错地方），全部有测试失败。

## 编辑器脚本能不能关起来（#358，2026-12-25 调研）

`jlceda_run_script` 仍不开放。结论：**关编辑器不可行，要关的是脚本**。

问题不变：脚本在编辑器里能读写工程以外的文件、能联网，在脚本里屏蔽接口可以绕过（#358 的实测表）。项目里已有两套系统级隔离，逐个看能不能用：插件用的 AppContainer（#447），命令护栏用的受限令牌（[命令护栏](命令护栏.md)）。

### 编辑器是怎么跑的（4.1.128.eafc08c8，读 `resources/app/app.js` 加看进程）

- CLI 只是客户端。真正跑脚本的是一个后台主进程 `lceda-pro.exe --no-sandbox --owner`，全用户共用一个，用户自己打开的编辑器窗口也在里面。
- 主进程由 CLI 经 WMI（`Win32_Process.Create`）拉起，父进程是 `WmiPrvSE.exe`。所以**给 CLI 套容器、受限令牌或作业对象，都管不到它**。
- 它启动时关掉了 Chromium 自己的沙箱（`--no-sandbox`）。
- 数据位置写死：`文档\LCEDA-Pro`（工程、元件库、设置）和 `%LOCALAPPDATA%\LCEDA-Pro`。命令行上的 `--userData` 只在过滤参数时出现，主进程不读它的值，**开不出第二个独立的编辑器**。

### 绕过 CLI，直接在 AppContainer 里起主进程（实测）

把安装目录复制到 `D:\` 下的临时目录，只给容器读这个副本，没有碰用户的数据和正在运行的编辑器：

| 试了什么 | 容器外 | 容器里 |
|---|---|---|
| 读副本里的程序文件 | 可以 | 可以 |
| 解析真实路径（`fs.realpathSync`） | 可以 | 拒绝：读不了盘符根目录 `D:\` 的属性，`C:\`、`E:\` 也一样 |
| 建命名管道（CLI 靠它和主进程通信） | 可以 | 失败（`EADDRINUSE`） |
| 起主进程 `--owner` | 没有试，会动用户的数据 | 约 2 秒后退出，`Unable to find a valid app` |

退出的原因推断是真实路径解析被拒，没有改盘符根目录的权限去证实。就算这一关过了，还有两关：管道建不了，用户的 `文档\LCEDA-Pro` 必须整个放开给它，那正是要保护的东西。

### 几种做法

| 做法 | 结论 |
|---|---|
| 给 CLI 套 AppContainer 或受限令牌 | 没用，脚本不在它的进程里跑 |
| 编辑器主进程进 AppContainer | 不可行，见上表 |
| 编辑器主进程用受限令牌 | 不合适（没有实测）。它的思路是「大多能碰，少数几处不能」，而脚本要的是「默认什么都不能碰」；它也不管联网。而且要先关掉用户正开着的编辑器 |
| 另建一个 Windows 账户跑编辑器 | 能隔开数据目录。但建账户、按账户限制联网都要管理员，`D:\` 这类盘默认所有登录用户都能读写，还要另外登录和激活嘉立创。没有实测 |
| 虚拟机、Windows Sandbox | 家庭版没有 Hyper-V 和 Sandbox，不能当默认方案 |
| **脚本不进编辑器**：在插件用的容器里跑，`eda.*` 每次调用由宿主核对后代为执行 | **建议**，见下 |

### 建议的做法（方案，没有动手）

1. 模型写的脚本在一次性的 AppContainer 里用 Node 跑：读不到文件、联不了网、起不了程序，这些 #447 已经实测过。
2. 脚本里的 `eda` 是个代理对象，每次调用变成一条消息（类名、方法名、参数）发给宿主。
3. 宿主按名单放行：画图、布线、查询、DRC 这些类可以；`sys_FileSystem`、`sys_ClientUrl` 和其他能碰文件、网络、别的工程的一律不给。名单只写允许的，新出的接口默认不给。参数只能是数据，不能是函数或代码。
4. 放行的调用由我们自己的固定代码在编辑器里执行，绑定当前工作副本。

动手前要先弄清三件事：

- **速度**。现在每次 `invoke` 大约 1 秒，一次一条不能用。要在编辑器里留一段常驻的固定代码收发消息，或者攒一批一起发；两种都没有实测。
- **返回的对象**。`eda` 返回的图元带方法，跨进程只能传编号，要核对常用的类能不能这样用。
- **名单里的接口有没有参数能间接碰文件**，例如导出路径，要逐个核对。

在这之前，批量修改继续用已有的、逐项核对过的工具。#358 的四条验收都还没有做到。

## 3D OBJ+MTL 导出（#448，2026-12-27）

- 新增 MCP 工具 `jlceda_export_3d`（能力域 `export_3d` 独立门控，调用官方 BETA 接口 `PCB_ManufactureData.get3DFile("board", "obj", ["Component Model", "Via", "Silkscreen", "Wire In Signal Layer"], "Outfit", true)`）；仅支持 `format: "obj"`（STEP 等格式在开会话前即拒绝），超 4 MB 载荷走现有 `answer.js` 分段回传，落盘前校验 ZIP 防穿越、64 MiB 解压上限与 OBJ/MTL 结构，输出 `board.obj` 与可选 `board.mtl` 到宿主 `runDir` 下的 `nexteda-3d-*` 目录。OBJ 里的 `mtllib` 行统一写成 `mtllib board.mtl`（没有材质文件时去掉），其余字节不动，这样用别的软件打开也找得到材质。
- Windows 国内版 `4.1.128.eafc08c8`（半离线）无头实测（隔离临时工作副本，跑后 `OPEN_SESSIONS=0`）：
  - 双电阻夹具 `nexteda-6Cao3R6GWP3hr1Zy`：耗时 11.6 s，`board.obj` 321,233 B（3,207 面）、`board.mtl` 585 B（7 种材质）。
  - 25 器件用例 1 完整板（空白种子副本套用 `schematic.json` + `case1-layout.json`）：耗时 20.1 s，`board.obj` 3,479,857 B（36,191 面）、`board.mtl` 2,527 B（31 种材质）；坐标系为 mm（X 0.01..51.96、Y 0.01..30.47、Z -1.75..3.25，`+Z` 为顶面高度），含 `mtllib board.mtl`。
  - 实板在 `plugins/view-3d`（#563 沙箱 CSP iframe，Intel UHD Graphics 集显 ANGLE D3D11）首帧渲染 114.2 ms、60 帧轨道均帧 5.96 ms（167.7 FPS）、外网请求 0，点击准确拾取 `U1`、`J1`。BETA 接口行为随编辑器版本变化风险以独立 `export_3d` 能力域隔离。

## 走通用例 1 的三件事：新建工程、多页原理图、移动器件（方案，2027-01-02）

> 用户 2027-01-02：「先走通用例 1　先做新建工程、多页原理图、移动器件，界面往后放」；看过方案后：「照方案做」。

三件各开 PR，按这个顺序做。都只改嘉立创插件，宿主和桌面端不动。下面的实测都是 `4.1.148.7025a4ca`、半离线、无头会话、自建的临时工程。

### 一、新建工程

**现在**：没有工具能新建。真机测试的空白工程也是从夹具复制的，用户得先自己在嘉立创里建好。

**候选**

| 做法 | 实测或依据 | 结论 |
|---|---|---|
| 官方 `dmt_Project.createProject` | 工程建在编辑器自己的工程目录里，插件只拿得到工作副本，读不到；还会在用户的工程列表里留下东西 | 不用 |
| 仓库里放一份空白工程，复制后改名 | 里面的 ID 每份都一样，两个工程会撞；改 ID 等于重写一遍 | 不用 |
| **照官方的文件夹格式写出空白工程，再让编辑器打开核对** | `.eprj3` 是官方公开的文本格式，工程里自带说明，`lceda-pro doc format` 也能查。空白工程 5 个文件约 2.7 KB。中文名、带空格的名字、一页、两页（第二页叫「电源」）都能打开，读回的原理图、图页、PCB 和编辑器自己建的一致，每次 11 到 16 秒 | **采用** |

和[「写入走官方编辑器接口，不手写 `.eprj3`」](#决定写入走官方编辑器接口不手写-eprj32026-12-22)不冲突：那条管的是画图。这里只写没有任何图元的空壳，之后画图仍走编辑器接口。

**做法**：新工具 `jlceda_create_project`，参数是放工程的文件夹、工程名、图页名（不写就一页 `P1`）。

- 写文件，再开隐藏会话打开，读回名字、图页、PCB，和要求的一样才算成功，否则一个文件都不留。
- 文件夹里已经有工程、或同名文件已存在时拒绝，不覆盖。
- 工程名去掉 Windows 不允许的字符会改变用户的意思，所以直接拒绝，说明哪个字符不行。
- 在工作副本里建，用户同意后才写进项目，和别的改动一样走确认卡。卡上写「新建嘉立创工程：名字，几页」。
- ID 用随机数生成；`owner_uuid` 这类用户字段留空，不写入任何账号信息。

### 二、多页原理图

**现在**：画原理图能指定画哪一页，审图导出能逐页读。其余 8 个工具遇到两页就拒绝：读板、检查、出生产文件、出图、飞线、画 PCB、改位号属性、导出 3D。原因是 `common.js` 的 `schematic()` 只读当前页的器件和导线，网表却是整张原理图的，对不上。

**实测**（用例 1 的副本加一页，第二页放 1 个电阻）

| 接口 | 停在第一页时 | 停在第二页时 |
|---|---|---|
| `sch_PrimitiveComponent.getAll("part")` | 25 | 1 |
| `sch_PrimitiveComponent.getAll("part", true)` | 26 | 26 |
| `sch_PrimitiveWire.getAll()`（没有「全部页」的参数） | 75 | 0 |
| `sch_SourcePrimitiveComponent.get`，写第二页的页名 | 读得到 | 读得到 |

换一页 0.8 到 2.3 秒。网表、BOM、ERC 官方说明是整张原理图的；导入 PCB 同样按原理图来。

**做法**

- `schematic()` 改成逐页打开，读完器件和导线合在一起，每个器件注明在哪一页。这些工具读的都是整张图，**不加 `page` 参数**：只查一页会漏，出生产文件更不能只出一页。
- 一个器件的几个单元画在不同页，仍合成一个。两个不同的器件用了同一个位号，报出来并写明各在哪页。
- 改位号、属性时，先找到器件在哪页再改。用 `connect`、`place` 直接连线的旧夹具写法只在单页上用，多页时说明要用画原理图的工具。
- 出图：多页时官方给的 SVG 是一个 ZIP，成员名带页名、次序和页次序一致（12 页的工程上量过，见「给审图导出整张原理图」），按页拆开。PNG 先试能不能逐页导，不能就只交 SVG，并说明。
- 画原理图加 `newPage`：页不存在就先建再画。编辑器的 `modifySchematicPageName` 实测返回 `false`，没改成，所以新页用它给的名字（`P2`、`P3`）；新建工程时图页名可以任意起。
- 工程里有好几块板时，仍按现在的规矩，要说明是哪一块。

### 三、移动器件

**现在**：不能动已经画好的器件。

**实测**：把用例 1 的 R3 挪 20 格，器件过去了，导线一条没动，R3 的两个脚从 `+3V3` 和 `EN` 上掉了下来。接口文档里没有「带着线移动」的接口。

**不能用「删掉再重放」**：唯一 ID 会变，PCB 上已经摆好的位置和走线就对不上了。

**做法**：给 `jlceda_plan_schematic`、`jlceda_apply_schematic` 加 `move`：位号、新坐标，可带旋转、镜像。依赖 [#672](https://github.com/Gred666/NextEDA/pull/672) 的逐段删线，等它合了再开工。

1. 剪掉这个器件脚上的线，以及只属于它的电源、地符号（用 #672 的规划）。
2. 挪器件，图元 ID、唯一 ID、属性都不变。
3. 每个脚接回原来的网络。有名字的网络放网名标签或电源符号；没名字的从新位置画线接回断口。会碰到别的线、压到别的器件、或接不回去的，整次拒绝并说明是哪个脚。
4. 关窗重开核对：网表逐脚相同，没点名的器件和导线不变，PCB 的摆放和走线不变。

原理图会变得更靠网名标签、少一些直连线，这是代价。要好看的走线，仍由模型用 `wires` 指定怎么画。

### 验收

| | 要看到什么 |
|---|---|
| 新建 | 空文件夹里说一句话就有工程，在嘉立创里打得开；接着画完用例 1、布线、出生产文件 |
| 多页 | 用例 1 拆成两页（主控一页、电源和接口一页），网表和单页的逐脚相同；读板、检查、生产文件、出图、审图都跑通，生产文件和单页的逐项相同 |
| 移动 | 用例 1 上挪电阻、电容、芯片、带电源符号的件、旋转的件，网表和 PCB 都不变；接不回去的例子要被拒绝 |
| 都要 | 假命令行测试加真机测试（加进 `scripts/live-jlceda.mjs`），把实现改坏测试要变红；单页工程的结果和用时不变差 |

### 不做

- 界面上的「新建工程」按钮：用户说界面往后放，先由助手来建。
- 给已有图页改名、删图页、挪动图页顺序。
- 移动后自动整理全图。

### 还没验的

- 旋转、镜像后引脚坐标怎么变；几个单元的器件怎么挪；挪完重新导入 PCB 时编辑器报不报差异。
- 页数多时要多久。审图导出以前读过一份十二页的图，用了 65.7 秒；换成新的读法要重新量。
- 多页时 PNG 怎么给。
- 在线模式下新建的工程，登录后归属怎么显示。
