# 五轮打磨审查记录：叠层包与受控阻抗检查插件（#257）

- **日期**：2026-12-20
- **模式**：打磨（五轮全过：整体 → 代码 → 体验 → 性能 → 回归）
- **审查范围**：分支 `antigravity/257-impedance-check`（PR #291，对应 Issue #257），基线提交 `f7dd69b`（对照 `origin/main` `27a4f44`）
- **覆盖文件**：`plugins/pack-stackup-jlcpcb/*`、`plugins/impedance-check/*`、`docs/叠层与受控阻抗检查插件.md`、`docs/VERIFICATION.md`、`docs/验收表.md`、`.github/workflows/ci-core.yml`
- **审查者**：Antigravity Verifier（`gemini-neon-high`）

---

## 第一轮：整体（架构、两层拆分、清单、证据口径、边界）

### 看了什么
- 核对 `plugins/pack-stackup-jlcpcb/nexteda-plugin.json` 与 `plugins/impedance-check/nexteda-plugin.json` 与 `docs/插件规范.md`、`crates/plugin-sdk/src/lib.rs`、`crates/host/src/plugins.rs` 的一致性。
- 核对 `testcases/06-esp32s3-usb-4layer/README.md` 验收判据与 `docs/叠层与受控阻抗检查插件.md` 事实口径、六级证据标注（`tool` / `measurement` / `unverified` / `user`）以及 `SI-002` 待核定阈值口径。
- 核对所有 17 个改动文件的编码（UTF-8 无 BOM）与换行符（纯 LF，零 CRLF）。

### 结论与发现
- 两层拆分合规：`pack-stackup-jlcpcb` 为零代码、零权限 Layer 1 `pack`（`CC-BY-4.0`）；`impedance-check` 为 Layer 2 `process` MCP 进程插件（`Apache-2.0`，`filesystem: project-readonly`、`output: run-dir`、`network: none`、`externalBinary: ["node"]`），`stackups.json` 同步副本由单测防漂移。
- **文档对齐瑕疵（已修）**：`docs/叠层与受控阻抗检查插件.md` 第 7 节仍残留「带状线与 CPWG 拓扑的收敛对照将在 PR 1 实现测试中补齐实测」的旧表述；已同步更新为实测后的诚实状态（对称带状线已与 Cohn 闭式解对照在 `0.27%–3.99%` 内，CPWG 与非对称 6 层内层厂方实测条对照仍归 `未验证`）。

---

## 第二轮：代码（正确性、安全、边界、诚实降级）

### 查出的缺陷与根因修复（均先写失败测试，再修根因，全部通过变异对照）

#### 1. `plugins/impedance-check/lib/solver.mjs`
- **原型链键穿透**（原 L41）：`STACKUP_DATA.stackups[stackupId]` 未用 `Object.hasOwn`，传入 `'toString'` / `'constructor'` / `'__proto__'` 返回原型属性并生成含 `undefined` 介质厚度的坏对象，而非报错。
  - **修复**：改为 `typeof stackupId !== 'string' || !Object.hasOwn(STACKUP_DATA.stackups, stackupId)`。
- **自定义叠层校验缺口与字段丢失**（原 L19–L39、L327–L342）：未拒数组型 `customStackup`；静默丢弃 `upperDielectricMm`；未校验 `outerCopperMm`/`innerCopperMm`/`etchFactorMm`/`coreDk`/`layerCount`/`layerRoles`/`solderMask.*`、`topology`、`mode`、`solderMaskEnabled`、`calibrationOffsetPct`（实测 `-120` 返回 `-9.94 Ω`！），且无几何上界（极端 `widthMm = 100` 会导致网格爆炸）。
  - **修复**：引入 `assertFiniteRange` 全量校验与合理物理上界，保留 `upperDielectricMm`，前置校验 `topology` / `mode` / `solderMaskEnabled` / `calibrationOffsetPct ∈ [-50, 100]`。
- **宽带状线闭式参考出现负阻抗**（原 L92–L99）：IPC-2141A 窄线带状线近似在 `w = 0.5 mm`（`JLC04161H-3313`）上实测返回 **`-2.99 Ω`**，且忽略 `upperDielectricMm`。
  - **修复**：改用 Cohn 分段对称带状线闭式公式（`w/(b-t) ≥ 0.35` 宽线项 + 窄线等效圆导线直径项），并按 `b = h + t + (upperDielectricMm ?? h)` 计算；实测 `w = 0.05–1.0 mm` 全程为正且与 2D FVM 吻合在 `0.27%–3.99%`。
