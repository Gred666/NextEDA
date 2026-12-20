# Verifier 5 轮打磨记录：`plugins/sim-ngspice`（PR #294 / Issue #256）

- **审查者**：Verifier #256（`antigravity` / `gemini-neon-high`）
- **日期**：2026-12-20
- **分支与范围**：`antigravity/256-ngspice-sim`（基于 `origin/main` `27a4f44`，审前提交 `da2b7c9`）；覆盖 `plugins/sim-ngspice/**`、`.github/workflows/ci-core.yml`、`docs/ngspice仿真插件.md`、`docs/VERIFICATION.md`、`docs/验收表.md`。
- **实测环境**：Windows 11 x64、官方 `ngspice-47`（`ngspice_con.exe`，SHA-256 已验）、Rust workspace `--locked`。

## 总结论

**已通过 5 轮完整打磨，第 5 轮回归零新增缺陷。** 共实测挖出并从根因修复 **13 项**缺陷（正确/安全 **10** 项、好用/契约 **2** 项、快/资源可靠性 **1** 项），全部先写失败测试再修根因并做 **8 项**变异对照（8/8 全部捕获，累计 15/15）。离线测试增至 **9/9**，真机 `ngspice-47` 集成测试增至 **6/6**，全部通过；`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings` 与 `nexteda-host plugins plugins` SHA-256 校验全绿。

---

## 逐轮审查与修复记录

### 第 1 轮：安全边界、SPICE 命令注入、路径逃逸与符号链接（正确 / 安全）

**看了什么与做了哪些实测**：逐行审读 `src/security.rs`、`src/runner.rs`、`src/discover.rs`、`src/buck.rs`，并在临时目录用真实 `ngspice-47`（`ngspice_con.exe -b -n`）构造 27 组实测探针验证实际解析与副作用（不凭猜测）。

