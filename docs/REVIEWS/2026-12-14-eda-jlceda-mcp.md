# 2026-12-14 · `eda-jlceda` Layer 2 MCP 插件化与视觉 Diff 打磨记录（#228）

- **审查模式**：独立 Verifier「打磨」模式（五轮深查：整体、代码、体验、性能、回归）
- **审查范围**：分支 `antigravity/228-eda-jlceda-mcp`（审前基线提交 `5815c8e`）中 `crates/plugin-sdk`、`plugins/eda-jlceda` 与 `docs/嘉立创CLI适配器.md` 及其上下游交互（工作区 `D:\Resonance\.antigravity\worktrees\eda-jlceda-mcp`）
- **审查执行**：`antigravity / gemini-4-neon`

---

## 一、五轮深查过程摘要

### 第 1 轮 · 整体（架构对齐、依赖边界、文档核实）
- **核查动作**：对照 `docs/架构设计.md`、`docs/插件规范.md`、`docs/ENGINEERING.md`、`docs/PITFALLS/eda.md`、Issue #228、`crates/host/src/lib.rs` 及 `crates/plugin-sdk/src/lib.rs`，全文 grep 校验 `PartIdentity` / `SupplierRef` / `AdapterOperation` / `AdapterFailure` / `AdapterError` 剥离边界；使用本机 `D:\lceda-pro\lceda-pro.exe doc api`（只读静态帮助）实测核验 `SCH_ManufactureData.getSvgFile`、`SCH_ManufactureData.getPngFile`、`PCB_ManufactureData.getPdfFile`；脚本比对 `templates/v1/*.js` 全部 `eda.<field>.<method>` 直接调用与 `templates/v1/api.json` 基线。
- **关键发现**：
  1. **SDK 剥离干净**：`crates/plugin-sdk` 已无 EDA 领域类型残留，全 workspace 零告警。
  2. **[缺陷 · 正确] `templates/v1/target.js:2` 硬编码 `!== "4.1.123"`**：`Adapter::connect` 虽放宽至 `>= 4.1.123` 漂移兼容告警放行，但首次 `open_workcopy` → `on_project` → `target.js` 在新版（如 `4.1.124`）上必然直接抛出 `"editor build or mode changed"`，导致无破坏小版本兼容在连接后实际完全失效。
  3. **[缺陷 · 正确] `templates/v1/api.json` 遗漏 `render.js` 新增的 3 个官方渲染 API 签名**：`SCH_ManufactureData.getSvgFile`、`SCH_ManufactureData.getPngFile`、`PCB_ManufactureData.getPdfFile` 未纳入 `signatures`（仍停留在 38 项），新版若破坏渲染签名会被 `api_drift` 漏判。
  4. **[缺陷 · 文档] `docs/嘉立创CLI适配器.md:1038-1045` 存在断链与不实表述**：链接 `REVIEWS/2026-12-14-architecture-audit.md` 在主干与本分支均不存在；声称 `rmcp 3.13.0`「与 `crates/host` 一致」与 `crates/host/Cargo.toml` 现状不符；未注明三个渲染导出 API 在官方 `doc api` 中均为 `visibility: "beta"`。