- **线宽综合静默截断在 `2.0 mm` 且割线未保括区间**（原 L594–L630）：实测 2 层 `1.55 mm` 自定义叠层综合 50 Ω 微带时，静默截断于 `2.0 mm` 返回 **`59.42 Ω`**（+18.8% 偏差）仍标 `synthesized: true`，且未设 `converged` 标志；宽网格同时打满 `maxIter = 1200`。
  - **修复**：按 `maxW = Math.min(15.0, Math.max(2.5, 6 * h))` 自适应搜索上界，采用带单调区间 `[wLo, wHi]` 保护与二分回退的割线法，显式返回 `converged: boolean`，并按 `h / div` 平滑缩放粗厚板细密步长（4 层嘉立创叠层保持精确 `0.008 / 0.005 mm` 不变）。实测 2 层 `1.55 mm` 50 Ω 精确收敛至 `50 Ω ± 0.5 Ω`（`W ≈ 2.8 mm`，`converged: true`），不可达目标（`3313` 195 Ω）明确返回 `converged: false`。

#### 2. `plugins/impedance-check/lib/gerber-copper.mjs`
- **ZIP 安全与完整性缺口**（原 L42–L66）：未校验 `dataStart + compSize <= buf.length`；未校验实际解压长度等于目录声明的 `uncompSize`（撒谎大小可绕过校验或 `method=0` 越限）；未校验 CRC-32（静默吞掉位翻转损坏）；重复规范化路径静默覆盖；未显式拒绝加密条目（`flags & 1`）。
  - **修复**：补全全部 5 项校验（使用 Node 内置 `zlib.crc32`），并同步更新 `buildTestZip` 写入真实 CRC-32。
- **Gerber 铜层解析缺陷**（原 L70–L180）：
  - `TF.FileFunction` 非 `Copper,*`（如 `Soldermask,Top`）未提前返回 `null`，误落入文件名正则导致阻焊层被当成铜层；底层硬编码 `'L4'` 忽略 `layerCount`；未识别 `.gp1/.gp2` 内电层且未排除 `.gts/.gto/.txt` 等非铜扩展名。
  - 忽略 `%LPC*%`（清铜极性），把清铜挖空当成实心铜导致天线净空误报。
  - 矩形/跑道焊盘（如 `ADD11R,1.0X6.0*`）忽略 Y 轴尺寸，漏报沿 Y 方向侵入净空的焊盘。
  - `G02`/`G03` 圆弧丢弃 `I`/`J` 按直弦近似，漏报端点在框外但弧线凸入净空区的走线。
  - **修复**：`FileFunction` 非铜直接返回 `null`、`layerCount` 透传底层标签、支持 `.gpN` 与非铜后缀黑名单；跟踪 `%LPD*%`/`%LPC*%`（不将清铜图元记作暗铜）；解析 `{rx, ry}` 并在 `SI-003` 中按 XY 半尺寸判交；实现 `G74`/`G75` 圆弧离散化（`discretizeArc`）。

#### 3. `plugins/impedance-check/lib/board-check.mjs`
- **`NaN` / 非法坐标与阈值静默放行**：反转或 `NaN` 的 `antennaKeepouts`、`NaN` 走线坐标（`s <= NaN` 零次循环跳过 `SI-001`！）、`NaN`/非正的 `maxStitchViaDistanceMm` / `tolerancePct` / `measuredOhm` 原先全部静默通过。
  - **修复**：新增 `assertFinite` / `assertPositive` / `normalizeRect`，入口即严格校验，绝不静默放行。
- **缺少网络归属或空几何违背「诚实降级铁律」**：当 `pcbGeometry.vias` 存在但全部无 `.net`（正是当前 `jlceda_read_board` 实际输出格式）、或 `traces` 全部无 `.net`、或 `pcbGeometry: {}`、或 `gerberZip` 含 0 铜层、或差分规则缺 `spacingMm` 时，原先静默跳过并报 `pass`。
  - **修复**：分别如实写入 `skippedChecks`（`evidenceSource: "unverified"`），使总状态降级为 `incomplete`。
- **多层与几何精度缺口**：
  - `SI-001` 仅按 `0.25 mm` 均匀采样会跳过 `< 0.25 mm` 窄割缝；**修复**：额外将参考层所有挖空中心投影到走线段上检测，实测 `0.12 mm` 窄缝稳定命中且多平面互补时不误报。
  - `SI-003` 漏检 `pcbGeometry.vias`（全层通孔铜），且对矩形平面仅判覆盖整个净空框而非交集区、忽略 `{ rect }` 挖空与多边形平面 `voids`；**修复**：纳入过孔检查（含 `outerDiameterMm`/`radiusMm`），统一用 `shapeCoversRect` 判定交集区/多边形挖空。
  - `SI-004` 仅取 `matched[0].widthMm`，漏检同网络后续段超宽/缩颈；**修复**：对同网络全部不同线宽去重评估，并支持透传 `solderMaskEnabled` 与 `calibrationOffsetPct`。
  - `normLayer` 与 `adjacentReferenceLayer` 支持任意 N 层自定义叠层（如 6 层板）。

