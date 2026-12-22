# 五轮打磨审查记录：用例 6 四层板受控阻抗与多层检查（#301）

- **日期**：2026-12-22
- **模式**：打磨（五轮全过：整体 → 代码 → 体验 → 性能 → 回归）
- **审查范围**：分支 `antigravity/301-case6-impedance`（PR #319，对应 Issue #301），基于最新 `origin/main`（`d9788036`）变基并打磨
- **覆盖文件**：`testcases/06-esp32s3-usb-4layer/*`、`testcases/README.md`、`docs/VERIFICATION.md`、`docs/验收表.md`、`docs/REVIEWS/2026-12-22-case6-impedance.md`
- **审查者**：Antigravity Verifier（`gemini-neon-high`）

---

## 第一轮：整体（验收标准、治理边界、CI 零冲突、文档与链接）

### 看了什么
- 逐条核对 Issue #301 全部验收项与 `testcases/run.mjs`（#255 运行器约定）及 `plugins/pack-stackup-jlcpcb`、`plugins/impedance-check` 源码（`lib/board-check.mjs`、`mcp/server.mjs`）。
- 核对与最新 `origin/main`（`d9788036`）的对齐：`.github/workflows/ci-core.yml`、`testcases/README.md`、`docs/VERIFICATION.md`、`docs/验收表.md`。
- 核对全部改动文件的编码（UTF-8 无 BOM）、换行符（纯 LF）与所有相对 Markdown 链接及锚点。

### 发现与修复
1. **`.github/workflows/ci-core.yml` 冗余改动导致与主干冲突（已修）**：原初版提交修改了 `.github/workflows/ci-core.yml` 追加用例 6 专用步骤；核查最新 `origin/main` 发现 `ci-core.yml` 已自动执行 `node --test "testcases/lib/*.test.mjs" "testcases/*/*.test.mjs"` 与 `node testcases/run.mjs all --offline --out testcases/.out`。变基时恢复 `.github/workflows/ci-core.yml` 与 `origin/main` 完全一致，消除与并合分支的无谓冲突。
2. **文档对齐（已修）**：变基合并时完整保留主干已落地的用例 1、3、5 进展及 DeepSeek / 通义千问多模型排期行，同步补入用例 6 实测结论与本审查记录链接；确认 `design.md` 锚点 `#12-对照-originmain27a4f44的事实核实` 与 `docs/叠层与受控阻抗检查插件.md` 标题精确匹配，无死链、无 `docs/决策记录.md` 等不存在路径。
3. **证据口径核实**：确认 1.5 mm 换层缝合地孔在 ESP32-S3 HDG、USB 2.0 §7.1.1.3 与 JLCPCB 阻抗资料中均未定为硬性放行门槛，用例显式断言 `severity: "P1"`、`counts.P0 === 0`、`thresholdStatus: "provisional"`、`thresholdEvidenceSource: "unverified"`；工厂实测阻抗条 TDR 回填（`SI-005`）离线显式报告 `status: "unverified"` 且 `--strict` 退出码 `1`，不伪造 `measurement` 通过。

---

## 第二轮：代码（正确性、断言严密性、防漂移与去硬编码）

### 查出的缺陷与根因修复
1. **缺少受控阻抗要求表产物（`testcases/06-esp32s3-usb-4layer/case.mjs`）**：Issue #301 明确要求「算出单端 50 Ω 和差分 90 Ω 的线宽线距，出阻抗要求表」。初版仅落盘原始 `stackup-and-solve.json`，未产出可读的阻抗要求表。
   - **修复**：新增 `renderImpedanceRequirementsTable()` 并在运行目录证据中写出 `impedance-requirements-table.md`，在 `06-stackup-pack-and-solve` 与 `06-fab-coupon-tdr-backfill` 中引用，并用 `case.test.mjs` 校验文件存在及关键内容。
