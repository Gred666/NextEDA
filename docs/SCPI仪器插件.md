# SCPI 仪器插件（`nexteda.dev-scpi`，#297、#516）

**真机未验证**：手上没有仪器，四份档案（电源、万用表、两款示波器）的状态都是 `simulated`，只对着本机 TCP 模拟端测过。用户 2026-12-22 决定：「目前手上没有仪器，这个插件以后再实测，先做好」。

## 调研（2026-12-25，按 #359 先看现成项目）

| 项目 | 许可证 | 状态 | 上限 | 写后回读 | 结论 |
|---|---|---|---|---|---|
| colingimenez/SCPI_MCP | MIT | Python，3 星，2026-08-30 有提交 | 无 | 无 | 模型直接发 SCPI 字符串，和“只发档案里的命令”相反 |
| prototypeforge/hardware-mcp、slawekmarczak/hardware-mcp | MIT | Rust，alpha，2026-12-20 建 | 有策略文件和确认 | 未见 | 留有原始命令透传；太新 |
| K-Dense-AI/lab-instrument-mcps | Apache-2.0 | Python，45 星，2026-09-26 有提交 | 有，带模拟端和“模拟/真机验证过”状态 | 部分 | 最成熟；要带 Python 运行时，确认在插件自己这一层 |
| timothybrown/beamfind | Apache-2.0 | Python | 有 | 未见 | 确认靠 Claude Code 的授权弹窗，换客户端就没了；提醒万用表电阻、电流档会影响电路 |

决定自研一个小的 Rust 驱动：上限和确认按 #296 由宿主做，插件只要发固定命令、读回、出错关输出；现成项目都要多带一个 Python 运行时，且没有一个能从宿主拿批准过的值。借用了两个做法：档案带验证状态（K-Dense），万用表默认只读电压（beamfind 的提醒）。没有拷贝它们的代码。

## 示波器波形采集调研（#516，2026-12-25）

对照官方编程指南 PDF（经用户同意下载至临时目录查阅，原件未入库）与 `pymeasure`（MIT）、`microsoft/Qcodes`（MIT）、`libsigrok`（GPL-3.0 仅读协议）及 EEVblog 社区实测：

| 机型系列 | 原始套接字端口 | 核心取波命令 | 数据格式与前导头 | 缩放公式 | 单次上限与耗时特性 |
|---|---|---|---|---|---|
| **Rigol DS1000Z / MSO1000Z**（8-bit） | TCP 5555 | `:WAVeform:SOURce` / `MODE` / `FORMat` / `PREamble?` / `STARt` / `STOP` / `DATA?` | IEEE 488.2 `#9XXXXXXXXX<bytes>`（`<len>` 为字节数）；`BYTE` 8-bit、`WORD` 16-bit（低 8 位有效）；10 段 CSV 前导头 | `V = (raw - yorigin - yreference) * yincrement`，`t = xorigin + (i - xreference) * xincrement`（`yorigin`/`yreference` 均为 ADC 计数） | `NORMal` 1,200 点；`RAW` 单批上限 `BYTE` 250,000 点 / `WORD` 125,000 点 / `ASCii` 15,625 点（手册 p. 2-219）。百兆网口单批 250 kB 级二进制传输约数十至百毫秒级（未在真机实测） |
| **Rigol DHO800 / DHO900**（12-bit） | TCP 5555 | 同上（新增 `:WAVeform:POINts`，触发边沿节点为 `:TRIGger:EDGE:*`） | 同上；`WORD` 返回 16-bit 小端（承载 12-bit 分辨率）；10 段 CSV 前导头 | 同上：`V = (raw - yorigin - yreference) * yincrement`（手册 p. 404） | `NORMal` 1,000 点（10 水平格 × 100 点/格）；`RAW` 按 `:WAV:STAR`/`:WAV:STOP` 分批，保守沿用 250k `BYTE` / 125k `WORD` 分批上限 |
| **Keysight InfiniiVision** | TCP 5025 | `:WAVeform:SOURce` / `FORMat` / `PREamble?` / `DATA?` | IEEE 488.2 `#<N><len><bytes>`；10 段 CSV 前导头 | **`V = (raw - yreference) * yincrement + yorigin`**（`yorigin` 单位为 **伏特**，非 ADC 计数） | 官方 PDF（`9018-06893.pdf` / `9018-06976.pdf`）下载返回 `403 Forbidden`（与 #493 一致），本次未入档案 |
| **Siglent SDS1000X-E / SDS2000X** | TCP 5025 | 老一代：`C1:VDIV?`、`C1:OFST?`、`C1:WF? DAT2`；新一代 HD 转 `:WAVeform:*` | 老一代为 LeCroy 风格前缀 `DAT2,#9...` + **有符号 `int8`** | 老一代 `V = (int8 / 25.0) * vdiv - offset` | 与 Rigol/Keysight 命令和符号编码均不同，未合入本批档案 |

