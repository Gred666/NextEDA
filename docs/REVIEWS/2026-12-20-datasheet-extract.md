# 2026-12-20 · `datasheet-extract` 纯 Rust 双引擎手册参数抽取插件打磨记录（#252）

- **审查模式**：独立 Verifier「打磨」模式（五轮深查：整体、代码与数据、体验与可读性、性能与资源、回归与变异对照）
- **审查范围**：分支 `antigravity/252-datasheet-extract`（审前基线提交 `7b4f4ab`，Draft PR #292）中的 `plugins/datasheet-extract/`、`docs/手册参数抽取插件.md`、`docs/VERIFICATION.md`、`docs/验收表.md`（工作区 `D:\Resonance\.antigravity\worktrees\252-datasheet-extract`）
- **审查执行**：`antigravity / gemini-neon-high`

---

## 一、五轮深查过程摘要

### 第 1 轮 · 整体（架构对齐、依赖/许可审计、宿主契约与文档核实）
- **核查动作**：对照 `AGENTS.md`、`docs/ENGINEERING.md`、`docs/PITFALLS/host.md`、`crates/plugin-sdk/src/lib.rs`、`crates/host/src/runs.rs`、`crates/host/src/plugin_proxy.rs` 与 `docs/手册参数抽取插件.md`；执行 `cargo metadata` + `cargo tree -p nexteda-datasheet -e normal` 全量审计 165 个第三方传递依赖许可与零网络客户端 crate；运行基线 `cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked -p nexteda-datasheet`（6/6）与 `nexteda-host plugins plugins`。
- **关键发现**：
  1. **依赖与许可全部合规**：165 个第三方传递 crate 全部为纯宽松 OSI 许可（`MIT`、`Apache-2.0`、`BSD-3-Clause`、`Zlib`、`0BSD`、`Unlicense`、`Unicode-3.0`，零 AGPL/GPL/LGPL/SSPL/BUSL），零 HTTP/网络客户端 crate；`nexteda-plugin.json` 清单与 `README.md` 的 `contentSha256` 经 `nexteda-host plugins plugins` 验签通过。
  2. **[体验/文档对齐] `docs/手册参数抽取插件.md` 第 3–4 节与第 5 节演进说明易混淆**：第 3.1/4.1 节仍保留初代 `pdfium.dll` 与 `THIRD_PARTY_LICENSES/pdfium/` 表述而未在节首注明已被第 5 节纯 Rust 方案取代。已在第 3 节首补充演进说明，避免后续维护者误以为仓库仍需附带 PDFium C++ 许可目录。