| 编号 | 位置 | 实测确认的缺陷与证据 | 根因修复 |
|---|---|---|---|
| D1 | `src/security.rs:242-249` | `.control` / `.endc` 仅匹配精确相等或后接 ASCII 空格；真机探针证实 `.control\t*comment` 与 `.control; shell ...` 均会进入控制块但绕过 `in_control` 检查 | 按空白/`;`/`*` 切取指令头精确匹配 `.control`/`.endc`，并检查 `.control;` 同行尾随语句 |
| D2 | `src/security.rs:252` | `.inc` 是 `ngspice` 合法的 `.include` 缩写（真机探针 `t1_inc` 实测 `exit=0` 成功引入外部文件），原预检漏掉 `.inc` | 统一纳入 `".include" \| ".inc" \| ".lib"` 并用引号感知参数提取校验 |
| D3 | `src/security.rs:264-325` | 真机 `ngspice-47` 实测 5 类真实命令注入/写文件绕过均生效：① `\shell` 反斜杠转义（`t11_bslash` 创建标记文件）；② `'shell'`/`"shell"` 引号命令（`t26_sqcmd` 创建标记文件）；③ 反引号命令替换 `` echo `echo BACKTICK_RAN` ``（`t4_backtick` 执行）；④ `alias foo shell; foo ...`（`t8_alias` 执行）；⑤ `set rawfile="/outside/raw_out.raw"; write`（`t22_rawfile` 在 `run-dir` 外写出文件）；此外 `$var` 变量展开命令、`load`/`wrs2p`/`circbyline`/`mc_source`/`devload`/`exec`/`sharedsync`/`xgraph`/`plot` 未阻断 | 编写引号感知控制块词法切分 `parse_control_tokens`：全局阻断反引号、拒绝 `$`/`\` 开头命令、去引号后再查扩展 `FORBIDDEN_CMDS`、校验 `source`/`load`/`wrdata`/`write`/`wrnodev`/`wrs2p`/`write_s2p` 参数（拒绝裸 `write`）、阻断危险 `set`/`setcs` 变量并约束 `rawfile` 仅限 `run-dir` 内 |
| D4 | `src/security.rs:316-324` | 真机探针 `t13_redir` 证实 `echo "a>b" > /outside/file` 绕过 `s.find('>')` 并在 `run-dir` 外成功建文件；同时 `wrdata "sub /../../evil.txt"` 因先按空白切词漏检引号内空格后的穿越 | 新增引号与括号深度感知的重定向扫描器 `check_redirections`（逐个校验所有引号外、括号外的 `>`/`>>`，且不对 `let`/`if`/`while`/`dowhile` 比较表达式误报）；文件类命令统一走引号感知 token |
| D5 | `src/security.rs` | 真机探针 `t25_filesource` 证实 XSPICE `.model fsrc filesource (file="/outside/secret.txt")` 可读取 `run-dir` 外任意文件 | 新增 `check_external_file_params` 扫描 `.control` 外的词边界 `file=` 参数并复用 `validate_include_target` 限制在已审批模型或 `run-dir` 内 |
| D6 | `src/runner.rs:189-197`, `src/buck.rs:380-383` | 真机探针 `t7_inc_ctrl` 证实被 `.include` 的模型文件内嵌 `.control` 会直接执行，原 `runner.rs` 仅对 `modelPaths` 跑了加密检测而未跑 `check_spice_security` | 在落盘与启动 `ngspice` 前，对每个已审批 `modelPaths`（及 `buck.rs` 的 `vendorModelPath`）全量执行 `check_spice_security` |
| D7 | `src/discover.rs:84-96,232-271` | ① `run_version_probe` 忽略非零退出码且未要求有效版本号，导致缺失 DLL 或崩溃的假二进制返回 `found: true, evidenceSource: "tool"`；② Ubuntu/Linux `ngspice --version` 输出 `ngspice compiled from ngspice revision 42`（无连字符），原 `parse_ngspice_version` 返回 `None`；③ bundled 目录未校验 `<exe_dir>/ngspice` 与 `bin` 目录是否为联接点 | 强制要求 `exit_code == Some(0)` 且成功解析版本；同时支持 `ngspice-<N>` 与 `ngspice revision <N>`（归一化为 `ngspice-<N>`）；校验 bundled 子目录非符号链接/联接点 |

---

### 第 2 轮：SPICE 物理、解析器、边界输入与 Buck 测试台（正确）

**看了什么与做了哪些实测**：审读 `src/runner.rs`、`src/netlist.rs`、`src/buck.rs`、`src/waveform.rs`，并实跑 `ngspice-47` 验证失败 `.meas`、缺模型与边界参数行为。

| 编号 | 位置 | 实测确认的缺陷与证据 | 根因修复 |
|---|---|---|---|
| D8 | `src/runner.rs:340-386` | 真机 `ngspice-47` 失败测量实际输出 `meas tran never_cross when v(1)=999 failed!` 与 `Error: measure never_cross ...`，而非仅 `key = failed`；原解析器在真机失败 `.meas` 上返回空 `failed_measurements: []`；同时漏抓 `warning, can't find model ...` 逗号告警及 `could not find a valid modelname` 致命错误 | 新增 `meas <analysis> <name> ... failed!` 与 `Error: measure <name>` 提取（去重），纳入 `warning,` / `error:` 告警与缺模型/空网表致命错误检测，并用真机测试 `live_failed_meas_and_non_utf8_log_are_parsed_reliably` 守死 |
| D9 | `src/netlist.rs` | ① `is_passive_refdes` 用裸前缀 `R`/`C`/`L` 匹配，把 `LED1`、`REG1`、`CR1`、`CN1`、`RL1` 误判为理想无源器件；② `parse_spice_instances` 跳过 `+` 续行、未去行内 `;`/`$` 注释、未处理 `PARAMS:` 关键字、用 `bool` 处理 `.subckt` 导致嵌套子电路内部实例泄漏；③ `collect_spice_definitions` 仅匹配空格不匹配 Tab（`.SUBCKT\tNAME` 漏检）；④ 加密库重复读两次且污染 `defined_models`；⑤ 空网表误标 `EvidenceSource::Tool` | 要求无源位号前缀后紧跟数字；实现 `join_spice_logical_lines`、`strip_spice_inline_comment`、`PARAMS:` 截断与 `subckt_depth` 嵌套计数；空白无关解析 `.model`/`.subckt`；单次读取模型库并分离未加密/加密集合；`components.is_empty()` 强制 `EvidenceSource::Unverified` |
| D10 | `src/buck.rs` | ① `validate_buck_params` 漏检负 `rdsOnHighOhm`/`rdsOnLowOhm`/`fbR1Ohm`/`fbR2Ohm`、越界 `maxPoints`、倒置 `voutMinV > voutMaxV` 与百分制 `minEfficiency > 1.0`；② `evaluate_buck_verdict` 把缺失测量值误报为 `unverified_missing_threshold` 且忽略单边 `voutMinV`/`voutMaxV` 越界；③ Buck 超时抛未结构化 `Err` 不落盘 `result.json`；④ `toleranceCorners: true` 写出的 6 个 `corner_*_ac.{cir,log}` 未计入 `report.files` 且未检角点失败/`0.95*vin <= vout`；⑤ 两处重复 `while` 相位归一化存在极大相位值死循环风险 | 补全全部参数与阈值范围校验（带清晰错误提示）；区分 `unverified_missing_measurement` 与 `unverified_missing_threshold` 并检查单边电压越界；超时统一返回结构化 `timed_out`/`unverified` 并落盘 `result.json`；所有角点产物纳入 `report.files` 并守住 `c_vin <= voutTargetV` 跳过告警；抽 O(1) `normalize_loop_phase_deg` |
| D11 | `src/waveform.rs:107-162,190-195` | `render_svg` 在 `log_x=true` 过滤掉 `x <= 0` 后，坐标轴标注仍取未过滤的 `points.first()/last()` 导致标出 `[0, ...]`；`downsample_min_max` 桶边界乘法用 `usize` 存在极端溢出风险；`escape_xml` 漏转义 `'` | 按实际绘制点跟踪 `raw_x_min`/`raw_x_max`；桶下标改用 `u128` 中间计算；补全 `&apos;` 转义 |