**社区与开源驱动主要踩坑**（详见 [docs/PITFALLS/instruments.md](PITFALLS/instruments.md)）：
- `RAW` 深存储波形只能在 `STOP` 状态读取（须 `:SINGle` 后轮询 `:TRIGger:STATus?` 至 `STOP`）；DS1000Z 运行态慢时基会返回短块。
- 不同固件版本在 `#9...<bytes>` 后可能带 `\n`/`\r\n` 也可能完全省略；读块后不能死等 3 秒换行，也不能把 `\n` 留在缓冲里污染下一条 `:SYSTem:ERRor?`。
- Rigol 与 Keysight 的 `yorigin` 单位不同，混用公式会产生数十伏偏移错误。
- `:CHANnel<n>:PROBe` 必须在 `:SCALe` 与 `:TRIGger:*:LEVel` 之前设置；平直直流轨上部分自动测量（如上升时间、频率）返回 `9.9e37`。

## 设计

- 档案（`plugins/pack-scpi-instruments/profiles/`）写明型号、`*IDN?` 厂商名、每通道量程和小数位、读数或波形命令。编译进驱动。模型只给仪器名、量、通道和数值，给不了命令字符串。
- 一次调用：连接 → 读空 `:SYSTem:ERRor?`（别人留下的错误放在 `residualErrors`）→ `*IDN?` 对厂商和型号 → 读数、采集波形，或执行宿主批准的改动。
- 改输出的顺序：保护值（OVP、OCP）及其开关 → `:APPLy` → 读回设定值 → `:OUTPut` → 读回开关状态 → 查保护是否已跳。每条写命令后查错误队列。
- **连上仪器只读，不发任何会改输出的命令**：用户可能正拿它给板子供电。`device_identify` 报电源各通道现在开没开、设定值多少，或报示波器各通道的显示/档位/耦合/探头比。
- `output_off` 不弹卡（宿主决定）。驱动照常先读身份和开关状态再发 OFF；仪器答得不对（超时、坏帧）时仍把 OFF 发出去，身份对不上则什么都不发，让人去仪器上看。
- 任何一步不对时分两种：**本次会话由我们打开的通道**（我们发 ON 之前它是关的），重新建连接发 `:OUTPut <通道>,OFF` 并读回，确认不了就写明“现在去看电源”；**不是我们开的通道**，不发任何改输出的命令，只重连读出现在的状态和设定值报告给用户，关不关由用户决定。插件重启后记录清空，按“不是我们开的”处理。
- 错误分开报：`bad_request`、`disconnected`、`timeout`（3 秒或触发超时）、`bad_reply`、`identity_mismatch`、`rejected_by_instrument`、`readback_mismatch`、`overload`、`truncated_waveform`、`missing_scaling`。
- 插件是 WebAssembly，连接由宿主代开（[用户插件](用户插件.md) 第十六节），一次调用一条。原始收发由 `nexteda-device` 写进运行目录的 `exchange.log`，哈希在收据里；二进制波形块只记字节数与 SHA-256。

### 示波器采集设计（`device_capture`，#516）