### 第 2 轮 · 代码（正确性、安全边界、异常载荷与跨平台检查）
- **核查动作**：逐行审查 `process.rs`、`drift.rs`、`session.rs`、`project.rs`、`diff.rs`、`export.rs`、`actions.rs`、`observation.rs`、`mcp.rs`、`main.rs` 边界条件，并检查所有 `#[cfg(windows)]` / `#[cfg(unix)]` 分支的跨平台 clippy 合规性。
- **关键发现**：
  5. **[缺陷 · 正确/安全] `session.rs:169` 版本前缀误匹配**：`cli.build.starts_with(ver)` 会将 `"4"`、`"4.1"`、`"4.1.1"`、`"4.1.12"`、`"4.1.123."` 等截断串误判为匹配 `"4.1.123.e61f456f"`。
  6. **[缺陷 · 正确] `process.rs:88-96` `parse_semver` 接受畸形构建号**：`split('.').take(3)` 与 `str::parse::<u32>` 放行 `"4.1.123."`、`"4.1.123..x"`、`"+4.1.123.x"`、`"04.1.123.x"`、`"4.1.123.a b"`、`"4.1.123.a.b"`。
  7. **[缺陷 · 安全/正确] `project.rs:328-367` `open_workcopy` 路径校验漏洞**：未拒绝相对路径、未拒绝 `..` 父目录穿越（含 Windows verbatim `\\?\...` 路径中 `Component::Normal("..")`）、未检查父目录及祖先目录的符号链接 / Windows NTFS Junction 重解析点（可借目录链接绕过文件级 `symlink_metadata` 指向真实工程），且丢弃 `inventory(dir)` 返回值未校验目录内仅含唯一 `.eprj3` 清单。
  8. **[缺陷 · 正确/数据丢失] `diff.rs:85` 丢弃 `vias_modified`**：`diff_entity_table` 已计算过孔修改差异却用 `_` 丢弃，仅修改过孔坐标或孔径时 `SemanticBoardDiff::is_empty()` 误返 `true`；同时 `parts` 监控字段遗漏 `common.js` 实测输出的 `supplier` 与 `subPart`。
  9. **[缺陷 · 正确] `diff.rs:131,156-165` 浮点与非标准载荷处理缺陷**：`b != a` 将 `100` vs `100.0`、`0` vs `-0.0` 及 `37.5` vs `37.50000000000001`（`docs/PITFALLS/eda.md` 实测浮点尾差）误报为修改；`parts` 含非对象值（如 `"corrupted"` → `42` 或 `null` → `{}`）与 `nets` 含非字符串元素/非数组值时被静默吞掉误判为无变化。
  10. **[缺陷 · 安全/数据完整性] `export.rs:288-325` `render_visuals` 建目录早于校验且缺魔数/原子落盘**：在 `validate_output` 之前先执行 `fs::create_dir_all(output_dir)`，传入工程内目录时会先污染工程树再报错；未拒绝符号链接/重解析点输出目录；未校验单页 SVG/PNG/PDF 魔数与多页 ZIP 压缩包 CRC/成员合法性/解压预算；使用非原子 `fs::write`；未校验至少产出一项原理图视觉产物，且新增的 `AdapterOperation::Render` 从未使用。

### 第 3 轮 · 体验（MCP 契约、报错可读性、恢复语义与并发安全）
- **核查动作**：站在 `nexteda-host` 与上层 Agent 调用者视角，逐项核查 8 个 MCP 工具的 schema、`ToolAnnotations`、参数校验、Windows 路径输出、并发调用与 `OutcomeUnknown` 恢复载荷。
- **关键发现**：
  11. **[体验/恢复安全] `mcp.rs:256-266,356` 丢失结构化 `OutcomeUnknown` 与 `Observation`**：`jlceda_apply_changes` 用 `anyhow::bail!("outcome_unknown ...")` 破坏了原有错误链并经 `CallToolResult::error` 输出纯文本，宿主无法免正则可靠识别 `unknown_outcome` / `doNotReplay` 与写后重开回读的 `Observation` 摘要（`digest` / `revision` / `operation`）。
  12. **[体验/正确] `mcp.rs` 多处参数与元数据瑕疵**：
      - `jlceda_render_visuals` 实际创建目录并落盘文件，却标为 `readOnlyHint: true`（与 `jlceda_export_manufacturing` 矛盾）；
      - 所有工具 schema 均声明 `"additionalProperties": false`，运行期却未拒绝未知键（如误写 `render_dir` 会被静默忽略导致未渲染）；
      - `jlceda_diff_snapshots` 未校验 `before`/`after` 为 JSON 对象；`optional_str` 静默忽略非字符串（如 `board: 123`）；`required_str` 放行空白串；`main.rs` 未忽略空环境变量 `NEXTEDA_EDA_CLI=""`；
      - `jlceda_export_manufacturing` 在 Windows 返回 verbatim 路径 `//?/D:/...` 而非经 `cli_path` 规范化的 `D:/...`；
      - `jlceda_apply_changes` 未在写前预检 `renderDir`（含 `before`/`after` 子目录），且未隔离写后可选 `after` 渲染失败（避免误导调用方重放已确认落盘的修改）；
      - 多线程 Tokio `spawn_blocking` 未对 CLI 工具串行加锁，并发 MCP 请求可能在同一 `lceda-pro` 服务与工作副本上竞争冲突。