---

### 第 3 轮：MCP Schema、错误处理、运行目录与清单一贯性（好用 / 契约）

**看了什么**：逐项核对 `src/mcp.rs`、`nexteda-plugin.json`、`README.md` 与 4 个工具的 Schema、错误返回与 `binary_override` 一致性。

| 编号 | 位置 | 缺陷与证据 | 根因修复 |
|---|---|---|---|
| D12 | `src/mcp.rs:87-145` | ① `NgspiceMcpServer::dispatch_blocking` 中 `ngspice_probe` 忽略 `self.binary_override`（与 `ngspice_run`/`ngspice_buck_analyze` 不一致）；② `ngspice_buck_analyze` JSON Schema 缺少 `exclusiveMinimum: 0` / `minimum: 0` / `minEfficiency: maximum 1` 约束，对调用方不够自说明 | 新增 `probe_ngspice_with_override` 让 `ngspice_probe` 遵循 `binary_override`；补全 `ngspice_buck_analyze` Schema 数值边界并与 `validate_buck_params` 报错文案保持一致（如提示 `use 0.85 for 85%`）；清单 `nexteda-plugin.json` 通过 `nexteda-host plugins plugins` SHA-256 校验 |

---

### 第 4 轮：跨平台 Linux+Windows CI、非 UTF-8 容错、资源回收与性能（快 / 可靠性）

**看了什么与量了什么**：审查 `.github/workflows/ci-core.yml`、`src/runner.rs`、`src/buck.rs` 的管道抽空、编码处理、轮询延迟与跨平台行为，并实测优化前后耗时。