- **关于是否走 #483 输出确认闸门的决定与理由**：`device_capture` **不**列入清单 `outputTools`，不走 #483 输出确认闸门（`crates/host` 零改动），理由如下：
  1. **电气安全性**：`device_capture` 仅下发被动高阻采集配置（通道显示、探头衰减比、`DC`/`AC` 耦合、20 MHz 带宽限制、垂直档位/偏置、时基/偏置、存储深度、边沿触发、`:SINGle`），硬编码禁止 `GND`、`50 Ω` 输入终端切换及内置信号源输出，不会向被测电路注入能量或拉低高阻节点（MCP 注解 `readOnlyHint: false, destructiveHint: false, openWorldHint: false`）。
  2. **宿主证据链契约**：宿主（`crates/host/src/mcp/instrument_call.rs` 与 `plugin_proxy.rs`）对 `outputTools` 固定要求 `{instrument, channel, action, values}` 参数形状且**刻意不留运行回执**（改输出不能当测量证据）；而 `device_capture` 属于采集测量工具，不列入 `outputTools` 时宿主自动记录 `instrument_access` 审计、签发运行回执并哈希索引运行目录里的全部输出文件（`exchange.log` 与 `waveform.csv`）。
  3. **零改动接入 `measurement.rs`**：`device_capture` 在 `structuredContent` 顶层同时提供 `quantity`、`unit`、`samples`、`mean`、`min`、`max`、`stddev`、`stable`，无需修改 `crates/host` 即可直接被 `workspace_record_evidence`（`source: "measurement"`）引用，且宿主在记录证据时会复核运行目录内 `exchange.log` 与 `waveform.csv` 的 SHA-256（任一文件被篡改 1 字节即拒录）。
  4. **削顶要说出来**：超出 ADC 量程的信号读出来是最边上的码值，一条平线。原始码值打到尽头的点记在 `clippedSamples`，有就在 `warnings` 里说明并判 `stable: false`。尽头按 `yreference` 是中间码推，只在模拟器上验过，真机**未验证**。
- **两份示波器档案**：
  - `plugins/pack-scpi-instruments/profiles/rigol-ds1000z.json`：DS1054Z / DS1074Z(-S) / DS1104Z(-S) / MSO1074Z(-S) / MSO1104Z(-S)（4 通道，8-bit 默认 `BYTE`，1X 垂直 1 mV–10 V/div，时基 5 ns–50 s/div，触发电平 `±5*Vscale - Offset`，`NORMal` 1,200 点，`RAW` 分批 250k `BYTE` / 125k `WORD`）。手册：`DS1000Z_ProgrammingGuide_EN.pdf`（Dec. 2015，`5,036,656` B，SHA-256 `c83f9970ef087738d07471192616b5ca5bdbd04093c36a98cc4842029dec4e95`），所有命令页码记在 `source.pages`。
  - `plugins/pack-scpi-instruments/profiles/rigol-dho800.json`：DHO802 / DHO804 / DHO812 / DHO814 / DHO914(S) / DHO924(S)（按型号区分 2/4 通道、1X 垂直下限 500 µV vs 200 µV、存储深度上限 25M vs 50M；12-bit 默认 `WORD` 小端，触发电平 `±4.5*Vscale - Offset`，`NORMal` 1,000 点）。手册：`DHO800900_ProgrammingGuide_EN.pdf`（© 2024，`5,893,026` B，SHA-256 `bfd8a9cc7c1498b534688a0927fbc55d2ca535883895d6e5228a8335b99d7d7d`），所有命令章节页码记在 `source.pages`。
- **降采样与原始文件**：全分辨率电压与时间戳写入运行目录 `waveform.csv`（含前导头元数据注释及原始 ADC 码；SHA-256 由宿主算，在文件链接和收据里）；返回给模型的降采样轨迹采用保峰 min/max 包络算法（默认 ≤ 200 点，范围 16–400），保证窄毛刺与过冲峰谷按时间序原样保留，同时顶层 `mean`/`min`/`max`/`stddev` 由全量采样点计算。

- **耗时**：插件是 WebAssembly，算得比本机程序慢。经真宿主对着模拟端采一次：1.2 万点 2 秒，13 万点 6 秒，100 万点约 25 秒（2026-12-30，Linux，解释器开优化的开发版，只跑一次）。`memory_depth` 不写就用示波器当前的，助手应当按需要的点数写。