#### 4. `plugins/impedance-check/mcp/server.mjs`
- **非对象 JSON-RPC 帧崩溃进程**（原 L273）：收到 `null` 时 `msg.id` 抛未捕获 `TypeError` 直接杀死 MCP 服务进程；收到 `42` / `[1, 2]` 未返回 `-32600`。
  - **修复**：校验 `!msg || typeof msg !== 'object' || Array.isArray(msg)` 返回 `-32600 invalid request`，校验 `typeof msg.method === 'string'`。
- **文件载入 JSON 未校验形状**（原 L144）：内联参数校验了对象/数组类型，但从文件加载 `constraints.json = []` 未校验，导致进入 `checkBoard` 报错杂乱。
  - **修复**：统一由 `assertJsonShape` 校验内联与文件 JSON。
- **只读 `runDir` 报错与 `readdirSync` 异常包装**：补齐 `runDirOf` 的 `ERR_ACCESS_DENIED` / `readdirSync` 捕获与 `writeReportsSafe` 写权限错误清晰提示。

---

## 第三轮：体验（报错信息、Markdown 转义、离线 HTML/SVG 可读性与深色模式）

### 查出的瑕疵与修复（`plugins/impedance-check/lib/report.mjs`）
- **Markdown 表格转义缺失**：网络名、净空名或原因含 `|` / 换行符（如 `RF|50\nANT`）会破坏 Markdown 表格列结构。已加 `mdCell()` 统一转义 `|` 为 `\|` 并折行空格。
- **报告内容遗漏**：`si-report.md` 与 `si-report.html` 均遗漏了 `couponCalibrations`（`SI-005` `measurement` 校准表）与 `finding.suggestion`（可执行修复建议）；`impedance-table.md` 遗漏了综合模式 `Target Impedance / converged`、CPWG `Gap` 以及 `calibrationOffsetPct` 校准前值。现已全部补齐。
- **离线 SVG 高度溢出与深色主题缺失**：原 `renderKeepoutSvg` 只渲染前 4 条却按全量条数算高度（50 条发现会留 1100 px 空白且无截断提示），且缺少 `SI-002` 摘要与深色主题样式。现改为按实际渲染行数算高度、超出显示 `... (+N more)`、响应式 `max-width: 720px; height: auto`、增加语义状态徽章与 `@media (prefers-color-scheme: dark)`（仍保持零外部链接）。

---

## 第四轮：性能（定位瓶颈、优化与同条件前后对比）

### 测试方法（Windows 11 x64，Node `v24.10.0`，每项 5 次取中位数）
1. 6 个嘉立创 4 层参考点（`fast` / `signoff`）与 3 组割线线宽综合；
2. 大板压力测试：500 根走线（100 根高速走线分跨 L1/L4）、50 块参考平面（含挖空）、1000 颗过孔、1000 颗焊盘、20 组受控阻抗规则、10 个天线净空框。

### 定位到的真实浪费与优化
1. `board-check.mjs` `SI-004` 对同参数高速网络重复求解 2D FVM（20 组 50 Ω 线解了 20 次 Laplace 方程）；`SI-001` 内层循环对每根走线重复 `planes.filter + normLayer + regex`。→ 增加单次调用级 `solveMemo` 缓存与 `refPlanesByLayer` 预索引。
2. `solver.mjs` Red-Black SOR 内层循环每步执行 `sum * inv` 与 4 次边界 `if` 判断。→ 预归一化模板权重 `w* = a* / diag`，拆分 `i = 0` Neumann 与无分支内点 `1..nx-2, 1..ny-2` 循环，并提高 `maxIter` 上限至 `2500` 防大网格提前停机。

### 同条件前后对比（5 次中位数）