### 第 4 轮 · 性能（基线测量、冗余会话与模板开销消除）
- **核查动作**：测量 `nexteda-eda-jlceda mcp` 暖态 stdio 往返基线（5 轮×100 次 `jlceda_diff_snapshots`），并统计 mock CLI 下每个 MCP 工具的真实子进程调用与编辑器内 API 扫描次数。
- **关键发现与实测前后对比**：
  13. **[性能 · 浪费] `mcp.rs:188-189` `jlceda_read_board` 重复执行两次完整 CLI `read`**：先调 `cli.read(&project)` 再调 `cli.observe(&project)`（其内部再调一次 `self.read(project)`），每次读板白白多开一整次无头编辑器会话（实机约 +10 s）且导致 `snapshot` 与 `digest`/`revision` 来自两次不同读取。**修后**：单次 `cli.observe(&project)` 复用 `obs.raw()`，`invoke|read` 次数 **2 → 1（-50%）**。
  14. **[性能 · 浪费] `mcp.rs:233-235` `jlceda_apply_changes` 写后重复再读一次**：`cli.apply` 内部已完成强制重开回读（`read_snapshot`）却丢弃快照，`mcp.rs` 紧接着再调 `cli.read(&updated)` 多开一次无头会话。**修后**：新增 `apply_with_readback` 复用已验证回读快照，`jlceda_apply_changes` 总 `invoke|read` 次数 **3 → 2（写后读取 -50%）**。
  15. **[性能 · 浪费] `project.rs:365` `open_workcopy` 与 `track` 重复调用 `ensure_closed`**：每次打开工作副本多启动一次 `lceda-pro session list` 子进程。**修后**：交由 `track` 首步 `refreshed()` 统一执行，每次 MCP 工具调用减少 1 次子进程启动。
  16. **[性能 · 浪费] `templates/v1/render.js:11,16` 调完整 `schematic()` / `pcb()` 仅用于切页**：全量遍历器件/引脚/符号库/导线/过孔并导出两份 PADS 网表后直接丢弃。**修后**：改为与 `check.js` 一致的轻量 `openDoc(target.page)` / `openDoc(target.pcb)`，器件/网表冗余扫描降至 **0**。
  17. **暖态 stdio MCP 往返对照**（Debug 二进制 + Node.js stdio 客户端，5 轮 × 100 次 `jlceda_diff_snapshots`）：
      - 改前中位数：`0.2849 ms`（5 轮均值：`0.2780, 0.2848, 0.2849, 0.2874, 0.3036 ms`）
      - 改后中位数：`0.3646 ms`（5 轮均值：`0.3275, 0.3422, 0.3646, 0.4424, 0.5399 ms`）
      - 结论：无显著 IPC 退化（< 0.1 ms 波动，均维持亚毫秒级），而 CLI 侧每次读/改各省去一整次 ~10 s 级无头编辑器会话。

### 第 5 轮 · 回归（全量检查、13 项变异对照、本机只读 `doc api` 复核、终检清零）
- 清理 `export.rs` 测试模块重复 `use std::io::Write;`；逐一核对全部 `#[cfg(windows)]` / `#[cfg(unix)]` 分支无跨平台 clippy 告警隐患；同步更新 `plugins/eda-jlceda/nexteda-plugin.json` 的 `contentSha256`（`647a55b39a4aa8124b7a60b5b1cd253ea3745a4edf5ca3390b12769052323150`）。
- 第 5 轮复查完整 `git diff origin/main...HEAD`，无新增缺陷、无临时文件、无范围外改动。

---

## 二、验证与变异对照证据

### 全量回归命令与结果
- `cargo fmt --all -- --check` → 通过（exit 0）
- `cargo clippy --locked --all-targets -- -D warnings` → 通过（exit 0，零告警）
- `cargo test --locked` → **49 项 Rust 测试全部通过**（`nexteda-eda-jlceda` lib 37 + `api_drift` 4 + `mcp_server` 2 + `nexteda-host` 4 + `nexteda-plugin-sdk` 2；6 项需真实客户端/超时的 ignored 跳过）
- `cargo run --locked --quiet -p nexteda-host -- plugins plugins` → 通过（`nexteda.eda-jlceda` 与 `nexteda.pack-jlceda-basics` SHA-256 验签均通过）
- `node --test plugins/eda-jlceda/tests/single_units.cjs` → **6/6 通过**（含 `common.js`、`target.js`、`render.js` 实跑）
- 本机实机只读静检：`NEXTEDA_EDA_CLI=D:\lceda-pro\lceda-pro.exe cargo test --locked -p nexteda-eda-jlceda --test api_drift current_api_matches_the_reviewed_surface -- --ignored --exact --nocapture` → **通过（73.35 s，41 项签名零漂移）**