2. **约束与夹具一致性防漂移缺口（`testcases/06-esp32s3-usb-4layer/case.mjs`）**：初版未校验 5 份板卡夹具的 `stackupId` 全程锁定、未校验 `board_good.json` 走线宽度与 `imp_solve` 综合线宽一致、未校验 `constraints.json` 未硬编码 `widthMm`（防绕过 `pcbGeometry.traces` 宽度提取），且未校验 MCP 运行目录产物文件（`impedance-table.*` / `si-report.*`）及只读目录哈希全程不变。
   - **修复**：在 `06-stackup-pack-and-solve` 中新增 `constraints.nets.every(n => n.widthMm == null)`、全夹具 `stackupId === 'JLC04161H-3313'` 及好板线宽漂移 `≤ 0.005 mm` 检查；在 `runCheck()` 中统一校验 `pathsRelativeToRunDir`、`files` 完备性、`findingCount === findings.length`、`skippedChecks.length === 0` 及每次调用后 `ctx.treeHash(project) === treeBefore`。
3. **埋错断言不够精确（`testcases/06-esp32s3-usb-4layer/case.mjs`）**：初版仅校验命中预期规则，未拦截额外误报规则、部分过孔漏检（仅 1/2 触发 `SI-002`）或多余铜层误报（`SI-003` 同时报 `L2`+`L3`）。
   - **修复**：收紧 4 项埋错检查为精确总条数（`findings.length`）、精确 `P0`/`P1` 计数、精确网络/层集合（`USB_DP`/`USB_DM`、仅 `L3`、`USB_FS`/`RF_ANT`）。
4. **阻抗要求表模板存在重复硬编码（`testcases/06-esp32s3-usb-4layer/case.mjs`）**：`renderImpedanceRequirementsTable()` 初稿硬编码了 `1.5 mm`、`±10%`、`ESP32S3_ANT [40..55, 0..18] mm` 与 `provisional` 状态。
   - **修复**：将 `constraints.json` 直接传入 `renderImpedanceRequirementsTable()`，目标阻抗、容差带、缝合孔上限与锁定状态、天线净空框全部由夹具数据驱动渲染。

---

## 第三轮：体验（终端表格可读性、阻抗表与文档友好度）

### 查出的瑕疵与修复
1. **终端对照表关键指标被截断（`testcases/06-esp32s3-usb-4layer/case.mjs`）**：`testcases/lib/report.mjs` 对「预期」列截断宽度 38、「实测」列截断宽度 46，初版较长的文案导致终端表出现 `…` 省略号遮挡实测欧姆值与计数。
   - **修复**：精炼全部 6 条 `PASS` 行的 `expected` / `actual` 字符串，使 6 条 `PASS` 行在终端完整呈现关键数值（零 `…` 截断），并在 `case.test.mjs` 基线测试中加断言守住该约束。
2. **阻抗要求表与 README 面向首次使用者可读性**：`impedance-requirements-table.md` 同表并列展示目标阻抗与容差带、嘉立创计算器参考线宽 → 2D FVM 实算值、2D FVM 综合线宽 → 阻抗值、好板基线线宽与依据来源；`README.md` 写明前置环境、3 条复制即跑命令及预期退出码/产物位置。

---

## 第四轮：性能（基线实测与资源检查）

### 测试方法与实测结果
- **环境**：Windows 11 x64，Rust `1.96.0`，Node `v24.10.0`（`NEXTEDA_ALLOW_NODE_NETWORK=1`）
- **单用例 3 次连续运行**（`node testcases/run.mjs 06 --offline --out testcases/.out`）：
  - 用例内耗时：`2736 ms`、`2297 ms`、`2317 ms` → 中位数 **`2317 ms`**（进程墙钟时间中位数 **`2608 ms`**）；精简改造后复测 **`2348 ms`**。
- **单测与变异对照套组**（`node --test "testcases/06-esp32s3-usb-4layer/*.test.mjs"`，12 项、`concurrency: 4`）：总耗时 **`10.09 s`**（单次独立宿主 + 插件进程约 `3.1–3.5 s`）。
- **全离线套组联跑**（`node testcases/run.mjs all --offline --out testcases/.out-all`，用例 1 / 3 / 5 / 6）：用例 6 耗时 **`2481 ms`**，在默认 `--jobs 4` 下与用例 5（`5664 ms`）并发隐藏，**不增加总关键路径耗时**。
- **浪费排查结论**：用例内全部 10 次 MCP 工具调用复用单个 `startHost` 会话；4 次 `imp_solve` 已通过 `Promise.all` 流水线发起；`plugins/impedance-check/mcp/server.mjs` 本身为单线程队列串行执行，5 次 `imp_check_board` 无额外进程启停与磁盘复制浪费，无需过度设计。

