# ngspice 电路仿真插件（#256）

> 状态：**已实现并完成 Windows `ngspice-47` 真机与变异实测（2026-12-20）。** Antigravity · 对应 [#256](https://github.com/Gred666/NextEDA/issues/256)（milestone `v2-M3 五个可运行用例与多模型记录`）。
> 用户 2026-12-20 原话：「你调研（文献、官方文档、成熟工程、社区反映，或者你能找到更好的方法），能实测的尽量实测，然后再决定，最后你再派俩subagent（neon high）执行」
> 事实口径：仓库现状核对自 `origin/main`（`27a4f44`）；仿真引擎实测于 Windows 11 x64、官方 **`ngspice-47`**（`ngspice-47_64.7z`，SHA-256 `59225971bd68cdd1199443649aa4615a9e6d684933f205ab49006a3942518f5a`，13,814,879 B，`Compiled with KLU Direct Linear Solver`）；基准器件参数取自已实读锁定手册 `TPS563201` SLVSD90B（`testcases/02-buck-12v-5v-2a/README.md`）。

## 1. 要解决什么与 Issue 事实核对

### 1.1 目标
为 NextEDA v2 提供独立的 `ngspice` 受控进程插件（`kind: "process"`），支撑用例 2（`testcases/02-buck-12v-5v-2a`：12V 转 5V/2A 同步降压模块）及后续模拟/电源电路的瞬态仿真（输出电压、稳态纹波、负载阶跃、输入/输出功率与效率核算）与交流环路仿真（穿越频率、相位裕度、增益裕度），同时严格守住：
1. **GPL/LGPL 进程隔离**：`ngspice` 始终以独立外部批处理子进程运行，绝不静态或动态链接进 NextEDA Apache-2.0 代码；
2. **模型分级诚实与零伪通过**：绝不因使用行为模型或缺失用户阈值就把需求标为「通过」；模型缺失或加密不可解时诚实标 `unverified`；
3. **收敛/超时护栏与运行目录落盘**：所有仿真网表、原始日志、降采样波形 CSV/SVG 与结构化 `.meas` JSON 全部写入宿主分配的 `_meta["io.nexteda/runDir"]`，超时/取消时整棵进程树即时回收。

### 1.2 对照 `origin/main`（`27a4f44`）核实 Issue #256 事实

| Issue #256 描述 / 假设 | 仓库实测事实（`origin/main` `27a4f44`） | 结论与设计影响 |
|---|---|---|
| 「`ngspice` 进程插件（GPL 工具隔离在独立进程）」 | ① `crates/host/src/plugin_launch.rs` 对 Node 脚本入口强制启用 `node --permission` 且**不授予 `--allow-child-process`**，Node 插件无法 `spawn("ngspice_con.exe")`（直接抛 `ERR_ACCESS_DENIED`）。② 裸名可执行文件入口解析为 `<host_exe_dir>/<entry>.exe`，由 `crates/host/src/plugin_process.rs` 放入 Windows `KILL_ON_JOB_CLOSE` Job Object（Windows 8+ 支持嵌套作业）并仅继承 MCP SDK 12 变量白名单（含 `PATH`、`PROGRAMFILES`、`LOCALAPPDATA`、`TEMP`）。 | **必须实现为宿主同目录 Rust MCP 可执行文件（`nexteda-ngspice.exe`）**，由它调用外部 `ngspice_con.exe -b`；**不能**做成 Node `.mjs` 插件。 |
| 「输入网表与器件模型」 | 实查 `plugins/eda-jlceda/templates/v1/export.js`：`eda-jlceda` 导出的网表是 **PADS ASCII 格式（`design.asc`）**，不是可直接进 `ngspice` 的 SPICE `.cir` 网表，且 PADS 网表不含 SPICE 器件模型卡与激励/测量语句。 | 插件需同时提供：① 通用 SPICE 仿真工具 `ngspice_run`（接收现成 `.cir` 或模型路径）；② 面向用例 2 的 `ngspice_buck_analyze`（可基于原理图/PADS 网表提取的 RLC 拓扑参数或显式 Buck 参数生成标准瞬态 + AC 两个 SPICE 测试台，并显式标定 `modelTier` 与未建模损耗）。 |
| `ngspice` 许可证描述为「GPL 工具」 | 实读官方 `ngspice-47` 归档内 `Spice64/docs/COPYING`（第 1–48 行）：`ngspice` 主体为 **Modified BSD（3-clause）**，但官方 Windows 二进制包含 **LGPLv2**（`maths/KLU`、`frontend/numparam`）、**MPLv2.0**（`osdi`）与 **GPLv2+**（`xspice/icm/table` 模块），且手册 PDF 为 **CC-BY-SA v4.0**。 | 以独立外部进程调用未修改的 `ngspice_con.exe` 完全满足 GPLv2+/LGPLv2/MPLv2.0 隔离要求；若在安装包随带，须剔除 CC-BY-SA 手册与示例并随附 `COPYING` 与源码获取声明。 |

## 2. 调研、许可审计与本机 Windows 实测

### 2.1 SPICE 仿真器与调用形态候选对比

| 候选 | 许可证（一手核查） | Windows 批处理能力 | 实测体积 / 耗时 / 内存 | 结论 |
|---|---|---|---|---|
| **A. 官方 `ngspice-47`（`ngspice_con.exe -b` 独立子进程）** | Core Modified BSD-3 + KLU/numparam **LGPLv2** + OSDI **MPLv2.0** + `xspice/icm/table` **GPLv2+**（进程隔离完全合规） | 原生控制台批处理 `-b -o <log>`，支持 `.tran`/`.ac`/`.dc`/`.meas`/`wrdata`/PSpice 非加密兼容模式 `set ngbehavior=psa` | 官方 `ngspice-47_64.7z` **13.17 MB**（解压全量 54.33 MB）；**最小运行集**（`ngspice_con.exe` 7.29 MB + 3 个 DLL + `lib/ngspice/*.cm` + `share/ngspice/scripts/` 共 54 文件）**19.23 MB** 未压（LZMA 约 **6 MB**）。本机 Buck 2 ms 瞬态 **924.0 ms / 33.3 MB RSS**；AC 10 Hz–1 MHz **58.1–181.8 ms / 9.4–11.3 MB RSS** | **采用** |
| B. `libngspice.dll` FFI 进程内链接 | 同上（LGPLv2/GPLv2+ 进程内动态链接增加合规与崩溃波及风险） | 崩溃会连带拖死整个 MCP 插件进程，且无法靠单次子进程回收内存 | 未单独实测 | **不采用**：批处理子进程仅 ~50 ms 启动开销，换来彻底的许可隔离、崩溃隔离与超时强杀安全性。 |
| C. `Xyce` / `LTspice` / `QSPICE` | Xyce（GPLv3，Windows 预编译链偏重）；LTspice / QSPICE（闭源专有协议，禁止再分发） | LTspice/QSPICE 无官方开源跨平台 CLI 许可 | — | **不采用**（可由用户自行本地使用，不作为 NextEDA 官方插件内置依赖）。 |

### 2.2 器件 SPICE 模型来源与许可审计（用例 2 `TPS563201` 重点核查）

| 模型来源类型 | 典型示例 | 技术兼容性（`ngspice-47`） | 法律与分发边界 | NextEDA 标定分级（`modelTier`） |
|---|---|---|---|---|
| **TI 等原厂加密 PSpice 模型** | TI `TPS563201` 官方 PSpice 模型（`*BEGIN_ENCRYPT`） | **不兼容**：专有 Cadence OrCAD PSpice 加密，`ngspice` 即使开启 `set ngbehavior=psa` 也**无法解密**，直接报语法错。 | TI EULA 禁止去加密与公开发布/再分发；**严禁提交进本仓库**。 | 检出加密标记时直接拒跑并标记 `encrypted_vendor_model` → **`unverified`**，提示用户改用行为模型或 PSpice for TI。 |
| **用户本地未加密原厂模型** | 用户自行从原厂/开源库下载至 `<project>/references/models/*.lib` 的未加密 `.subckt` | 兼容（需按需开启 `set ngbehavior=psa`） | 留在用户本地项目目录，不进 NextEDA 仓库；插件记录其文件 SHA-256。 | `vendor_unencrypted_model`（仅此级别在满足全部用户阈值时可输出 `pass`，仍须注明外部无源寄生参数假设）。 |
| **NextEDA 开源行为开关模型** | Apache-2.0 参数化同步 Buck 开关子电路（由已锁定手册 `TPS563201` SLVSD90B p6 代入 `RDS(on)h=95 mΩ`、`RDS(on)l=57 mΩ`、`Fsw=580 kHz` 及用户所选 `L/DCR/COUT/ESR`） | 完全兼容，收敛快（本机 924 ms） | 100% 原创 Apache-2.0，可安全随插件分发 | `behavioral_switching`（**显式声明未含开关损耗/驱动损耗/体二极管反向恢复/芯片静态偏置电流**；效率结果仅供导通损耗上界参考，**禁止据此将需求标为 `pass`**）。 |
| **NextEDA 开源平均小信号模型** | Apache-2.0 状态空间平均 Buck + 补偿网络（Middlebrook 环路注入） | 完全兼容（本机 58–182 ms） | 100% 原创 Apache-2.0 | `behavioral_average`（用于相位裕度/穿越频率评估；**无法反映 D-CAP2/恒定导通时间纹波注入等专有内部调制细节**，同样注明限制，不单独冒充整机通过）。 |
| **模型缺失** | 网表中存在未绑定模型的 IC 或非线性器件 | 无法仿真 | — | `missing_model` → **强制 `unverified`**，列出缺失器件位号与料号。 |

### 2.3 本机 Windows `ngspice-47` 实测结果与真机踩坑记录（2026-12-20）

在 Windows 11 x64 上使用官方 `ngspice-47`（`ngspice_con.exe -b`）实跑 12V → 5V/2A 同步降压模块（参数取自 `TPS563201` SLVSD90B p6：`RDS(on)h=95 mΩ`、`RDS(on)l=57 mΩ`、`Fsw=580 kHz`，配 `L=4.7 µH / DCR=30 mΩ`、`COUT=44 µF / ESR=8 mΩ`）：

| 实测项 | 工况与模型分级 | 墙钟耗时 | 峰值 RSS | 关键 `.meas` 实测值 | 输出 CSV 体积 |
|---|---|---|---|---|---|
| **瞬态仿真（稳态纹波 + 1A→2A 阶跃 + 功率）** | `behavioral_switching`，`0..2.0 ms`（`tmax=20 ns`，>10 万步），`t=1.2 ms` 阶跃 `1 A → 2 A` | **924.0 ms** | **33.29 MB** | `vout_avg_1a = 5.125 V`；`vout_avg_2a = 5.023 V`；`vout_pp_2a = 10.26 mVpp`；`vout_step_min = 4.795 V`（下冲 `-228 mV`）；`pin_2a = 10.542 W`、`pout_2a = 10.069 W`、`eff_2a = 95.52%`（仅导通损耗） | **11,185,812 B（10.67 MB）**（全量 `wrdata`） |
| **AC 环路稳定性仿真（Middlebrook 注入）** | `behavioral_average`，`10 Hz..1 MHz`（100 点/十倍频） | **58.1–181.8 ms** | **9.37–11.25 MB** | `dc_gain_db = 65.54 dB`；`f_cross = 39.89 kHz`；`ph_at_cross = -104.35°`；**`phase_margin_deg = 75.65°`** | **33,066 B（32.3 KB）** |
| **超时强杀与 Windows 目录句柄释放** | 50 ms 长瞬态跑至 500 ms 时外部终止进程，立刻删除工作目录 | 终止 < 50 ms | — | `aliveBeforeKill=True` → `exitedAfterKill=True` → `dirDeleted=True`（无 `WinError 32`） | — |

> **本机实测直接踩出 3 个工程坑（将写入插件校验与测试守死）**：
> 1. **`set units=degrees` 与 `cph()` 双重转换坑**：在 `ngspice-47` `.control` 块里设置 `set units=degrees` 后，`cph(t_loop)` **已经直接返回角度制**（`-104.35°`）；若按旧资料再乘 `180/pi`，相位会被静默放大 57.3 倍（实测输出 `-5978.6°`）。插件内置模板固定在 `set units=degrees` 下直接取 `cph()`，并用单测对已知一阶 RC 极点（`-45° @ f_c`）做数学回归校验。
> 2. **电流源不可直接做 `i(Ixxx)` 测量**：SPICE 中只有电压源（`Vxxx`）可测量支路电流，初版用 `i(Iload_step)` 直接 `Fatal error` 退出；生成测试台必须统一在负载入口串联 0 V 电压源 `Vout_sense` 测输出电流。
> 3. **原始瞬态 `wrdata` 体积逼近宿主 16 MiB 单文件上限**：2 ms @ 20 ns 全量 `wrdata` 达 **10.67 MB**，更长瞬态极易突破 `nexteda-host` `resources/read` 的 16 MiB 上限。插件默认在落盘后按等间隔/极值保留（LTTB / min-max envelope）降采样生成 ≤ 5,000 点（~200 KB）的 `waveform_summary.csv` 与离线矢量 `waveform.svg`，全量原始数据仅按需保留且标明体积。

## 3. 方案设计

### 3.1 插件形态、清单与 `ngspice` 二进制定位

- **Crate 位置**：`plugins/sim-ngspice/`（加入根目录 Cargo workspace，产出 `nexteda-ngspice.exe`）
- **插件清单**：`plugins/sim-ngspice/nexteda-plugin.json`
  - `id`: `"nexteda.sim-ngspice"`（命名空间前缀 `nexteda_sim_ngspice__<tool>`）
  - `kind`: `"process"`
  - `license`: `"Apache-2.0"`（包装层源码；若随安装包附带 `ngspice` 最小运行集，在独立子目录 `ngspice/` 附原样 `COPYING` 与 SourceForge 源码声明）
  - `entry`: `"nexteda-ngspice"`（裸名，宿主解析为 `<host_exe_dir>/nexteda-ngspice.exe`）
  - `permissions`:
    - `filesystem`: `"project-readonly"`（读取用户工程中的 `.cir`/`.lib`/PADS `.asc`）
    - `output`: `"run-dir"`（写入网表副本、日志、波形 CSV/SVG 与结构化报告）
    - `network`: `"none"`
    - `credentials`: `[]`
    - `externalBinary`: `["ngspice"]`
- **`ngspice_con.exe` 定位优先级**（兼容宿主 12 变量白名单，绝不信任工程目录内的同名 exe 防目录劫持）：
  1. 宿主同目录随带路径：`<host_exe_dir>/ngspice/bin/ngspice_con.exe`（若 #259 安装包选择内置 19.23 MB 最小运行集，开箱即用）；
  2. 系统标准安装路径：`%PROGRAMFILES%\Spice64\bin\ngspice_con.exe`、`%LOCALAPPDATA%\Programs\ngspice\bin\ngspice_con.exe`；
  3. 系统 `PATH` 中的 `ngspice_con.exe` / `ngspice.exe`（排除当前工作目录与用户项目目录，防恶意仓库夹带假 `ngspice.exe`）。
  - 若三者均未找到：返回清晰结构化错误 `ngspice_not_found` 与 `evidenceSource: "unverified"`，附官方安装指引，绝不静默伪造数据。

### 3.2 标准 MCP 工具面（发 PR 前定死 Schema）

所有工具设置 `readOnlyHint: true`、`destructiveHint: false`、`openWorldHint: false`、`additionalProperties: false`；写产物工具严格校验 `_meta["io.nexteda/runDir"]` 为已存在的空普通绝对目录，禁止调用方传自定义输出路径，并只返回相对运行目录路径（`pathsRelativeToRunDir: true`）：

| 工具名（代理后带 `nexteda_sim_ngspice__`） | 入参 | 核心返回（`structuredContent`）与 `run-dir` 产物 |
|---|---|---|
| `ngspice_probe` | `{}` | 探测本机 `ngspice_con.exe` 路径、版本号（如 `ngspice-47`）、KLU/XSPICE 可用状态与定位来源（`bundled` / `program_files` / `path` / `missing`）。不写文件。 |
| `ngspice_run` | `{ netlistPath?: string, inlineNetlist?: string, modelPaths?: string[], modelTier: "vendor_unencrypted_model" \| "behavioral_switching" \| "behavioral_average", analysisType: "tran" \| "ac" \| "dc" \| "op", timeoutSecs?: number (1..=120, 默认 30), maxPoints?: number (默认 4000) }` | 先扫描网表与 `modelPaths`：**拦截加密模型标记（`*BEGIN_ENCRYPT` / `.prot`）**、**拦截危险控制语句（`shell`、`!`、`system`、指向 `run-dir` 外的 `.include` / `wrdata` 路径穿越）**；写入 `input.cir` 并在 `run-dir` 跑 `ngspice_con.exe -b -o sim.log input.cir`；解析 `.meas` 键值与错误/收敛告警；输出 `result.json`、`sim.log`、降采样 `waveform.csv` 与离线 `waveform.svg`。返回 `{ status, ngspiceVersion, modelTier, evidenceSource, measurements: Record<string, number>, warnings, convergenceIssues, files, pathsRelativeToRunDir: true }`。 |
| `ngspice_buck_analyze` | `{ vinV, voutTargetV, ioutNominalA, ioutStepFromA?, fswHz, lUh, lDcrOhm, coutUf, coutEsrOhm, rdsOnHighOhm?, rdsOnLowOhm?, fbR1Ohm?, fbR2Ohm?, toleranceCorners?: boolean, vendorModelPath?: string, thresholds?: { voutMinV?, voutMaxV?, maxRippleMvpp?, minEfficiency?, minPhaseMarginDeg? } }` | 面向用例 2 的高可信封装：自动生成瞬态开关测试台（含稳态纹波、负载阶跃、导通效率）+ 平均小信号 AC 环路测试台（相位/增益裕度，验证已知极点单位制），可选跑最坏情况 RLC 容差角点（最多 4 角点，总预算 ≤ 120 s）。**严格裁决规则**：① 缺 `vendorModelPath` 时 `modelTier` 自动标 `behavioral_switching` / `behavioral_average` 并附 `limitations[]`；② 任一需求阈值未由调用方显式传入（即用户未在 `design.md` 拍板）或模型非完整原厂模型时，该项裁决**必须为 `unverified`**（绝不标 `pass`），同时如实给出 `tool` 级仿真测量值与出处。 |
| `ngspice_check_netlist_models` | `{ netlistPath: string, modelLibraryPaths?: string[] }` | 解析 PADS `.asc` 或 SPICE `.cir` 网表，盘点全部器件位号与型号，标出哪些有可用未加密模型、哪些缺失或加密（`missing_model` / `encrypted_vendor_model` → `unverified`），帮助主程在仿真前先发现缺口。 |

### 3.3 安全边界与防命令注入护栏（关键！）
`ngspice` 的 `.control` 块原生支持 **`shell <cmd>`** 与 **`! <cmd>`** 执行任意本机系统命令，且 `.include` / `wrdata` 支持任意路径读写！如果直接把模型或第三方仓库里的 `.cir` 喂给 `ngspice_con.exe`，将形成严重的命令执行与任意文件写漏洞！
因此 `nexteda-ngspice` 强制实施四道防线：
1. **SPICE 安全静态预检（执行前白名单/阻断）**：拒绝任何包含 `.control` 内 `shell`、`!`、`rusage` 外部调用、`sysinfo`、`system`、`cd`、`source`（外部绝对路径）的输入网表；所有 `.include` / `.lib` 仅允许解析到已声明的只读 `modelPaths`（校验非符号链接、非路径穿越）或本次 `run-dir` 内文件；`wrdata` / `write` 输出路径强制限定在本次 `run-dir` 子目录内。
2. **`ngspice` 安全模式开关**：启动时传入 `-r` / `-b` 并显式关闭交互与外部脚本自动加载（`-n` 跳过用户主目录 `.spiceinit`，避免宿主外不可控配置污染仿真结果；使用随附或显式可控的初始化脚本）。
3. **进程树与超时预算**：受宿主 `KILL_ON_JOB_CLOSE` Job Object 托管；单次仿真默认 30 s（最大 120 s），多角点总预算最多 4 角点 / 120 s，超时立即 `kill` 并标记 `timed_out`（禁止自动无限重试，遵循 D20）。
4. **零联网**：Rust crate 不引入任何网络库，`ngspice_con.exe` 本身无联网功能。

### 3.4 ≤ 400 行 PR 拆分计划

| PR | 内容 | 预估改动量 | 依赖 |
|---|---|---|---|
| PR 1 | `plugins/sim-ngspice/` 骨架、`nexteda-plugin.json`、`ngspice_probe`、安全静态预检（禁 `shell`/`!`/路径穿越/加密模型检测）、`ngspice_run` + `.meas` 解析器 + 降采样 CSV/SVG + 离线/模拟与真机单测 | ~390 行 | 无 |
| PR 2 | `ngspice_buck_analyze`（瞬态开关 + AC 平均双测试台、角点预算、强制 `modelTier` 与缺阈值 `unverified` 裁决）、`ngspice_check_netlist_models`（PADS `.asc` / SPICE 模型盘点） | ~380 行 | PR 1 |
| PR 3 | `nexteda-host` 跨进程代理端到端联调（`nexteda://run/...` 读取 `result.json` 与 `waveform.svg`）、用例 2（12V→5V/2A Buck）实跑取证，同步 `docs/VERIFICATION.md` / `docs/验收表.md` | ~320 行 | PR 2 |

## 4. 验收标准、负例测试与变异对照计划

### 4.1 验收清单
- [ ] **数学基准校验**：一阶 RC 低通滤波器（$R=1\text{ k}\Omega, C=159.15\text{ nF}, f_c = 1\text{ kHz}$）AC 仿真 `.meas` 实测 `-3.01 dB ± 0.05 dB`、相位 `-45.0° ± 0.5°`（守死 `set units=degrees` + `cph()` 单位坑）。
- [ ] **用例 2（12V→5V/2A Buck）端到端实跑**：输出完整结构化 `vout_avg`、`vout_pp_ripple`、`vout_step_min`、`eff_conduction_only`、`f_cross`、`phase_margin_deg` 与降采样波形 CSV/SVG（全部 < 500 KB），通过宿主 `nexteda://run/...` 正常读回。
- [ ] **诚实裁决底线**：① 传入 `behavioral_switching` 模型但无 `vendorModelPath` → `verdict` 必须为 `unverified` 且附 `limitations`；② 未传 `thresholds` → `verdict` 必须为 `unverified`；③ 模型缺失 → `missing_model` / `unverified`。
- [ ] **安全与进程回收**：超时仿真在设定秒数内被强杀，无残留 `ngspice_con.exe`，运行目录可立刻清理。

### 4.2 负例测试与变异对照
1. **SPICE 命令注入负例**：网表含 `.control\nshell calc.exe\n.endc` 或 `! cmd /c echo pwn` → 静态预检直接拒绝，绝不启动 `ngspice_con.exe`。
2. **路径穿越负例**：网表含 `.include ../../../secret.txt` 或 `wrdata C:\Windows\Temp\evil.csv v(1)` → 静态预检拒绝。
3. **加密原厂模型负例**：构造含 `*BEGIN_ENCRYPT` 的假 TI `.lib` 文件 → 插件在调用 `ngspice` 前检出并标 `encrypted_vendor_model` / `unverified`（给出明确原因而非一堆乱码语法错）。
4. **`run-dir` 契约负例**：缺失 `_meta["io.nexteda/runDir"]`、非空目录、符号链接目录、传入未声明参数 → 全部拒载零写入。
5. **不收敛与超时负例**：构造故意不收敛电路（如两理想电压源并联短路）与长瞬态超时电路 → 如实返回 `convergence_failed` / `timed_out` 与 `unverified`，无孤儿进程。
6. **变异对照**：① 故意注释掉 `shell` 静态预检，断言注入负例测试失败；② 故意在 `behavioral_switching` 模式下返回 `verdict: "pass"`，断言诚实裁决测试失败；③ 故意把 `cph(t_loop)` 错写成 `cph(t_loop)*180/pi`，断言一阶 RC `-45°` 基准测试失败。

## 5. 已拍板取舍（2026-12-20）

经用户 2026-12-20 授权调研实测后拍板（原话：「你调研（文献、官方文档、成熟工程、社区反映，或者你能找到更好的方法），能实测的尽量实测，然后再决定，最后你再派俩subagent（neon high）执行」），三项关键取舍已锁定如下：

| # | 取舍点 | 最终决定 | 依据与合规边界 |
|---|---|---|---|
| 1 | `ngspice_con.exe` 分发方式（对齐 #259 安装包） | **采用备选 A（随带最小运行集 + 同 Release 源码伴随分发）**：#259 Windows 安装包在 `resources/ngspice/` 随带 `ngspice-47` 最小运行集（54 文件，19.23 MB 未压 / ~6 MB LZMA，剔除 CC-BY-SA 手册与示例，附原样 `COPYING`），并在同一 GitHub Release 同步上传对应上游源码归档 `ngspice-47.tar.gz`（SHA-256 `894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f`）；插件定位同时支持回退发现用户系统标准目录与安全绝对 `PATH` | 满足 GPLv2+/LGPLv2/MPLv2.0 对应源码分发义务（不依赖外部第三方链接长期有效），同时实现用例 2 开箱即用 |
| 2 | 用例 2 模型分级策略 | **采用行为模型可运行 + 严格诚实裁决**：内置 Apache-2.0 参数化平均电流模开关瞬态 + 平均小信号 AC 模型（可代入锁定手册 `TPS563201` 参数），同时允许用户挂载本地未加密 `.lib`；行为模型或缺失用户阈值一律返回 `verdict: "unverified"` 与 `limitations[]`，**绝不标 `pass`** | 契合 `testcases/02-buck-12v-5v-2a/README.md` 判据与六级证据规范 |
| 3 | PADS 网表到 SPICE 转换边界 | **聚焦垂直闭环**：交付 `ngspice_probe`、`ngspice_run`、`ngspice_buck_analyze`、`ngspice_check_netlist_models`（PADS `.asc` / SPICE `.cir` 器件与加密模型盘点），不自研全通用原理图自动转 SPICE 翻译器 | 复杂电源/模拟测试台本身需要显式激励、Middlebrook 注入点与寄生假设 |

## 6. 实现记录（2026-12-20）

- **Crate 与清单**：新增 `plugins/sim-ngspice/`（加入根目录 `Cargo.toml` 与 `Cargo.lock`，产出 `nexteda-ngspice` 可执行文件），清单 `plugins/sim-ngspice/nexteda-plugin.json` 声明 `id: "nexteda.sim-ngspice"`、`kind: "process"`、`license: "Apache-2.0"`、`entry: "nexteda-ngspice"`、`filesystem: "project-readonly"`、`output: "run-dir"`、`network: "none"`、`externalBinary: ["ngspice"]`，已通过 `nexteda-host plugins plugins` SHA-256 校验。
- **核心模块**：
  - `src/discover.rs`：按 `<exe_dir>/ngspice/bin` → Windows 标准安装目录 → 绝对 `PATH` 顺序发现 `ngspice`，严格拒绝相对 `PATH`、`cwd` 与项目目录；仅匹配 `ngspice-<数字>` 避免误解析报错文本；通过并发管道抽空与超时护栏执行 `-n --version`。
  - `src/security.rs`：静态 SPICE 安全预检拦截 `.control` 命令注入（`shell`、`!`、`system`、`sysinfo`、`cd`、`rusage`、`codeload`、`osdi` 等）、路径穿越（`.include`/`.lib`/`wrdata`/`write`/`source`/重定向）、加密原厂模型（`*BEGIN_ENCRYPT`/`.prot`/`$CDNENCSTART` → `encrypted_vendor_model`），以及 `_meta["io.nexteda/runDir"]` 绝对路径/空目录/符号链接与 Windows 联接点（含祖先路径）校验。
  - `src/runner.rs`：以 `ngspice -b -n -o sim.log input.cir` 独立子进程执行，后台双线程并发抽空 `stdout`/`stderr` 防管道死锁，超时立即 `kill` + `wait` 释放目录句柄；解析 `.meas` 键值、失败项、告警与收敛错误。
  - `src/waveform.rs`：解析 `wrdata`，min-max 包络降采样严格保留首尾与全局峰谷（纹波与下冲不失真），写出 `waveform.csv` 与零外链离线 `waveform.svg`。
  - `src/buck.rs`：生成平均电流模阻尼同步 Buck 瞬态测试台（0 V `Vout_sense` / `Vin_sense` / `Vl_sense`，`.control` 内 `let pin_w`/`pout_w` 计算导通效率）与配套平均电流模 Middlebrook AC 环路测试台（`set units=degrees` + 直接 `cph(t_loop)`），支持最多 4 个容差角点（总预算 ≤ 120 s），并强制守住行为模型或缺阈值绝不输出 `pass` 的裁决底线。
  - `src/netlist.rs`：支持 PADS `.asc` 与 SPICE `.cir` 器件模型盘点（`available` / `missing_model` / `encrypted_vendor_model`）。
  - `src/mcp.rs`：基于 `rmcp` 的标准 MCP stdio 服务端（单线程 Tokio runtime + `spawn_blocking` 执行仿真），全部 4 个工具声明 `readOnlyHint: true`、`destructiveHint: false`、`openWorldHint: false`、`additionalProperties: false`。
- **离线与真机实测结果（Windows 11 x64 + `ngspice-47`，含 5 轮 Verifier 打磨复验）**：
  - `offline_tests`（9/9 通过，0.26 s）：命令注入/路径穿越/加密模型拦截（含 Verifier 补齐的 `.control\t`/`;`、`\shell`/引号命令、反引号替换、`alias`、`$var`、`set rawfile`、`.inc`、引号绕过重定向、`load`/`wrs2p`/XSPICE `filesource`、已审批 `modelPaths` 内嵌 `.control` 递归扫描）、安全二进制发现优先级与防劫持（含 bundled 目录联接点校验、Linux `ngspice revision <N>` 版本解析与非零退出拒载）、`.meas`（含 `ngspice-47` 真实 `meas ... failed!` 与 `warning,` 格式）与收敛日志解析、Latin-1 非 UTF-8 日志/管道容错恢复、降采样峰谷保真 + SVG（`log_x` 过滤轴范围准确）+ 诚实裁决（区分缺阈值与缺测值、单边越界判 `fail`、参数/阈值范围校验）、PADS/SPICE 模型盘点（修正 `LED1`/`REG1`/`CR1`/`CN1`/`RL1` 非无源判定、SPICE `+` 续行/Tab `.SUBCKT`/行内注释/`PARAMS:`/嵌套 `.subckt`、空网表强制 `unverified`）、子进程超时强杀与目录解锁、`run-dir` 缺失/相对/非空/联接点/祖先联接点拒载与跨进程 MCP stdio 往返。
  - `live_ngspice`（6/6 通过，1.22 s，`NEXTEDA_REQUIRE_LIVE_NGSPICE=1`）：
    - 一阶 RC 低通（$f_c=1.000\text{ kHz}$）：`ngspice-47` 实测 `gain_1k = -3.0103 dB`、`phase_1k = -45.000°`（自适应轮询优化后耗时降至 `57 ms`）；
    - 用例 2（12V→5V/2A Buck，含 4 角点）：`verdict = "unverified"`、`evidenceSource = "unverified"`、`metricsEvidenceSource = "tool"`，`vout_avg_1a = 4.9993 V`、`vout_avg_2a = 4.9913 V`、`vout_pp = 34.97 mVpp`、`vout_step_min = 4.7340 V`、`eff_conduction_only = 96.25%`、`dc_gain = 65.72 dB`、`f_cross = 24.29 kHz`、`phase_margin = 75.115°`（4 角点 `74.99°–75.91°`），全部 15 个落盘产物（含角点 `.cir`/`.log`）均严格纳入 `report.files` 且核心产物 `< 512 KB`；
    - 失败 `.meas` 真机实测：`WHEN v(1)=999` 触发真实 `ngspice-47` 测量失败，稳定提取进 `failed_measurements` 且保留正常测量值 `ok_avg = 1.0 V`；
    - 超时强杀：24 级非线性二极管长瞬态在 `1003 ms` 被强杀，返回 `timed_out` / `unverified`，Windows 运行目录立即删除无 `WinError 32`；
    - 不收敛负例：双理想电压源并联短路返回 `convergence_failed` / `unverified`；
    - 跨进程 MCP stdio 真机往返：`nexteda-ngspice mcp` 经 `_meta["io.nexteda/runDir"]` 执行 `ngspice_probe` + `ngspice_run` RC 基准校验并落盘 `result.json` 与 `waveform.svg`。
  - **变异对照（初版 7/7 + Verifier 新增 8/8 = 15/15 全部由测试断言捕获）**：详查 [docs/REVIEWS/2026-12-20-sim-ngspice.md](REVIEWS/2026-12-20-sim-ngspice.md)。
  - **CI 接入**：`.github/workflows/ci-core.yml` 新增 `sim-ngspice` 任务（`ubuntu-latest` 安装 `apt` `ngspice`、`windows-latest` 下载并 SHA-256 校验 `ngspice-47_64.7z`），带 `NEXTEDA_REQUIRE_LIVE_NGSPICE=1` 执行全部 6 条真机集成测试。

### 审查时改的（claude-code，2026-12-20）

审查时按 ngspice 控制语言的行为逐条找静态预检漏掉的写法，再在 CI 上用真 `ngspice`（Windows `ngspice-47`、Ubuntu `ngspice-45.2`）不经预检直接跑，确认它们真能执行命令或写到运行目录外：

| 写法 | 真 ngspice 上 | 原预检 |
|---|---|---|
| 第一行 `*ng_script`：整个文件按控制脚本执行，`.control` 外的 `shell` 也会跑 | 47、45.2 都执行了 `shell` | 放行（`*` 开头当注释跳过） |
| `.control` 里先 `echo … > s.sp` 写出一个带 `.control`/`shell` 的文件，再 `source s.sp` | 都执行了 | 放行（`source` 的目标在运行目录里就过） |
| `pre_shell …`：任何命令加 `pre_` 前缀都会在解析电路前执行 | 都执行了 | 放行（黑名单只有 `pre_osdi`） |
| `set f = <绝对路径>` 后 `echo hi > $f` | 47 写到了运行目录外，45.2 没有 | 放行（`$f` 看着像相对文件名） |
| `.controls`：按前缀开控制块 | 都执行了 | 放行（只认整词 `.control`，后面几行当网表行） |

修法（`src/security.rs`）：任何一行以 `*ng_script` 开头即拒；`.control`/`.endc` 只认整词，其他以它们开头的写法一律拒；命令先去掉 `pre_` 再查黑名单；`source` 整个禁用，`snsave`/`snload`/`mdump`/`mrdump` 也禁（读写文件不经路径检查）；`altermod … file` 拒；运行目录内的文件名只允许字母、数字、`.`、`_`、`-`、`/`（挡住 `$变量`、`~`、通配符）；`.include`/`.lib` 拒绝 `~` 开头；`file=` 参数检查不再把 `_` 当词界，覆盖 XSPICE 的 `input_file=`、`state_file=`。

测试：`offline_tests.rs` 新增 1 项（15 个写法全拒、正常写法不误拒）；`live_ngspice.rs` 新增 1 项（5 个写法在真 ngspice 上的效果加上预检全拒）。8 处修改（`*ng_script`、`pre_`、`source`、`.controls`、文件名字符、`input_file=`、`altermod file`、`snsave`）逐一改回，都有测试失败。

**仍是黑名单**：预检靠认出危险写法，ngspice 控制语言里没想到的写法仍可能漏过；进程插件也没有操作系统级沙箱（宿主只对 Node 插件加 `--permission`）。要彻底挡住，得把 `.control` 改成白名单（只放行仿真与测量所需的命令）或给 `ngspice` 进程加系统级限制，留作后续。

## 7. 未验证项

- **宿主代理端到端（`nexteda-host` → `nexteda-ngspice.exe` → `ngspice_con.exe` 嵌套 Job Object 回收）**：#294 已完成 `nexteda-ngspice` 独立跨进程 MCP stdio 与 `ngspice_con.exe` 超时强杀/目录解锁实测；经 `nexteda-host` 代理钉住并跨两级子进程回收与 `nexteda://run/...` 读取的联调留待后续全栈联调验证，当前标记为 `未验证`。
- **真实用户本地未加密原厂 Buck SPICE 模型（`set ngbehavior=psa`）**：因 TI `TPS563201` 官方模型加密且不可再分发，本次实测使用的是原创 Apache-2.0 行为模型，未加密原厂复杂 `.subckt` 在 `ngspice-47` 下的收敛表现标记为 `未验证`。
- **macOS 下的 `ngspice` 发现与进程组回收**：本机实测 Windows 11 x64，CI 覆盖 Ubuntu 与 Windows，macOS 标记为 `未验证`。