### 第 2 轮 · 代码与数据（正确性、坐标对齐、安全边界与零静默漏检）
- **核查动作**：逐行核查 `src/io.rs`、`src/engine.rs`、`src/mcp.rs`、`src/main.rs`，并对照 `pdfplumber 0.4.1`（`pdf.rs`、`page_geometry.rs`）与 `hayro-syntax 0.10.0`（`page.rs`、`pdf.rs`）源码核实坐标系、加密 PDF 行为与边界条件；所有问题均先写失败测试复现，再从根因修复。
- **关键发现与修复**：
  1. **[缺陷 · 正确/崩溃] `src/engine.rs:786-792` `extract_glyphs_in_bbox` 非传递 `sort_by` 比较器**：`(a.y - b.y).abs() <= 3.0` 违反严格弱序（存在 `C < B < A < C` 环）。实测 36 个逐级微移 1.8 pt 的上/下标或基线抖动字形被完全上下颠倒为 `"ZYX...210"`（大单元格下会直接触发 Rust stdlib `sort_by` panic）。**修法**：每页按 `y` 严格全序（`total_cmp`）预排一次，格内二分定位 Y 带宽后按每行首字基线 `base_y` 聚类成行，再按 `(x, y)` 严格全序排序。
  2. **[缺陷 · 正确/坐标] `src/engine.rs:297-298, 536, 543-554` MediaBox vs CropBox 坐标错位**：`pdfplumber 0.4.1` 显式使用 MediaBox 输出 `cell.bbox`/`page.width()`，而 `hayro 0.10.0` 按 `intersected_crop_box` 平移 `(-crop_box.x0, -crop_box.y0)` 解析字形与切图。在带裁切边（如 `/MediaBox [0 0 684 864] /CropBox [36 36 648 828]`）的真实半导体手册上，双引擎坐标整体偏移 36 pt，导致全表误报分歧、`scan` 尺寸与 `datasheet_crop` 不一致且行切片错位。**修法**：新增 `plumber_to_hayro_offset` 覆盖 0°/90°/180°/270° 四种旋转，把 Path 1 单元格/表 bbox 统一换算到可见页面（CropBox）坐标系，并在 `scan` 输出 `hayro_page.render_dimensions()`。
  3. **[缺陷 · 正确/零静默漏检] `src/engine.rs:538-542` Path 1 空单元格直接跳过，丢弃 Path 2 抽出的文本**：若 `pdfplumber` 因字体/CMap 限制把某格解为空而 `hayro` 实际抽出了内容，`if p1_raw.is_empty() { continue; }` 会静默丢格且不切图。**修法**：先取 `p2_raw` 再判空，仅两路皆空才跳过；`evaluate_cell_agreement` 显式将 `n1.is_empty() && !n2.is_empty()` 判为 `Single / TextUnverifiable / Unverified` 并切图。
  4. **[缺陷 · 正确/零静默漏检] `src/engine.rs:473-516` 带矢量框线的扫描/坏字形页静默输出 0 条 fact 且 0 张切片**：原逻辑 `if text_layer != Ok && tables.is_empty()` 在页面含矢量表格框线但文字为光栅图（单元格全空）时既不触发页级兜底也不产生单元格 fact。**修法**：改为表格循环后检查 `text_layer != Ok && page_facts.is_empty()`，确保必出页级 `Unverified` 记录与满页 PNG。
  5. **[缺陷 · 正确/数据清理] `src/engine.rs:561-585, 611-624` 单页 >512 KiB 熔断残留孤儿 PNG 且缺失 `oversize` 切片**：原实现先边遍历边向磁盘写最多 16 张行 PNG 并加入 `files`，再测 JSON 字节超 512 KiB 后仅丢 `page_facts`，实测残留 16 张孤儿 `p1_t0_r*.png` 且未生成 `crops/p1_oversize.png`。**修法**：循环内只规划 `pending_crops`，先校验 `serialized_page_bytes <= MAX_PAGE_RESULT_BYTES`；超限时仅输出 `crops/p<N>_oversize.png`，零孤儿文件。
  6. **[缺陷 · 安全] `src/io.rs:47-58, 97-119` 祖先目录联接/符号链接、`..` 穿越与打开后句柄类型未校验**：原实现仅对末级路径调用 `symlink_metadata`，实测 Windows `mklink /J` 构造的目录联接下嵌套的 `junction/empty_sub` 与 `junction/sample.pdf` 均可绕过检查；`validate_run_dir` 也未拒绝 `..` 段。**修法**：新增 `ensure_ancestors_not_redirected` 逐级校验所有祖先段（保留 macOS `/var`/`/tmp`/`/etc` 系统链接豁免），`validate_run_dir` 拒绝 `Component::ParentDir`，`load_pdf_bytes` 在 `File::open` 后复检 `file.metadata()?.is_file()`；同时新增真实 `/Encrypt` PDF 拒载回归测试。
  7. **[缺陷 · 正确/边界] `src/engine.rs:925-973, 1027-1050` 重复页绕过 `maxItems=8` 与近边界 `bboxPt` 舍入退化**：`normalize_requested_pages` 仅检查去重后的 `unique.len() <= 8`，导致 `[1; 9]` 绕过 schema 上限；`compute_crop_geometry` 未检查 clamp 后面积 > 0 且将 `round2` 后的坐标传回 `Affine::translate`，使 `[611.999, 10, 612.0, 50]` 上报零宽 `[612.0, 10, 612.0, 50]` 并渲染空白；另 `extract` 中若异常表行框在页外导致 `inflate_and_clamp` 面积归零会直接炸毁整次抽取。**修法**：在 `normalize_requested_pages` 与 `mcp.rs` 均校验原始 `pages.len() <= max_pages`；`compute_crop_geometry_raw` 校验 clamp 后正面积、以未舍入坐标渲染并保证上报 bbox 正宽高；页外退化行框自动回退整页切图；`has_garbled_glyph` 补充 `\u{FFFF}` 与增补私用区检测。