| 基准项 | 优化前（ms） | 优化后（ms） | 变化 | 数值一致性 |
|---|---:|---:|---:|---|
| `fast` `JLC04161H-3313` 50 Ω 微带 | 48.55 | **27.20** | -44.0% | `50.14 Ω` vs `50.14 Ω` |
| `fast` `JLC04161H-3313` 90 Ω 差分 | 56.73 | **32.20** | -43.2% | `91.16 Ω` vs `91.16 Ω` |
| `fast` `JLC04161H-2116` 50 Ω 微带 | 34.18 | **16.19** | -52.6% | `49.92 Ω` vs `49.92 Ω` |
| `fast` `JLC04161H-2116` 90 Ω 差分 | 62.90 | **32.40** | -48.5% | `88.29 Ω` vs `88.29 Ω` |
| `fast` `JLC04161H-7628` 50 Ω 微带 | 40.97 | **21.89** | -46.6% | `49.67 Ω` vs `49.67 Ω` |
| `fast` `JLC04161H-7628` 90 Ω 差分 | 62.91 | **39.42** | -37.3% | `91.07 Ω` vs `91.07 Ω` |
| `signoff` `JLC04161H-3313` 90 Ω 差分 | 116.24 | **82.21** | -29.3% | `91.28 Ω` vs `91.28 Ω` |
| 综合 `JLC04161H-7628` 90 Ω 差分 | 220.21 | **108.58** | -50.7% | 命中 `90 Ω ± 0.15 Ω` |
| 大板 `checkBoard`（500 走线 / 1000 过孔 / 20 高速网） | 604.06 | **39.47** | **-93.5% (15.3×)** | 200 条发现与 20 项评估完全一致 |

---

## 第五轮：回归与变异对照

### 回归验证命令与结果
1. `node --test "plugins/impedance-check/tests/*.test.mjs" "plugins/impedance-check/mcp/*.test.mjs"` → **23/23 通过**（`~1.26 s`）。
2. 更新 `plugins/impedance-check/nexteda-plugin.json` `contentSha256` 后执行 `cargo run --locked --quiet -p nexteda-host -- plugins plugins` → 双插件 `nexteda.pack-stackup-jlcpcb` 与 `nexteda.impedance-check` 清单与哈希校验全部通过。
3. 核查全部改动文件换行符与编码 → 全为 UTF-8 无 BOM、纯 LF（`crlf=0`）。

### 变异对照（10/10 全部击杀）
| # | 变异点 | 对应测试文件 | 结果 |
|---|---|---|---|
| M1 | 去掉 `solver.mjs` `Object.hasOwn` 原型键防护 | `tests/solver.test.mjs` | **KILLED** |
| M2 | 屏蔽 `solver.mjs` Cohn 宽带状线分支 | `tests/solver.test.mjs` | **KILLED** |
| M3 | 将 `synthesizeWidth` `maxW` 退回硬编码 `2.0` | `tests/solver.test.mjs` | **KILLED** |
| M4 | 屏蔽 `gerber-copper.mjs` ZIP CRC-32 校验 | `tests/board-check.test.mjs` | **KILLED** |
| M5 | 屏蔽 `gerber-copper.mjs` `%LPC*%` 清铜极性切换 | `tests/board-check.test.mjs` | **KILLED** |
| M6 | 屏蔽 `gerber-copper.mjs` `G02`/`G03` 圆弧离散 | `tests/board-check.test.mjs` | **KILLED** |
| M7 | 屏蔽 `board-check.mjs` 无网络归属过孔降级 | `tests/board-check.test.mjs` | **KILLED** |
| M8 | 屏蔽 `board-check.mjs` `SI-001` 挖空中心投影 | `tests/board-check.test.mjs` | **KILLED** |
| M9 | 屏蔽 `report.mjs` Markdown `\|` 转义 | `tests/board-check.test.mjs` | **KILLED** |
| M10 | 屏蔽 `mcp/server.mjs` 非对象 JSON-RPC 帧防护 | `mcp/server.test.mjs` | **KILLED** |

---

## 风险与未验证项（遗留）

- **风险（未复现为缺口，记作已知边界）**：`gerber-copper.mjs` 已避免把 `%LPC*%` 清铜图元误判为暗铜，但尚未实现 `%LPD*%` 整板铺铜减去 `%LPC*%` 挖空区的二维布尔多边形差集；若某 Gerber 通过「整板大暗铜 + `%LPC*%` 挖掉天线净空」导出（而非标准拆分成多个无交叠 `G36/G37` 暗铜区域），`SI-003` 会偏保守报出净空入侵（宁保守不漏报）。
- **未验证**：
  1. Node 26 真实 `--permission` 网络拦截（本机为 Node `v24.10.0`，由 `ci-core.yml` Node 26 矩阵验证）。
  2. 嘉立创真实打样四层板 TDR 阻抗条实测报告回填校准（待首版打样）。
  3. 通过 `eda-jlceda` 实机自动提取走线/铺铜/禁布区/过孔网络（待 `eda-jlceda` 扩展只读几何字段）。
  4. CPWG 与非对称 6 层内层带状线的厂方参考计算/实测对照。