---

## 第五轮：回归与变异对照（本轮零新发现）

### 回归验证结果
1. `cargo build --locked -p nexteda-host` → 通过（`15.13 s`）。
2. `node --test "testcases/lib/runner.test.mjs"` → **8/8 通过**（`3.46 s`；注：`records.test.mjs` 需先构建 `@nexteda/agent-runtime`，由 `ci-core` `testcases` 任务统一构建并运行）。
3. `node testcases/run.mjs 06 --offline --out testcases/.out` → 退出码 `0`，**6 PASS / 0 FAIL / 1 UNVERIFIED**（`06-fab-coupon-tdr-backfill`），6 条 `PASS` 行零截断，`impedance-requirements-table.md` 与 `result.json` 完整生成。
4. `node testcases/run.mjs all --offline --out testcases/.out-all` → 退出码 `0`，**38 PASS / 0 FAIL / 9 UNVERIFIED**（与用例 1、3、5 无冲突）。
5. `node --test "testcases/06-esp32s3-usb-4layer/*.test.mjs"` → **12/12 通过**（`10.09 s`）。
6. 全部改动文件编码核验 → **UTF-8 无 BOM、纯 LF（`BOM=False`，`CRLF=False`）**。

### 变异对照矩阵（10/10 全部击杀，均固化在 `case.test.mjs`）

| # | 变异注入点 | 预期失败检查项 | 结果 |
| --- | --- | --- | --- |
| M1 | 追加 `--strict` 门禁（存在 `unverified` 的 `SI-005`） | 退出码 `1` | **KILLED** |
| M2 | 好板 `board_good.json` 替换为平面割缝板（正例对照） | `06-good-board-zero-false-positives` | **KILLED** |
| M3 | 好板 `RF_50` 线宽漂移至 `0.175 mm`（仍在 ±10% 内但偏离综合值 `> 0.005 mm`） | `06-stackup-pack-and-solve` | **KILLED** |
| M4 | `fault_plane_split.json` 叠层号改为 `JLC04161H-2116` | `06-stackup-pack-and-solve` | **KILLED** |
| M5 | `fault_plane_split.json` 额外混入 L3 天线净空入侵 | `06-fault-plane-split` | **KILLED** |
| M6 | `fault_missing_stitch_via.json` 仅 1/2 颗 USB 过孔缺缝合地孔 | `06-fault-stitching-via` | **KILLED** |
| M7 | `fault_antenna_keepout.json` 额外让 L2 侵入天线净空 | `06-fault-antenna-keepout` | **KILLED** |
| M8 | `fault_plane_split.json` 替换为好板（中和 `SI-001`） | `06-fault-plane-split` | **KILLED** |
| M9 | `fault_missing_stitch_via.json` 替换为好板（中和 `SI-002`） | `06-fault-stitching-via` | **KILLED** |
| M10 | `fault_antenna_keepout.json` / `fault_impedance_out_of_spec.json` 替换为好板（中和 `SI-003`/`SI-004`） | 各自对应检查项 | **KILLED** |

---

## 遗留与未验证项（显式诚实口径）

1. **工厂实测阻抗条 TDR 回填（`SI-005` / `measurement`）**：需要物理打样 4 层板并回传嘉立创 TDR 报告，离线用例已诚实标为 `unverified`。
2. **嘉立创真实工程自动导出 `pcbGeometry`**：待 `plugins/eda-jlceda` 的 `jlceda_read_board` 补齐走线/铺铜/净空/过孔网络字段（#232）后接入替换离线夹具，接入契约已写明于 `testcases/06-esp32s3-usb-4layer/design.md` §4。
3. **Node 26 `--permission` 真实断网隔离**：本机为 Node 24.10.0，由 GitHub Actions `ci-core` 的 Ubuntu/Windows × Node 26 矩阵实跑验证。
