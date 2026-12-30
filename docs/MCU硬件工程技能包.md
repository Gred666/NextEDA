# MCU 硬件工程技能包（#254）

> 状态：**已实现并自验（2026-12-20），待互审合并。** Antigravity · 对应 [#254](https://github.com/Gred666/NextEDA/issues/254)（milestone `v2-M2 垂直切片 1（SHT4x 小板）`）。
> 用户 2026-12-20 原话：「你调研（文献、官方文档、成熟工程、社区反映，或者你能找到更好的方法），能实测的尽量实测，然后再决定，最后你再派俩subagent（neon high）执行」
> 事实口径：仓库现状核对自 `origin/main`（`27a4f44`）；基准器件参数取自仓库内已实读锁定 SHA-256 的手册记录（`testcases/01-mcu-sht40-board/README.md`、`testcases/05-fault-injection-audit/README.md`）；未在本地锁定原文页码或厂方快照日期的数值一律明示「待核定 / `unverified`」，不写成放行阈值。

## 1. 要解决什么与 Issue 事实核对

### 1.1 目标
为 NextEDA 主程 Agent（`lead`）和独立复核子 Agent（`reviewer`）提供面向小型 MCU 板的 Layer 1 硬件工程方法论 Skills 与真实踩坑反例库，落位为纯数据包（`kind: "pack"`），零可执行代码、零写盘、零联网，经 Rust 宿主 SHA-256 校验后以 MCP 工具与资源暴露。

### 1.2 对照 `origin/main`（`27a4f44`）逐条核实 Issue #254 事实

| Issue #254 描述 / 验收要求 | 仓库实测事实（`origin/main` `27a4f44`） | 结论与后续动作 |
|---|---|---|
| 「目前只有 `pack-jlceda-basics` 一个首批包」 | 核实属实：`plugins/` 下仅有 `pack-jlceda-basics`（`kind: "pack"`）、`eda-jlceda`（`process`）、`review-schematic`（`process`）。`docs/原理图审查规则包.md` 规划的 `pack-schematic-review` 尚未落地。 | 新包 `plugins/pack-mcu-hardware-skills/` 与 `pack-jlceda-basics` 严格互补，不重复其已有文件（`process-capabilities.json`、`skills/hardware-delivery.md`）。 |
| 「纯数据包（`pack`），经宿主校验加载」 | `crates/host/src/plugins.rs` 与 `crates/plugin-sdk/src/lib.rs` 已实现：`pack` 强制 `filesystem="none"`、`output="none"`、`network="none"`、`credentials=[]`、`externalBinary=[]`；启动与每次读取均校验 `contentSha256` 并拒绝符号链接/重解析点与路径穿越。宿主通过 `plugins_list`、`pack_read(pluginId, path)` 工具及 `nexteda://pack/<pluginId>/<rel>` MCP 资源对外提供服务（`crates/host/src/mcp.rs`）。 | 宿主侧 `pack` 加载与校验机制已完备，**不需要改动 `crates/host`**。 |
| **关键缺口**：「用例 1 实跑时 Agent 实际引用了这些 Skills（会话记录可查）」 | 实查 `packages/agent-runtime/src/profiles.ts` 与 `apps/desktop/src/worker/agent-worker.ts`：`LeadEngineerAgent` 虽暴露了宿主的 `plugins_list` 与 `pack_read` 工具，且支持 `skillsMarkdown` / `resolveSkill`，但：① 内置 `lead` profile 无 `skills` 列表，系统提示词未引导模型去检索或读取 Layer 1 `pack`；② `apps/desktop/src/worker/agent-worker.ts` 创建 `LeadEngineerAgent` 时**未传入 `skillsMarkdown` 或 `resolveSkill`**，也未在会话初始化时调用 `host.listResources()` 读取 `nexteda://pack/...` 目录。因此当前 `origin/main` 下，主程在用例 1 中不会自动发现本包，仅靠模型碰巧主动调 `plugins_list` 不可靠。 | 因 `packages/agent-runtime` 与 `apps/desktop/src` 属 Claude Code 当前活跃目录，本任务不改动它们；已在 #254 评论中提出最小接口需求（详见 3.4 节），请 Claude Code 补一小段 `pack` 索引自动注入逻辑。2026-12-30：角色的 `skills` 和 `resolveSkill` 一直没有人接，已删。 |
| 许可证口径 | `README.md` 规定知识包与参考板数据使用 `CC-BY-4.0`（使用其生成的硬件设计与制造文件不附带协议或署名义务），`plugins/pack-jlceda-basics/nexteda-plugin.json` 已采用 `CC-BY-4.0`。`plugins/review-schematic` 为上游 `Apache-2.0`。 | 本包清单声明 `"license": "CC-BY-4.0"`；引用审图引擎规则编号（`R008`/`R009`/`R013`/`R048`/`R050` 等）时使用 NextEDA 原创工程表述与规则号交叉索引，不复制上游版权文本。 |

## 2. 调研与来源核对

### 2.1 现有开源清单与行业规范候选对比

| 候选来源 | 许可证 / 维护状态 | 覆盖范围与特点 | 实测 / 核查结论 |
|---|---|---|---|
| `plugins/pack-jlceda-basics`（本仓库已有） | `CC-BY-4.0`；本仓库维护 | 仅 2 份文件：`process-capabilities.json`（嘉立创 2/4 层基准线宽/间距/孔径）与 `skills/hardware-delivery.md`（5 条交付工作法总纲） | **保留并互补**：不重复这 2 份文件，新包聚焦 MCU 板专项设计方法论与踩坑反例。 |
| `easyeda/easyeda-schematic-review-skill`（已引入 `plugins/review-schematic`） | `Apache-2.0`；最后推送 2026-11-20 | 55 条确定性规则（`R001`–`R060`）与 284 项清单；实测发现 R013 矩阵驱动误报、R050 描述列误报、R034 漏识 `CE` 脚（见 `docs/原理图审查规则包.md` 2.5 节） | **不整包照搬**：仅交叉引用已验证规则编号作为反例检索锚点，并明确标注规则盲区（避免把规则通过误当整机可用）。 |
| 开源社区通用 PCB Checklist（如 AllSpice / Adafruit / OSHW GitHub 清单） | MIT / CC-BY-SA 等不一 | 条目宽泛，大量经验阈值（如「所有电容放 3 mm 内」「I2C 一律 4.7 kΩ」）**缺乏器件条件与手册出处** | **不直接采纳其魔法数字**：违反 NextEDA「零无出处魔法数字」与「数值必须绑定原表条件」底线。 |
| **原厂硬件设计指南 + 锁定版本基准手册 + 行业标准**（Espressif ESP32-C3/S3 硬件指南、Sensirion SHT4x 手册、TI AMS1117/TPD4E05U06 手册、USB Type-C 规范、JLCPCB 工艺页） | 原厂公开技术文档（工程知识转述并附出处索引，不拷贝原文与 PDF） | 条件精确、可溯源到锁定 SHA-256 手册页码或标准章节；对尚未在本地锁定原文版本的条款可显式标记 `pending_verification` | **采用**：作为本包唯一知识来源口径，严格区分「已实读锁定出处」与「待核定 / `unverified`」。 |

### 2.2 严守「零无出处魔法数字」出处分级表

本包所有技术条目均绑定以下两类状态之一，绝不把未核定经验数写成放行门槛：

| 主题域 | 已实读并锁定出处的事实（`datasheet` / 仓库实测 `tool`） | 必须显式标为「待核定 / `unverified`」的项目（不得单独放行） |
|---|---|---|
| **ESP32-C3 供电与启动脚** | `ESP32-C3-WROOM-02` 中文规格书 v1.7（SHA-256 `fee0ba1d3868…`）：`VDD33` 绝对最大 `-0.3..3.6 V`（p21 表 6-1）、推荐 `3.0..3.6 V`、外部 3.3 V 电源供电能力 `IVDD >= 0.5 A`（p21 表 6-2）；`EN` 禁浮空（p11 表 3-1）；`CHIP_EN` 复位释放 `VIH_nRST >= 0.75 × VDD`（p21 表 6-3，3.3 V / 25 °C）；Strapping 默认 `GPIO2`/`GPIO8` 浮空、`GPIO9` 弱上拉（p12 表 4-1），时序 `tSU >= 0 ms`、`tH >= 3 ms`（p12 表 4-2）；`GPIO9=1` 进 SPI Boot、`GPIO8=1 & GPIO9=0` 进 Joint Download Boot，**脚注 2 明确 `GPIO2` 不控制这两种模式，上拉仅为防毛刺建议**（p13 表 4-3）。 | `EN` 外部 RC 推荐阻容值（如指南常见 `10 kΩ + 1 µF`）在未锁定本地官方《ESP32-C3 硬件设计指南》版本页码前仅记为「指南参考，须核对实选模组电源上升斜率」，不作放行阈值；替代模组 `ESP32-C3-MINI-1-H4X` 及 ESP32-S3 具体页码待实际选用时由手册抽取插件实读核定；天线净空区具体毫米尺寸待锁定模组手册页码。 |
| **LDO 供电与热耗散** | `AMS1117` RoHS 手册（SHA-256 `189a2651878a…`）：输入绝对最大 `15 V`、工作结温 `-40..125 °C`、SOT-223 `φJA = 90 °C/W*`（随铺铜 `46..>90 °C/W`，p2）；`Vdrop` 最大 `1.3 V`（`IOUT = 0.8 A`，p3）；电流限值 `900..1500 mA`（p3）。 | 去耦电容到电源脚的通用毫米阈值（如「≤ 3 mm」）；未核对目标 LDO 手册输出电容 ESR 稳定区间的 MLCC 直接替换（老式 1117 对输出电容 ESR 有要求，具体下限须查实选厂商手册原页）。 |
| **I2C 总线与 SHT40** | `SHT4x` D1 v1 手册（SHA-256 `a727a4868bc9…`）：`VDD 1.08..3.6 V`（p7 表 3）；上拉电阻下限随 `VDD` 变：`VDD < 1.62 V` 时 `Rp >= 820 Ω`，`VDD >= 1.62 V` 时 `Rp >= 390 Ω`；总线电容 `Cb <= 400 pF` 仅在 Fast Mode 且 `Rp <= 820 Ω` 下成立，Fast Mode Plus / `Rp = 390 Ω` / `VDD > 1.62 V` 时为 `340 pF`，并受 `Cb < trise / (0.8473 × Rp)` 约束；地址 `0x44`（AD1B）；ESD HBM `2 kV`（p8 表 5）；`RθJA = 297 K/W`（加热器关、裸露焊盘未焊，仿真值）与 `357 K/W`（加热器 200 mW 开、未焊，仿真值，p13/p15）。 | 通用「4.7 kΩ 一刀切」经验值不可作为放行标准：须结合实际 `VDD`、目标速率（Standard/Fast/Fm+）和实测/估算总线电容按公式验算上下限。 |
| **USB-C 与 ESD 防护** | `TPD4E05U06` SLVSBO7O（SHA-256 `798ab5d3cf58…`）：DQA 封装 `VIO 0..5.5 V`、`VRWM <= 5.5 V`（`IIO < 10 µA`）、`VBR 6.5..8.5 V`（`IIO = 1 mA`）、`CL` 典型 `0.5 pF`（`2.5 V, 1 MHz`）、IEC 61000-4-2 接触 `±12 kV`/空气 `±15 kV`（p6–p7 表 5.2/5.4）；**`VClamp` 仅有 TLP 典型值（I/O→GND: `10 V @ 1 A`、`14 V @ 5 A`），无最大值，不得把 `14 V` 当保证钳位上界**；IEC 61000-4-5 `2.5 A / 40 W` 为绝对最大额定值，非工作保证点。 | USB Type-C 规范 R2.x 具体版本号与条款页码（`CC1`/`CC2` 独立 `5.1 kΩ` `Rd` 下拉、热插拔 `VBUS` 有效电容上限 `10 µF`）、VBUS 专用 TVS 器件锁定页码：在本地规范/手册未锁定时标为 `pending_clause_lock`，提示工程核查但不冒充已核条款放行。 |
| **外部晶振** | 物理计算公式 $C_1 = C_2 = 2(C_L - C_{\text{stray}})$（对称负载电容模型，工程物理推导 `inference`，需代入手册实读 $C_L$ 与板级估算 $C_{\text{stray}}$）；审图规则 `R012`（晶振负载电容缺失）、`R058`（晶振网络引到连接器）。 | 具体芯片的晶振频点、精度（如 ESP32-C3 裸芯片 40 MHz ±10 ppm；注意 **WROOM/MINI 模组已内置晶振，无需外接主晶振**）、驱动电平与起振负阻裕度：须按实选 MCU 手册锁定页码核定，默认 `unverified`。 |
| **DFM / SMT 可制造性** | `pack-jlceda-basics/process-capabilities.json` 已列 2/4 层参考线宽/间距/孔径；`docs/PITFALLS/eda.md` 与 `docs/原理图审查规则包.md` 实测证据：UTF-16LE BOM 编码（`FF FE`）、`R026` BOM/网表一致性、`R050` 同料号多值、用例 5 极性贴装角 180° 冲突（须区分非法反贴与焊盘+网络+贴装角同步合法旋转 180°）。 | 嘉立创最新免费/加价工艺边界、经济型 vs 标准型 SMT 换料费与基础库名单（实时变动，须以投产当日嘉立创页面或下单前确认快照为准，不可写死过期价格/库别）。 |

## 3. 方案设计

### 3.1 目录与文件布局（`plugins/pack-mcu-hardware-skills/`）

严格遵循 `docs/ENGINEERING.md` 与 `docs/插件规范.md`，不建多余嵌套，按主题拆分短小高信噪比的 Markdown Skills + 1 份结构化 JSON 反例库（供 Agent 与自动化测试双向检索）：

```text
plugins/pack-mcu-hardware-skills/
├── nexteda-plugin.json               # kind="pack", license="CC-BY-4.0", 零权限, contentSha256
├── skills/
│   ├── 01-requirements-intake.md     # 需求追问清单（先场景与硬条件，再器件与生产约束）
│   ├── 02-power-and-decoupling.md    # 供电树、LDO/Buck 热耗散、去耦电容与上电/复位/启动脚
│   ├── 03-i2c-and-sensors.md         # I2C 上拉阻值上下限公式、总线电容、热隔离与地址冲突
│   ├── 04-usb-c-and-esd.md           # USB-C CC1/CC2 独立下拉、VBUS 浪涌电容、TVS 钳位口径
│   ├── 05-clock-and-crystal.md       # 模组内置 vs 裸片外置晶振、负载电容公式与布局避坑
│   └── 06-dfm-smt-jlcpcb.md          # 嘉立创 2/4 层 DFM、基础/扩展库、极性/封装/BOM 对账
└── pitfalls/
    └── mcu-antipatterns.json         # 结构化真实踩坑反例库（每条绑定严重度、症状、规则锚点、出处与证据等级）
```

> **为什么反例库用 JSON 而 Skills 用 Markdown**：Skills 面向模型阅读推理，Markdown 语义清晰、token 密度高；反例库需要被单测校验 schema 完整性（每条必带 `id`、`category`、`symptom`、`rootCause`、`ruleAnchors`、`evidenceGrade`、`citations`、`pendingVerification`），用 JSON 可以在 CI 中做强断言，杜绝「无出处条目」混入仓库。

### 3.2 `nexteda-plugin.json` 清单草案

```json
{
  "schemaVersion": 1,
  "id": "nexteda.pack-mcu-hardware-skills",
  "name": "小型 MCU 硬件工程技能包与踩坑反例库",
  "version": "0.1.0",
  "kind": "pack",
  "license": "CC-BY-4.0",
  "files": [
    "pitfalls/mcu-antipatterns.json",
    "skills/01-requirements-intake.md",
    "skills/02-power-and-decoupling.md",
    "skills/03-i2c-and-sensors.md",
    "skills/04-usb-c-and-esd.md",
    "skills/05-clock-and-crystal.md",
    "skills/06-dfm-smt-jlcpcb.md"
  ],
  "contentSha256": "<按 crates/host compute_plugin_content_sha256 排序生成的 64 位小写 hex>",
  "permissions": {
    "filesystem": "none",
    "output": "none",
    "network": "none",
    "externalBinary": []
  },
  "signature": {
    "publisher": "official",
    "status": "unsigned-local"
  }
}
```

### 3.3 每份 Skill 与反例条目的统一规范

1. **每份 Skill 头部固定包含元数据块**：适用场景、关联检查工具/规则（如 `pack_read`、`workspace_status`、`review-schematic` 规则编号与模式边界、锁定手册原页核查）、证据分级说明、以及「本节未锁定/须按实选器件重读的项」。
2. **反例库 `pitfalls/mcu-antipatterns.json` 首批覆盖 12 条高价值真实反例**：
   - `AP-001`：USB-C `CC1`/`CC2` 缺失下拉或两脚共用一颗 5.1 kΩ 电阻（对应 `R048`、`R061`、`R062` + 用例 5 故障 #1）
   - `AP-002`：有极性件贴片方向反（180° 偏差），附**正例区分规则**（焊盘+网络+贴装角同步合法旋转 180° 不得误报；对应 `R037`/`R038` + 用例 5 故障 #3）
   - `AP-003`：封装与立创料号手册脚位/尺寸不符（对应 `R017`/`R019` + 用例 5 故障 #4）
   - `AP-004`：去耦电容缺失或远离电源脚（对应 `R008`/`R053` + 用例 5 故障 #2；毫米阈值标 `unverified` 待按器件手册核定）
   - `AP-005`：ESP32-C3 `EN` 浮空或 `GPIO9` 接大电容导致冷启动误进下载模式（对应 `R010`/`R011` + `ESP32-C3-WROOM-02` v1.7 p11–13；同时注明 `GPIO2` 脚注 2 防误报）
   - `AP-006`：I2C 缺失上拉或无视 `VDD` 条件下限与总线电容（对应 `R009` + `SHT4x` D1 v1 p7 表 3）
   - `AP-007`：把 TVS 的 TLP 典型 `VClamp` 当保证上界，或把 IEC 浪涌绝对最大值当工作点（`TPD4E05U06` SLVSBO7O p6–7）
   - `AP-008`：LDO 热耗散忽视实际铺铜与压差（`AMS1117` p2–3：`5V→3.3V @ 0.5A` 功耗 `0.85W`，按 `90 °C/W` 温升 `76.5 °C`）
   - `AP-009`：同一立创料号在原理图出现冲突阻值/容值（对应 `R050`，注明 `review-schematic` 补丁 E 仅比显式 Value 列）
   - `AP-010`：LED 限流电阻缺失 vs 恒流/矩阵驱动芯片（对应 `R013`，注明 `HT16K33` 等矩阵驱动须转待确认而非误报 P1）
   - `AP-011`：温湿度传感器未做热隔离（靠近 LDO / Wi-Fi 模组铜皮导致读数偏高；`SHT4x` `RθJA` 仿真口径）
   - `AP-012`：仅靠原理图审查规则全绿就宣称整机可用（遗漏物理布局、BOM 编码、极性旋转与手册条件核对）
3. **每条反例必带 `citations[]` 字段**：明确区分 `verified_locked`（带文档版本、SHA-256 前 12 位与页码/表号）与 `pending_verification`（原因说明）。

### 3.4 跨 Agent 接口协作请求（面向 Claude Code）

为确保 Issue #254 验收标准「**用例 1 实跑时 Agent 实际引用了这些 Skills（会话记录可查）**」稳定达成，请 Claude Code 在 `packages/agent-runtime` 或 `apps/desktop/src/worker/agent-worker.ts` 补一处极小接口（本方案不改动这些目录）：
- 会话初始化连接 `nexteda-host` 后，调用 `host.listResources()` 过滤出所有 `nexteda://pack/<pluginId>/skills/*.md` 与 `pitfalls/*.json`，按 URI 字典序拼装一段简短的 **Layer 1 知识包目录索引**（仅列 `pluginId`、`path` 与一句话说明，保持在几百 token 内且位置固定在系统提示词静态前缀，不破坏 Prompt Cache）；
- 在 `lead` / `reviewer` 系统提示词中加一句明确指引：「进入需求澄清、选型、原理图/PCB 审查前，优先调用 `pack_read` 读取相关硬件工程 Skill 与反例库，并在回复中注明引用的 `pluginId/path` 与出处等级」。
- 如此既无需把全部 Skill 全文塞进每轮上下文，又能 100% 保证用例 1 会话日志中留存可核查的 `pack_read` 调用与引用记录。

### 3.5 ≤ 400 行 PR 拆分计划

| PR | 内容 | 预估改动量 | 依赖 |
|---|---|---|---|
| PR 1 | `plugins/pack-mcu-hardware-skills/` 骨架、`nexteda-plugin.json`、Skills `01`–`03` + 内容校验与 schema 单测脚本 | ~350 行 | 无 |
| PR 2 | Skills `04`–`06`、`pitfalls/mcu-antipatterns.json`（12 条反例）、更新 `contentSha256`、反例出处完整性测试、同步 `docs/VERIFICATION.md` / `docs/验收表.md` | ~380 行 | PR 1 |

## 4. 验收标准、负例测试与变异对照计划

### 4.1 验收清单
- [ ] `nexteda-host plugins plugins` 正常加载 `nexteda.pack-mcu-hardware-skills`，`contentSha256` 与清单完全一致，权限严格为 `none` / `[]`。
- [ ] 通过宿主 MCP 协议 `pack_read` 与 `resources/read`（`nexteda://pack/nexteda.pack-mcu-hardware-skills/...`）可逐个读出全部 7 份声明文件。
- [ ] 自动化 schema 测试断言：`mcu-antipatterns.json` 每条反例均包含非空 `citations`、`evidenceGrade`（限定六级枚举）且无未标注出处的裸放行阈值；所有 Markdown 文件不含本地绝对路径、无可执行代码块声明。
- [ ] **用例 1 端到端引用验证**：3.4 节的目录注入已接上（运行时 `buildPackCatalog`，桌面端和用例运行器都用它）；用例 1 的 `c1-live-packs`（参考项）记录这次会话有没有读过本包。脚本化假传输两种情况都测过，真实模型实跑未验证。

### 4.2 负例测试与变异对照
1. **内容篡改负例**：临时副本中修改任意一份 Skill 1 个字节 → `nexteda-host plugins` 与 `pack_read` 必须因 `contentSha256 mismatch` 拒载/报错。
2. **越权清单负例**：临时副本中将 `permissions.filesystem` 改为 `project-readonly`、或 `output` 改为 `run-dir`、或 `network` 改为 `allowlist:example.com`、或加入 `externalBinary: ["node"]` → 宿主 `PluginManifest::validate()` 必须全部拒绝加载。
3. **未声明文件 / 路径穿越负例**：调用 `pack_read` 请求 `../pack-jlceda-basics/process-capabilities.json` 或未列在 `files` 的文件 → 宿主拒绝。
4. **变异对照**：① 故意在反例测试副本中删去一条 `citations` 或写入非法 `evidenceGrade: "verified"`，断言 schema 校验测试失败；② 故意把 `contentSha256` 改成错误哈希，断言宿主校验测试失败。

## 5. 最终决定与实现记录（2026-12-20）

依据用户 2026-12-20 授权原话（「你调研（文献、官方文档、成熟工程、社区反映，或者你能找到更好的方法），能实测的尽量实测，然后再决定，最后你再派俩subagent（neon high）执行」），本任务最终落地决定如下：

1. **独立新建 Layer 1 纯数据包 `plugins/pack-mcu-hardware-skills/`**（`kind: "pack"`、`license: "CC-BY-4.0"`、`filesystem: "none"`、`output: "none"`、`network: "none"`、`credentials: []`、`externalBinary: []`），与 `pack-jlceda-basics` 严格互补、零重复。
2. **6 份高信噪比 Markdown Skills + 1 份强 Schema JSON 反例库（12 条 `AP-001..AP-012`）**：全部 7 份数据文件列于 `nexteda-plugin.json` `files` 并绑定 `contentSha256`（LF 换行统一）；测试脚本 `tests/pack.test.mjs` 不列于 `files`（保持 `pack_read` 暴露面纯净），由 `ci-core.yml` 在 Ubuntu 与 Windows 上执行。
3. **严守零无出处魔法数字**：锁定手册数值（`ESP32-C3-WROOM-02` `fee0ba1d3868`、`SHT4x` `a727a4868bc9`、`AMS1117` `189a2651878a`、`TPD4E05U06` `798ab5d3cf58`）全部带 SHA-256 前缀与页码/表号/条件；未锁定规范与指南数值（USB-C `Rd = 5.1 kΩ` 与 `VBUS <= 10 µF` 精确条款页码、`EN` 外部 `10 kΩ + 1 µF`、天线净空 `15 mm`、去耦距离 `3 mm`）一律标 `unverified` / `pendingVerification: true`，不作自动放行阈值。

### 实现验证实测记录

- `node --test "plugins/pack-mcu-hardware-skills/tests/*.test.mjs"`：**8/8 通过**（清单与 `contentSha256`=`b455a85a232232e6482a88a1354aa0695c72cc588628b1f2dae52e2864fe9d41` 校验、6 份 Skill 元数据/LF/无本地绝对路径/无可执行代码块校验、12 条反例 schema/六级枚举/引用完整性与规则盲区校验、宿主工具名/`pack_read` 跨包目标/`review-schematic` 规则号/`AP-*` 与仓库引用文件存在性交叉核验、1 字节篡改及孤儿文件负例、越权清单负例、缺引用/非法等级/无 SHA 宣称 `datasheet`/`pendingVerification` 无对应引用负例、非法本地绝对路径（含 `/` 与 `\`）与可执行块负例）。
- `cargo run --locked --quiet -p nexteda-host -- plugins plugins`：正常加载 `nexteda.pack-mcu-hardware-skills	Pack	0.1.0	unsigned-local`。
- `cargo test --locked -p nexteda-host --lib`：**45/45 通过**（含 `repo_plugins_manifests_are_valid_and_hash_verified`）。
- 跨进程真实 `nexteda-host mcp --project <tmp> --plugins plugins --readonly` 实测：`resources/list` 返回 7 条 `nexteda://pack/nexteda.pack-mcu-hardware-skills/...` 资源；7 份文件经 `pack_read` 与 `resources/read` 全部读通（5 次全量 7 文件 `pack_read` 中位数 `25.65 ms`）；路径穿越（`../pack-jlceda-basics/process-capabilities.json`）、未声明文件（`tests/pack.test.mjs`）及启动后运行期临时副本 1 字节篡改全部被真实 `nexteda-host` 拒绝。
- 5 轮 Verifier 打磨与真实变异对照记录见 [docs/REVIEWS/2026-12-20-pack-mcu-skills.md](REVIEWS/2026-12-20-pack-mcu-skills.md)。

## 6. 未验证项

- **用例 1 真实模型实跑引用**：没有模型密钥，真模型会不会按目录去读本包当前标记为 `未验证`；有密钥后跑 `node testcases/run.mjs 1 --vendor … --model …`，看 `c1-live-packs`。
- **USB Type-C Spec R2.x 精确章节页码与 ESP32-C3 硬件设计指南本地锁定版**：目前仅核对了网页摘要，未在本地核对锁定 SHA-256 PDF 原页，对应具体条款号标记为 `未验证`。
- **多模型对同一技能包的遵循度差异**（Claude / GPT / Gemini 在用例 1 下是否稳定调用 `pack_read`）：待多模型实跑记录（#258）验证，当前标记为 `未验证`。
