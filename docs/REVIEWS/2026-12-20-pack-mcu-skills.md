# Verifier 打磨记录：MCU 硬件工程技能包（Issue #254 / PR #289）

- **日期**：2026-12-20
- **模式**：打磨（五轮深查：`整体 -> 代码与数据 -> 体验与可读性 -> 性能与体积 -> 回归与变异对照`）
- **范围**：工作树 `D:\Resonance\.antigravity\worktrees\254-mcu-skills`（分支 `antigravity/254-mcu-skills`，审前基线提交 `3252c66`），覆盖 `plugins/pack-mcu-hardware-skills/`（`nexteda-plugin.json`、`skills/01..06.md`、`pitfalls/mcu-antipatterns.json`、`tests/pack.test.mjs`）、`.github/workflows/ci-core.yml`、`docs/MCU硬件工程技能包.md`、`docs/VERIFICATION.md`、`docs/验收表.md`。
- **Verifier**：Antigravity / `gemini-neon-high`

---

## 结论

**通过并完成本轮打磨**。共确认并修复 **4 类问题**（正确性 3 项、体验/防误判 1 项、性能 0 项），更新 `contentSha256` 为 `b455a85a232232e6482a88a1354aa0695c72cc588628b1f2dae52e2864fe9d41`；3 组真实变异对照全部被单测与 `nexteda-host` 捕获，恢复后 `node --test`（8/8）、`nexteda-host plugins plugins`、`cargo test --locked -p nexteda-host --lib`（45/45）与跨进程真实 `nexteda-host mcp` 实测全部通过。

---

## 五轮审查过程与发现

### 第一轮（整体架构、契约边界与文档对齐）

**看了什么**：对照 `docs/插件规范.md`、`crates/plugin-sdk/src/lib.rs`、`crates/host/src/plugins.rs`、`crates/host/src/mcp.rs`、`plugins/pack-jlceda-basics/`、`docs/ENGINEERING.md` 与 Issue #254，逐项核查权限边界、文件布局与跨文档事实一致性。

- **架构与权限合规**：`nexteda-plugin.json` 严格声明 `kind: "pack"`、`license: "CC-BY-4.0"`、`filesystem: "none"`、`output: "none"`、`network: "none"`、`credentials: []`、`externalBinary: []`、无 `entry`，与 `pack-jlceda-basics` 严格互补零重复；未触碰任何治理文件或 Claude Code 活跃目录。
- **确认并修复的文档偏差（正确性 #1）**：
  1. `docs/MCU硬件工程技能包.md:157` 与 `docs/验收表.md:15` 仍写旧的 `7/7` 单测数（提交 `3252c66` 已增至 8 项），且缺少当前精确 `contentSha256` 与跨引用测试描述。
  2. `docs/MCU硬件工程技能包.md:38` 将 `ESP32-C3-WROOM-02` 的 `VDD33` 绝对最大 `-0.3..3.6 V` 仍归入 `p21 表 6-2`（实际与 `docs/手册解析.md:91` 及 `skills/02-power-and-decoupling.md:11` 对齐应为 `p21 表 6-1`，推荐与 `IVDD >= 0.5 A` 为 `p21 表 6-2`）。
  3. `docs/MCU硬件工程技能包.md:103` 元数据示例仍含未落地的虚构工具前缀 `nexteda_datasheet__...`（实际 Skill 已改写为「锁定手册原页核查」）。
  - **修法**：同步修正 `docs/MCU硬件工程技能包.md` 与 `docs/验收表.md`，对齐最新 `contentSha256`、8/8 实测项数与跨进程耗时数据。

### 第二轮（代码、数据、手册出处与测试守卫）

**看了什么**：逐条核对 6 份 Skill 与 12 条反例（`AP-001..AP-012`）中的所有锁定手册 SHA-256、页码/表号（对照 `testcases/01-mcu-sht40-board/README.md`、`testcases/03-ldo-thermal-hazard/README.md`、`testcases/05-fault-injection-audit/README.md`、`docs/手册解析.md`），并逐行核对所引用的 `review-schematic` 源码（`plugins/review-schematic/scripts/lint.mjs`、`mcp/server.mjs`、`references/messages.zh.json`）及 `tests/pack.test.mjs`。