## 依据与假设

- 普源电源与两款示波器的命令、量程、页码在各自档案 `source` 里，手册文件的字节数与 SHA-256 一并记下。
- 手册的表 2-1 把 DP832/DP832A 的 CH3 电压上限印成 “-5.3V”，而同一手册的表 2-2 和出厂上限都是正的 5.5 V，档案按正的 5.3 V。
- `*IDN?` 的厂商串 `RIGOL TECHNOLOGIES` 在 DS1000Z 手册 p. 2-80 与 DHO800/DHO900 手册 p. 126 中已明确给出（DP800 手册仅写四段，接真机后核对）。
- 原始套接字端口号：Rigol 示波器社区与 `pymeasure`/`libsigrok` 通用为 TCP 5555，但实际端口由用户在 `workbench.json` 里填；超范围由插件先拦。
- Keysight 万用表的厂商手册没拿到（下载被拒），命令按 SCPI-1999 的通用写法。

## 示波器实现与变异对照记录（#516，2026-12-25）

验证环境：Windows 本机 Rust 工具链 + 离线本机 TCP 模拟示波器（`plugins/dev-scpi/tests/scope_sim.rs`），**真机未验证**。

- `cargo test --locked -p nexteda-dev-scpi`：库单测 6/6（含 `query_block` 带/不带末尾换行、截断块、坏头、Rigol 缩放、min/max 保峰降采样）+ 模拟示波器集成测试 5/5（12,000 点 DS1054Z `BYTE` 含窄毛刺保峰与逐点缩放校验、130,000 点 DHO804 `WORD` 两批分块且无末尾换行、`timeout` / `truncated_waveform` / `missing_scaling` / `bad_reply` 各自结构化报错、只读 `device_identify` 与越界/禁用耦合零写入、真实 `nexteda-host` 端到端 `device_capture` 无确认卡 + `resources/read` SHA-256 一致 + `workspace_record_evidence` 引用回执成功 + 篡改 `waveform.csv` 1 字节被宿主拒绝）+ 工具面快照 `tool_surface` 1/1 全部通过。
- `cargo test --locked -p nexteda-host --test scpi_stdio --test tool_surface`：8/8 + 7/7 全部通过，`nexteda-host plugins plugins` 校验两份清单与 `contentSha256` 通过。

**变异对照（6/6 全部击杀）**：

| 编号 | 注入变异 | 捕获测试 | 结果 |
|---|---|---|---|
| M1 | `scope.rs` 把 Rigol 缩放公式改为 Keysight 公式（`+ yorigin`） | `scope::tests::rigol_scaling_subtracts_both_yorigin_and_yreference_in_counts` | 失败（exit 101） |
| M2 | `link.rs` 把二进制块中途 EOF 误判为 `Kind::Timeout` | `a_block_that_is_cut_off_and_one_that_is_none_are_told_apart`（现在的名字） | 失败（exit 101） |
| M3 | `scope.rs` 放过 `yincrement == 0` 前导头校验 | `four_error_modes_return_distinct_structured_errors` | 失败（exit 101） |
| M4 | `scope.rs` 把 min/max 保峰降采样退化为每桶首点抽样 | `scope::tests::downsample_envelope_preserves_narrow_spikes_and_time_order` | 失败（exit 101） |
| M5 | `scope.rs` 分块读波循环读完第一批即 `break` | `captures_130k_word_points_in_multiple_batches_without_trailing_newline` | 失败（exit 101） |
| M6 | `scope.rs` 放宽耦合校验允许 `GND` | `identify_is_read_only_and_invalid_capture_requests_send_no_writes` | 失败（exit 101） |

## 没做的

- 串口、USB-TMC、VISA。
- DP811、DP813（量程切换）和 DP831 的 CH3（负压）。
- 万用表的电阻、电流读数。
- 示波器多通道同步采集、数字逻辑通道、AWG 信号源输出及 Keysight / Siglent 示波器档案。