| 编号 | 位置 | 实测确认的缺陷与证据 | 根因修复与前后对比 |
|---|---|---|---|
| D13 | `src/runner.rs:122-165,249`, `src/buck.rs:447,523,631` | ① `execute_child_with_timeout` 用 `read_to_string` 抽空管道，遇 Windows 本地化 GBK 或非 UTF-8 字节会立即报错停止抽空（引发管道满死锁或丢日志）且内存无上限；② `sim.log` / `buck_*.log` 用 `fs::read_to_string(...).unwrap_or_default()`，原厂 `.lib` 注释含单个 Latin-1 `0xB5`（`µ`）字节就会把整份仿真日志静默清空；③ 固定 20 ms 轮询给 ~60 ms 的 AC 仿真带来 ~25% 尾延迟 | 新增 `drain_pipe_lossy_capped`（8 KiB 分块抽空至 EOF、2 MiB 内存截断、`from_utf8_lossy`）与 `read_lossy_capped`；改为 `2 ms → 4 ms → 8 ms → 16 ms → 20 ms` 自适应轮询。**实测对比**：一阶 RC 真机耗时从 **77 ms → 57 ms**（-26%），超时强杀收敛从 **1026 ms → 1003 ms**，`live_ngspice` 总耗时（由 5 条增至 6 条）从 **1.40 s → 1.22 s**；`verifier_r4_non_utf8_log_and_pipe_lossy_recovery` 实测 Latin-1 `0xB5` 日志与 stdout 完整保留 `ok_val = 4.25` |

---

### 第 5 轮：回归复验、变异对照与文档诚实性对齐

**做了什么**：
1. 对本次 Verifier 修复执行 **8 项**变异对照（`M1`–`M8`），每项去掉对应修复后目标测试均以退出码 `101` 失败，恢复后重新编译复验全绿：
   - `M1`：禁用 `security.rs` 反引号检查 → `verifier_r1` 失败（exit=101）
   - `M2`：移除 `security.rs` `.inc` 缩写检查 → `verifier_r1` 失败（exit=101）
   - `M3`：跳过 `runner.rs` 已审批 `modelPaths` 安全预检 → `verifier_r1` 失败（exit=101）
   - `M4`：移除 `discover.rs` `outcome.exit_code != Some(0)` 检查 → `verifier_r2` 失败（exit=101）
   - `M5`：移除 `runner.rs` 真机 `meas ... failed!` 解析 → `verifier_r2` 失败（exit=101）
   - `M6`：退化 `netlist.rs` `is_passive_refdes` 数字后缀检查 → `verifier_r2` 失败（exit=101）
   - `M7`：将 `runner.rs` `read_lossy_capped` 退回 `fs::read_to_string` → `verifier_r4` 失败（exit=101）
   - `M8`：移除 `discover.rs` Linux `ngspice revision ` 解析 → `verifier_r2` 失败（exit=101）
2. 逐项复查全部改动 `git diff`，修正 `netlist.rs` 1 处 Clippy `collapsible_match` 告警并运行 `cargo fmt`；未再发现新缺陷。
3. 同步更新 `docs/ngspice仿真插件.md`、`docs/VERIFICATION.md`、`docs/验收表.md` 中的测试数（离线 9 / 真机 6）、产物数（15 项全追踪）、变异对照数（15 项）与耗时实测数据；保持「未验证项」（宿主代理嵌套作业联调、未加密原厂复杂 `.subckt` 收敛、macOS）如实标注。

## 改动文件清单

- `plugins/sim-ngspice/src/security.rs`
- `plugins/sim-ngspice/src/discover.rs`
- `plugins/sim-ngspice/src/runner.rs`
- `plugins/sim-ngspice/src/netlist.rs`
- `plugins/sim-ngspice/src/buck.rs`
- `plugins/sim-ngspice/src/waveform.rs`
- `plugins/sim-ngspice/src/mcp.rs`
- `plugins/sim-ngspice/tests/offline_tests.rs`
- `plugins/sim-ngspice/tests/live_ngspice.rs`
- `docs/ngspice仿真插件.md`
- `docs/VERIFICATION.md`
- `docs/验收表.md`
- `docs/REVIEWS/2026-12-20-sim-ngspice.md`

## 遗留与未验证项

- **未验证（不挡本 PR，已如实记录）**：① `nexteda-host` 代理拉起 `nexteda-ngspice.exe` 再派生 `ngspice_con.exe` 的两级嵌套 Job Object 回收与 `nexteda://run/...` 联调；② 真实用户本地未加密原厂复杂 Buck `.subckt` 在 `ngspice-47` 下的收敛表现；③ macOS 下的 `ngspice` 发现与进程回收（CI 覆盖 Ubuntu + Windows）。