- **确认并修复 2 项正确性缺陷**：
  1. **【正确性 #2】`AP-007` 将 `TPD4E05U06` 绝对最大额定值错标为 `Table 5.2`**（`plugins/pack-mcu-hardware-skills/pitfalls/mcu-antipatterns.json:145`）
     - **证据**：对照 `testcases/01-mcu-sht40-board/README.md:21-22`，`IEC 61000-4-5 2.5A/40W` 与 `EFT 80A` 位于 p6 绝对最大额定值（Absolute Maximum Ratings），而 `p6 Table 5.2` 为 `IEC 61000-4-2` ESD 指标（接触 `±12 kV` / 空气 `±15 kV`）；原 `locator` 写成 `p6 Table 5.2 (Abs Max IEC 61000-4-5 2.5A/40W, EFT 80A)` 造成表号误指。
     - **修法**：先在 `tests/pack.test.mjs` 新增断言拦截 `Table 5.2 (Abs Max ...)` 误指（修前实跑失败），再修正 `AP-007` `locator` 为 `p6 Absolute Maximum Ratings (IEC 61000-4-5 2.5A/40W, EFT 80A), p6 Table 5.2 (IEC 61000-4-2 ESD +-12kV contact / +-15kV air), p7 Table 5.4 (...)`。
  2. **【正确性 #3】`tests/pack.test.mjs` 存在 4 处校验盲区**（`plugins/pack-mcu-hardware-skills/tests/pack.test.mjs:21, 32-43, 168-179, 228-263`）
     - **证据**：① `LOCAL_PATH_RE` 仅拦反斜杠 `D:\...`，漏掉正斜杠 `D:/...`，且未扫描 `mcu-antipatterns.json`；② 未校验 Skill 中 `pack_read("<pluginId>", "<relPath>")` 跨包目标是否真实存在并声明在对应包清单中；③ `pendingVerification === true` 但 `evidenceGrade !== "unverified"` 时未强制要求存在 `pending_verification` citation；④ 仅检查 `skills/` 与 `pitfalls/` 孤儿文件，未拦截包根目录残留临时文件。
     - **修法**：补齐上述 4 项断言并扩充对应负例用例，全部通过。

### 第三轮（体验、可读性与 Agent 防误判）

**看了什么**：站在 `lead` / `reviewer` Agent 经 `pack_read` 读取 6 份 Skill 与反例库并调用 `review-schematic` 的真实视角逐文件复读。

- **确认并修复 1 项体验/防误判缺陷（好用 #1）**：
  - **位置**：`skills/02..06.md` 与 `pitfalls/mcu-antipatterns.json`（`AP-001`、`AP-002`、`AP-003`、`AP-012`）
  - **触发与证据**：实查 `plugins/review-schematic/mcp/server.mjs:101` 与 `scripts/lint.mjs:331-343, 871-896, 1093-1109` 证实：① 当前 MCP `schreview_run` 固定 `--mode quick`，**仅启用 12 条网表规则**（`R001–R006, R014–R017, R026, R029`），`R008`/`R009`/`R010–R013`/`R019`/`R023`/`R036–R038`/`R042`/`R046`/`R048`/`R050`/`R054`/`R058` 均需 `standard`/`strict`，`R053`/`R055` 仅在 `strict` 运行；② `R048` 仅按单脚检查所在网络有无电阻，**不会拦住 `CC1`/`CC2` 短接共用同一颗 5.1 kΩ 电阻**；③ `R037`/`R038` 只查原理图 LED/电解电容极性（不查 CPL 贴片角度或 TVS）；④ `R017`/`R019` 只查封装/料号有无（不查焊盘与手册脚位冲突）。此前 Skill 直接列举这些规则号而未标模式与盲区，极易诱使模型在 `schreview_run` 全绿后误以为上述项目已自动核过。
  - **修法**：在 `skills/02..06.md` 与 `AP-001`/`AP-002`/`AP-003`/`AP-012` 中用简洁文字标明模式要求与规则盲区，并在 `tests/pack.test.mjs` 加入对 `AP-001`（`R048` 共用 CC 盲区）与 `AP-012`（`quick` 仅 12 规则）的回归断言（修前先验失败，修后转绿）。

### 第四轮（性能、上下文体积与宿主实测）

**量了什么**：在 Windows 本机使用 Node 24.10.0 与 debug 版 `nexteda-host.exe` 实测修改前后的文件体积、单测耗时与跨进程 MCP `pack_read` / `resources/read` 延迟（每次 `pack_read` 均包含宿主端全包 7 文件实时 SHA-256 重算）。

| 指标 | 修前（`3252c66`） | 修后（本次打磨） | 结论 |
|---|---:|---:|---|
| 6 份 Skill 单文件体积 | `2,466–4,038 B`（27–33 行） | `2,466–4,152 B`（27–33 行） | 全部远低于 `agent-runtime` 8 KiB 工具落盘阈值，单次按需读取高信噪比 |
| `pitfalls/mcu-antipatterns.json` | `13,401 B`（246 行） | `14,149 B`（246 行） | 结构化 12 条反例（2-space 缩进保证 Git 审阅可读；超过 8 KiB 时由 `agent-runtime` `read_tool_output` 分段回读，属预期设计） |
| 7 份声明文件总计 | `32,081 B`（31.33 KiB） | `33,628 B`（32.84 KiB） | 增量仅 `+1.51 KiB`，无冗余 |
| `node --test` 5 次运行中位数 | `186.4 ms`（`213.6, 200.3, 186.4, 177.7, 181.3`） | `119.2 ms`（单次实跑） | 亚秒级，CI 零负担 |
| 跨进程 `nexteda-host mcp` 7 文件全量 `pack_read`（5 次中位数） | `31.20 ms`（`31.73, 25.64, 23.27, 31.56, 31.20`） | `25.65 ms`（`25.65, 30.36, 21.04, 21.58, 27.77`） | 平均每次实时哈希读取 ~`3.7 ms`，无性能瓶颈 |