### 第 3 轮 · 体验与可读性（MCP 取消协议、快失败校验与报错清晰度）
- **核查动作**：对照 `crates/host/src/plugin_proxy.rs` 与 `docs/PITFALLS/host.md` 检查常驻 MCP 服务的取消语义、入参校验顺序、可读文本换行与告警文案。
- **关键发现与修复**：
  8. **[体验/协议] `src/mcp.rs:219-253` 忽略 MCP `notifications/cancelled`（`context.ct`）**：宿主超时或客户端取消后阻塞线程仍继续解析并写盘。**修法**：新增 `CancelCheck` 与 `dispatch_blocking_with_cancel` / `*_with_cancel`，在读盘前、开 PDF 前、每页开始前、每张 PNG 渲染前与写 `scan.json`/`extract.json` 前检查 `context.ct.is_cancelled()`，取消后零后续落盘。
  9. **[体验/快失败] `src/mcp.rs:133-187, 337-358` 廉价入参校验晚于 50 MiB 读盘与双引擎解析**：原实现在传 `dpi=999`、`page=0`、`pages=[]` 或 `[1; 9]` 时仍先读盘并双引擎打开 PDF。**修法**：在读盘前完成 `page >= 1`、`dpi`、`!pages.is_empty()`、`pages.len() <= max_items`、`bboxPt` 有限性与正面积校验，错误消息直接指向违规参数。
  10. **[体验/可读性] `src/engine.rs:580-583, 763-769`**：达到单页自动切图上限时避免产生前导分号 `"; per-page..."`；`glyphs_to_plain_text` 在行间 `|Δy| > 3.5 pt` 插入换行，防止 `scan` 关键字检索与 `read_text` 回退把相邻行粘连成无空格长串。

### 第 4 轮 · 性能与资源（基线测量、复杂度消除与同条件交替对照）
- **核查动作**：使用 `--release` 产物经真实跨进程 `nexteda-datasheet.exe mcp`（Node.js stdio 客户端，预热后 5 轮取中位数）测量三类典型工作负载。
- **发现与实测前后对比**：
  11. **[性能 · 算法] `src/engine.rs:771-785` `extract_glyphs_in_bbox` 从 `O(cells × glyphs)` 降为 `O(cells × log(glyphs))`**：每页预排序 `p2_collected.glyphs` 后用 `partition_point` 仅扫描目标行 Y 带宽；同时超页（>512 KiB）延迟渲染避免白白光栅化 16 张将被丢弃的 PNG。
  12. **[性能 · 渲染] `src/engine.rs` `render_pending_crops` 多行切图自适应单次光栅化**：当同一页待切图数 `>= 4`（真手册实测每页 10–16 张）且整页在像素上限内时，改为整页光栅化 1 次再内存切片编码 PNG（并标记 `set_may_have_transparency(false)` 跳过反预乘），`< 4` 张时保留直接局部 `render_into` 以省内存和像素开销。
- **Release 实测中位数对比（5 轮交替，Windows 11 x64）**：
  - 400 格稠密表（50×8，约 4,800 字形，无切图）：改前基线 `47.93 ms` → 改后 `35.68 ms`（**-25.6%**）
  - 稠密表 16 行 200 DPI 切图（`direct_crops` vs `single_pass` 同条件交替）：`121.22 ms` → **`94.44 ms`（-22.1%，单页省 26.8 ms）**
  - 仅 2 行小图（同条件交替验证阈值合理性）：直接局部渲染 `28.74 ms` 优于整页切片 `35.71 ms`，因此将单次整页切片阈值精确设为 `pending.len() >= 4`，兼顾两种场景最优。

### 第 5 轮 · 回归与变异对照（全量检查、12 项变异对照、重编终检）
- 跑完 12 项变异对照（全部击杀）后恢复源码并重新编译 debug 与 release 二进制（遵守 `docs/PITFALLS/host.md`），执行全套回归检查；终检完整 `git diff origin/main...HEAD`，确认无范围外改动、无临时文件、所有文件 UTF-8 无 BOM 且 LF 换行。

---

## 二、验证与变异对照证据