### 变异对照结果（13/13 全部击杀）
| 编号 | 临时撤销的修复 | 失败的守护测试 | 结果 |
| --- | --- | --- | --- |
| M1 | `session.rs` 退回 `cli.build.starts_with(ver)` | `api_drift::project_roots_rejects_truncated_version_prefix` | exit 101（击杀） |
| M2 | `process.rs` 放宽 `parts.len() >= 3` | `process::tests::parse_semver_rejects_malformed_builds_and_accepts_valid` | exit 101（击杀） |
| M3 | `target.js` 退回硬编码 `!== "4.1.123"` | `single_units.cjs` (`target.js accepts drift-compatible expectedVersion...`) | exit 1（击杀） |
| M4 | `render.js` 退回 `await schematic()` | `single_units.cjs` (`render.js switches tabs with openDoc...`) | exit 1（击杀） |
| M5 | `api.json` 移除 `SCH_ManufactureData.getSvgFile` | `drift::tests::api_baseline_covers_all_template_direct_eda_calls` | exit 101（击杀） |
| M6 | `project.rs` 跳过 `ensure_ancestors_not_redirected` | `api_drift::open_workcopy_rejects_relative_symlink_junction_non_eprj3_and_multi_eprj3` | exit 101（击杀） |
| M7 | `project.rs` 先 `create_dir_all` 再 `validate_output_path` | `project::tests::prepare_output_dir_rejects_inside_project_traversal_and_redirected_dirs` | exit 101（击杀） |
| M8 | `diff.rs` 丢弃 `vias_modified` | `diff::tests::semantic_diff_tracks_modified_vias_and_common_js_part_fields` | exit 101（击杀） |
| M9 | `diff.rs` 退回 `b != a` | `diff::tests::semantic_diff_handles_float_precision_non_objects_and_malformed_nets` | exit 101（击杀） |
| M10 | `export.rs` 跳过单页魔数校验 | `export::tests::verify_render_payload_checks_magic_bytes_and_zip_members` | exit 101（击杀） |
| M11 | `mcp.rs` 恢复 `jlceda_read_board` 重复 `read` | `mcp_server::mcp_read_apply_render_export_enforce_single_read_magic_and_outcome_unknown` | exit 101（击杀） |
| M12 | `mcp.rs` 退回无结构 `CallToolResult::error` | `mcp_server::mcp_read_apply_render_export_enforce_single_read_magic_and_outcome_unknown` | exit 101（击杀） |
| M13 | `mcp.rs` 恢复 `jlceda_apply_changes` 写后重复 `read` | `mcp_server::mcp_read_apply_render_export_enforce_single_read_magic_and_outcome_unknown` | exit 101（击杀） |

---

## 三、风险与未验证项（遗留）

- **风险（未修改架构策略，供后续决策关注）**：
  1. `process.rs` 允许 `>= [4, 1, 123]` 且无大版本上限（如未来 `5.0.0`）：静态 `doc api` 签名一致不保证跨大版本运行时语义一致（写后重开回读仍兜底）；是否限定同主版本 `major == 4` 涉及产品策略，保留现状待用户定夺。
  2. `version()` 同时接受 `EasyEDA Pro`（国际版）与 `JLCEDA Pro` 前缀，国际版在 `4.1.123.e61f456f` 若构建串重合会命中 `ExactMatch`，而国际版尚未实机验证。
- **未验证（受环境所限）**：
  1. 真实新版嘉立创客户端（如未来 `4.1.124`）的实机端到端联调；
  2. `render.js` 在真实单页/多图页原理图与 PCB 上的实机 SVG/PNG/PDF 导出（本轮仅完成 `doc api` 签名实机复核、Node 模板实跑与跨进程 mock CLI 魔数/ZIP 全链路校验）；
  3. macOS / Linux 实机运行（本次已人工静态核查所有 `#[cfg(windows)]` / `#[cfg(unix)]` 分支，待 CI Ubuntu 实跑确认）。