- 确认跨进程 `nexteda-host mcp --project <tmp> --plugins plugins --readonly` 实测通过：`resources/list` 返回 7 条 `nexteda://pack/nexteda.pack-mcu-hardware-skills/...`；7 份文件经 `pack_read` 与 `resources/read` 全通；路径穿越（`../pack-jlceda-basics/process-capabilities.json`）、未声明文件（`tests/pack.test.mjs`）以及宿主启动后的运行期 1 字节篡改全部被真实宿主拒绝。

### 第五轮（回归与真实变异对照）

**做了什么**：在工作树中直接对真实数据文件实施 3 组破坏性变异，确认对应校验真实失败，随后无损恢复并重跑全套校验与编码/换行检查，本轮无新发现。

| 变异编号 | 注入变异 | 实测失败证据 | 恢复后结果 |
|---|---|---|---|
| M1 | 向 `skills/01-requirements-intake.md` 末尾追加 1 字节空格 | `node --test` 退出码 `1`（`AssertionError: contentSha256 mismatch`）；`cargo run --locked --quiet -p nexteda-host -- plugins plugins` 退出码 `1`（`Error: plugin nexteda.pack-mcu-hardware-skills contentSha256 mismatch: manifest=b455a85a... actual=e4fe8c20...`） | 双命令均退出码 `0` |
| M2 | 将 `skills/01-requirements-intake.md` 中 `pack_read` 参数改为不存在的 `skills/nonexistent.md` | `node --test` 退出码 `1`（命中 `references undeclared pack_read file skills/nonexistent.md in nexteda.pack-jlceda-basics` 与 `contentSha256 mismatch`） | `node --test` 8/8 通过 |
| M3 | 将 `pitfalls/mcu-antipatterns.json` 中 `AP-007` `locator` 回退为 `p6 Table 5.2 (Abs Max ...)` | `node --test` 退出码 `1`（命中 `AP-007 must not misattribute Absolute Maximum Ratings to Table 5.2 (ESD ratings)` 与 `contentSha256 mismatch`） | `node --test` 8/8 通过 |

**全量回归结果**：
- `node --test "plugins/pack-mcu-hardware-skills/tests/*.test.mjs"`：**8/8 通过**
- `cargo run --locked --quiet -p nexteda-host -- plugins plugins`：正常加载 4 个插件（含 `nexteda.pack-mcu-hardware-skills Pack 0.1.0 unsigned-local`）
- `cargo test --locked -p nexteda-host --lib`：**45/45 通过**（含 `repo_plugins_manifests_are_valid_and_hash_verified`）
- 全部改动文件经字节检查确认 UTF-8 无 BOM、统一 LF 换行、无临时文件残留。

---

## 本次打磨改动文件清单

- `plugins/pack-mcu-hardware-skills/nexteda-plugin.json`
- `plugins/pack-mcu-hardware-skills/pitfalls/mcu-antipatterns.json`
- `plugins/pack-mcu-hardware-skills/skills/02-power-and-decoupling.md`
- `plugins/pack-mcu-hardware-skills/skills/03-i2c-and-sensors.md`
- `plugins/pack-mcu-hardware-skills/skills/04-usb-c-and-esd.md`
- `plugins/pack-mcu-hardware-skills/skills/05-clock-and-crystal.md`
- `plugins/pack-mcu-hardware-skills/skills/06-dfm-smt-jlcpcb.md`
- `plugins/pack-mcu-hardware-skills/tests/pack.test.mjs`
- `docs/MCU硬件工程技能包.md`
- `docs/验收表.md`
- `docs/REVIEWS/2026-12-20-pack-mcu-skills.md`

---

## 遗留与未验项

1. **用例 1 真实模型会话自动引用**（已在 #254 留言对齐 Claude Code，不属本包缺陷）：依赖 `packages/agent-runtime` / `apps/desktop/src/worker/agent-worker.ts` 在会话初始化时将 `nexteda://pack/...` 紧凑目录索引注入系统提示词静态前缀并引导 `pack_read`。
2. **未锁定原版 PDF 条款项**（已在包内显式标为 `unverified` / `pendingVerification: true`）：USB Type-C Spec R2.x 精确章节页码（`Rd = 5.1 kΩ`、`VBUS <= 10 µF`）、ESP32-C3 硬件设计指南 `EN` 外部 RC 参数、通用去耦毫米阈值与天线净空具体毫米尺寸。
3. **跨模型遵循度对比**：待 `v2-M3` 多模型实跑记录补全。