### 全量回归命令与结果
- `cargo fmt --all -- --check` → 通过（exit 0）
- `cargo clippy --locked --all-targets -- -D warnings` → 通过（exit 0，零告警）
- `cargo test --locked -p nexteda-datasheet` → **14/14 全部通过**（原 6 项 + 新增 8 项回归与负例测试）
- `cargo run --locked --quiet -p nexteda-host -- plugins plugins` → 通过（`nexteda.datasheet-extract` 验签通过）
- `cargo tree -p nexteda-datasheet -e normal` + `cargo metadata` 许可审计 → 165 个第三方传递依赖 100% 宽松 OSI、零 AGPL/GPL/网络客户端 crate

### 变异对照结果（12/12 全部击杀）
| 编号 | 临时撤销的修复 | 失败的守护测试 | 结果 |
| --- | --- | --- | --- |
| M1 | `engine.rs` `plumber_to_hayro_offset` 0° 退回 `(0.0, 0.0)` | `cropbox_pages_align_dual_engine_and_crop_coordinates` | exit 101（击杀） |
| M2 | `engine.rs` `extract_glyphs_in_bbox` 退回相邻链式 `y` 聚类 | `superscript_baseline_jitter_cells_do_not_panic_and_preserve_order` | exit 101（击杀） |
| M3 | `engine.rs` `extract_internal` 仅凭 `p1_raw.is_empty()` 跳过单元格 | `scanned_vector_grid_and_path1_missed_cell_never_silently_drop` | exit 101（击杀） |
| M4 | `engine.rs` 退回 `text_layer != Ok && tables.is_empty()` | `scanned_vector_grid_and_path1_missed_cell_never_silently_drop` | exit 101（击杀） |
| M5 | `engine.rs` 关闭 `serialized_page_bytes > MAX_PAGE_RESULT_BYTES` 熔断 | `oversize_page_discards_facts_writes_only_oversize_png_and_no_orphan_crops` | exit 101（击杀） |
| M6 | `io.rs` `validate_run_dir` 跳过 `ensure_ancestors_not_redirected` | `junction_ancestor_symlink_parent_traversal_and_encrypted_pdf_are_rejected` | exit 101（击杀） |
| M6b | `io.rs` `load_pdf_bytes` 跳过 `ensure_ancestors_not_redirected` | `junction_ancestor_symlink_parent_traversal_and_encrypted_pdf_are_rejected` | exit 101（击杀） |
| M7 | `mcp.rs` `required_pages` 跳过 `arr.len() <= max_items` | `duplicate_page_overflow_zero_page_nan_and_edge_bbox_are_rejected` | exit 101（击杀） |
| M7b | `engine.rs` `normalize_requested_pages` 跳过 `pages.len() <= max_pages` | `duplicate_page_overflow_zero_page_nan_and_edge_bbox_are_rejected` | exit 101（击杀） |
| M8 | `engine.rs` `compute_crop_geometry_raw` 去掉正宽上报保护 | `duplicate_page_overflow_zero_page_nan_and_edge_bbox_are_rejected` | exit 101（击杀） |
| M9 | `engine.rs` `check_cancelled` 置为空操作 | `cancelled_request_aborts_without_writing_run_files` | exit 101（击杀） |
| M9b | `mcp.rs` `dispatch_blocking_with_cancel` 跳过 `is_cancelled()` | `cancelled_request_aborts_without_writing_run_files` | exit 101（击杀） |

---

## 三、遗留与未验证项

- **未验证（受环境/分工所限，已在功能文档第 6 节如实登记）**：
  1. Linux / macOS 实机运行（本次已静态核查 `#[cfg(windows)]`、`#[cfg(unix)]` 与 `#[cfg(target_os = "macos")]` 分支，待 CI Ubuntu 实跑确认）；
  2. 80 项人工真值表与单元格级语义映射的端到端自动化评分脚本（待 #255 `testcases/` runner 接入）；
  3. 真实多页老旧扫描器件手册 PDF（当前以合成无文字层及带矢量框线无文字层 PDF 覆盖）。
- **低优先级风险（不挡合入）**：
  1. `load_pdf_bytes` 在不新增 `windows-sys` / `libc` 依赖前提下，已做祖先段 `symlink_metadata` 检查与 `File::open` 后 `file.metadata()?.is_file()` 校验；若未来需要防高并发本地符号链接 TOCTOU 替换，可复用宿主 `open_contained`（`GetFinalPathNameByHandleW` / `O_NOFOLLOW`）思路下沉到 `nexteda-plugin-sdk`。
