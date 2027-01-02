# 用例 7：六层高速板（ESP32-P4 USB 2.0 High-Speed）

> 对应 Issue [#690](https://github.com/Gred666/NextEDA/issues/690) · 按现行插件架构与运行器（`testcases/run.mjs` 经真实 `nexteda-host`）重写（2027-01-02）。
> 对照范本：[用例 6（四层板受控阻抗与多层检查）](../06-esp32s3-usb-4layer/README.md)。

## 1. 输入需求

> “设计一块带 USB 2.0 高速（480 Mbps）接口的 6 层板，主控选定 `ESP32-P4NRW32X`（Chip Revision `v3.x`，QFN104 10×10 mm），采用嘉立创 6 层 1.6 mm 标准受控阻抗叠层 `JLC06161H-3313`，核验 USB 2.0 HS 90 Ω 差分阻抗、参考平面连续性、换层缝合地孔与厂方改线宽回读复核；后续补齐含过孔延时的按时间等长核验。”

## 2. 锁定器件与叠层基线（全部有原始出处，2027-01-02 实读）

### 2.1 主控与手册锁定

- **选定料号**：`ESP32-P4NRW32X`（内置 32 MB 1.8 V OPI/HPI PSRAM，QFN104 10×10 mm，环境温度 −40 ~ 85 °C，芯片版本 `v3.x`）。
- **锁定手册**：`ESP32-P4 Series Datasheet Pre-release v0.7`（<https://documentation.espressif.com/esp32-p4_datasheet_en.pdf>，2027-01-02 读取，SHA-256 `fb4f3e91cc2ac519ec08cdec3dac9cb62b546cf5402ead1c5b83595a21bb6bc6`；注：该文档封面与第 88 页标有 `PRELIMINARY`，量产定型前须随正式版手册复核）。
- **配套设计指南**：`ESP32-P4 Hardware Design Guidelines`（<https://docs.espressif.com/projects/esp-hardware-design-guidelines/en/latest/esp32p4/schematic-checklist-esp32p4.html> 与 `pcb-layout-design-esp32p4.html`，2027-01-02 读取）。

| 硬件基线项 | 手册实读参数与适用条件 | 精确出处 |
| --- | --- | --- |
| USB 2.0 High-Speed OTG 专用引脚 | `Pin 49` = `USB2 OTG PHY DM`（`USB_D-`），`Pin 50` = `USB2 OTG PHY DP`（`USB_D+`），内置 UTMI HS 收发器（480 Mbit/s，兼容 USB 2.0 与 OTG Rev 1.3 / 2.0） | Datasheet v0.7 §4.2.2.9，p. 75–76 |
| USB PHY 供电与 ESD 电容 | `Pin 51` `VDD_USBPHY` 推荐 `2.97 ~ 3.63 V`（典型 `3.3 V`），最大电流 `20 mA`（建议 `10 nF + 0.1 µF + 4.7 µF` 去耦）；USB 2.0 HS 连接器端 ESD 保护二极管寄生电容 **`≤ 1 pF`** | Datasheet v0.7 Table 2-12 p. 32、Table 5-2 p. 89；HDG Schematic Checklist（USB PHY Power Supply / USB） |
| 核心与主要电源域 | `VDD_HP_0/1/2/3`（Pin 26/54/76/91，注：Pin 54 仅 v3.x 为 `VDD_HP_1`，v1.0/v1.3 为 NC）推荐 `0.99 ~ 1.3 V`（典型 `1.1 V`，外部 DCDC，`I_VDD ≥ 0.5 A`）；`VDD_LDO`/`VDD_DCDCC`/`VDD_ANA`/`VDD_LP` `3.0 ~ 3.6 V`；`VDD_BAT` `2.5 ~ 3.6 V`（不可悬空）；`VDD_IO_0/4/5/6` 与 `VDD_FLASHIO` `1.65 ~ 3.6 V`；`VDD_PSRAM_0/1` `1.65 ~ 1.95 V` | Datasheet v0.7 Table 2-12 p. 32、Table 5-2 p. 88–89；HDG Schematic Checklist（Power Supply） |
| 上电与复位时序（`CHIP_PU`） | 电源轨稳定时间 **`t_STBL ≥ 50 µs`**；有效复位低电平脉宽 **`t_RST ≥ 1000 µs`（`1.0 ms`）**（`V_IL_nRST = -0.3 ~ 0.25 × VDD_BAT`，不可悬空；HDG 建议外部 RC 延迟 `R = 10 kΩ`、`C = 1 µF`） | Datasheet v0.7 Fig 2-3 p. 33、Table 2-14 p. 34、Table 5-4 p. 89；HDG Schematic Checklist（Chip Power-up and Reset Timing） |
| 启动脚（Strapping Pins） | `GPIO35`（内部弱上拉，默认 `1`）、`GPIO36`/`GPIO37`/`GPIO38`（悬空）；`SPI Boot` 要求 `GPIO35 = 1`，`Joint Download Boot`（含 USB 2.0 HS OTG 全速烧录）要求 `GPIO35 = 0, GPIO36 = 1`；建立时间 `t_SU ≥ 0 ms`，保持时间 **`t_H ≥ 3 ms`**（JTAG 源由 `GPIO34` 控制） | Datasheet v0.7 Table 3-1 p. 36、Table 3-2 & 3-3 p. 37、Table 3-7 p. 39 |

### 2.2 嘉立创 6 层 1.6 mm 标准受控阻抗叠层（2027-01-02 实读）

来源：<https://jlcpcb.com/impedance>（`6-Layer Impedance Control Stackup`，1.6 mm，外层 `1 oz` = `0.035 mm` / 内层 `0.5 oz` = `0.0152 mm`，阻焊 `C1 = 1.2 mil / C2 = 0.6 mil / C3 = 1.2 mil / Er = 3.8`，读取日期 `2027-01-02`，复查日期 `2027-04-02`）。

本用例锁定 **`JLC06161H-3313`**（对称结构，与 4 层 `JLC04161H-3313` 外层半固化片一致；第 2 步补齐数据包时一并收入 `JLC06161H-1080`、`JLC06161H-2116A`、`JLC06161H-7628`）：

| 层 / 介质 | 材料规格 | 压合厚度 | 介电常数 $D_k$ | 推荐层角色 |
| --- | --- | --- | --- | --- |
| L1（Top） | Copper `1 oz` | `0.035 mm` | — | `signal`（主高速信号含 USB 2.0 HS 与器件） |
| Prepreg L1–L2 | `1 × 3313` | `0.0994 mm` | `4.10` | 外层控阻抗介质 |
| L2（Inner 1） | Copper `0.5 oz` | `0.0152 mm` | — | `gnd_plane`（L1 完整地参考面） |
| Core L2–L3 | FR-4 Core | `0.55 mm` | `4.6` | 芯板 |
| L3（Inner 2） | Copper `0.5 oz` | `0.0152 mm` | — | `signal`（内层高速/普通信号） |
| Prepreg L3–L4 | `1 × 2116` | `0.1088 mm` | `4.16` | 中间半固化片 |
| L4（Inner 3） | Copper `0.5 oz` | `0.0152 mm` | — | `power_or_gnd`（电源或第二参考地平面） |
| Core L4–L5 | FR-4 Core | `0.55 mm` | `4.6` | 芯板 |
| L5（Inner 4） | Copper `0.5 oz` | `0.0152 mm` | — | `gnd_plane`（L6 完整地参考面） |
| Prepreg L5–L6 | `1 × 3313` | `0.0994 mm` | `4.10` | 外层控阻抗介质 |
| L6（Bottom） | Copper `1 oz` | `0.035 mm` | — | `signal`（次级信号与器件） |

> 注：`jlcpcb.com/impedance` 静态页列出上述完整压合厚度与 Prepreg $D_k$；各叠层的厂方计算器参考线宽在第 2 步补齐 6 层叠层数据包时经嘉立创在线计算器逐项抄录并注明日期，未核对的参考线宽不编造数字。

## 3. 本用例查什么、不查什么

### 3.1 现行架构边界（对照仓内真实插件核实，2027-01-02）

- 现行架构**没有**旧文档所述的「核心约束布线器」与独立「规则包」，所有检查经 `testcases/run.mjs` 启动真实 `nexteda-host`，调用已钉住的插件完成：
  - 叠层数据包：`nexteda.pack-stackup-jlcpcb`（经宿主 `pack_read` 校验 SHA-256）；
  - 受控阻抗与多层回流：`nexteda.impedance-check`（`imp_solve`、`imp_check_board`）。
- 实查 `plugins/impedance-check/lib/*.mjs`（2027-01-02）确认：目前**仅有**特征阻抗求解（`solver.mjs`）与 `SI-000`–`SI-005` 几何回流/净空/阻抗检查（`board-check.mjs`、`plane-gaps.mjs`），**尚无**传播速度、过孔延时与按时间等长计算代码；同时 `plugins/pack-stackup-jlcpcb/` 目前仅有 4 层叠层表（`jlcpcb-4layer-stackups.json`），缺 6 层叠层表。
- **不查的范围**：本用例不承担原理图审图与器件选型核对（由用例 1、用例 5 覆盖；第 2.1 节的 `ESP32-P4NRW32X` 电源/复位/启动脚参数作为后续原理图与上电核对的锁定依据）；不承担自动布线。

### 3.2 验收判据矩阵

| 核验项 | 检查项 ID（计划） | 阈值与判定口径 | 核验插件 / 方法 | 出处与当前阶段 |
| --- | --- | --- | --- | --- |
| 6 层叠层锁定与 90 Ω 差分阻抗综合 | `07-stackup-pack-and-solve` | 锁定 `JLC06161H-3313`（`2027-01-02`）；USB 2.0 HS 差分目标 **`90 Ω ±10%`**（`81–99 Ω`）；`imp_solve` 输出外层微带（及内层带状线）线宽/线距并生成阻抗管控表 | `pack_read` + `imp_solve`（`signoff`） | USB 2.0 Spec §7.1.1.3（90 Ω ±15% 线缆 / ±10% 驱动）、ESP32-P4 HDG PCB Layout（90 Ω ±10%）、`jlcpcb.com/impedance` `2027-01-02`（第 2–3 步实现） |
| 6 层好板基线零误报 | `07-good-board-zero-false-positives` | `status=pass`，0 违规，0 `skippedChecks`，项目树哈希不变 | `imp_check_board`（6 层好板夹具） | `tool`（第 3 步实现） |
| 埋错：跨参考平面分割 | `07-fault-plane-split` | 命中 `P0` `SI-001`（`USB_HS_DP` / `USB_HS_DM`，准确报参考层如 `L2` 或 `L5`），无额外误报 | `imp_check_board`（跨分割夹具） | ESP32-P4 HDG PCB Layout（continuous reference ground plane）（第 3 步实现） |
| 埋错：换层缺缝合地孔 | `07-fault-stitching-via` | 命中 `SI-002`（`USB_HS_DP` / `USB_HS_DM`）；与用例 6 同口径：未锁定芯片/应用笔记硬距离前显式标 `thresholdStatus=provisional`、`thresholdEvidenceSource=unverified`，不冒充硬限值 | `imp_check_board`（缺缝合地孔夹具） | ESP32-P4 HDG PCB Layout（要求换层处加一对地回流过孔，未给具体毫米数）；TI SPRAAR7J §2.4 建议 200 mil 内越近越好（第 3 步实现） |
| 埋错：阻抗超 ±10% 与厂方改线宽回读复核 | `07-fault-impedance-and-fab-revision` | 线宽偏离目标使差分阻抗超 ±10% 时命中 `P0` `SI-004`；模拟嘉立创工程审单调整线宽并读回后，重跑 `imp_check_board` 回到 `90 Ω ±10%` 内、0 违规 | `imp_check_board`（超差夹具 + 厂方改线宽回读夹具） | USB 2.0 Spec §7.1.1.3、ESP32-P4 HDG PCB Layout（第 3 步实现） |
| 含过孔延时的按时间等长（对内偏斜） | `07-time-domain-skew` | **待第 4 步单独调研与设计文档 PR 确认后实现**。核实：USB 2.0 Spec §7.1.3 仅规定**线缆**偏斜 `< 100 ps`（非单独 PCB 限值），`ESP32-P4 HDG` PCB Layout 仅要求 USB 差分对「等长平行走线」而未给出具体 mil/ps 硬限值（同页仅对 MIPI 写了 `10 mil`/`30 mil`、对 SDIO 写了 `±50 mil`）。在核定带明确出处的 PCB 偏斜阈值或由用户在约束中显式指定前，**不编造数字、不拿无出处数字放行** | 第 4 步新增传播速度与过孔延时计算后接入 | USB 2.0 Spec §7.1.3、ESP32-P4 HDG PCB Layout（`2027-01-02` 实读确认缺硬限值） |
| 厂方 TDR 阻抗条实测回填 | `07-fab-coupon-tdr-backfill` | 收到 6 层实板嘉立创 TDR 阻抗条报告后经 `measuredCoupons` 校准（±10%） | 离线用例恒标 `unverified` | 需实板打样后以 `measurement` 证据补录，不算通过 |
| 实板 USB 2.0 高速枚举 | `07-usb2-hs-real-board-enumeration` | 6 层实板连接主机完成 USB 2.0 High-Speed（480 Mbps）稳定枚举与眼图/误码记录 | 离线用例恒标 `unverified` | 无实板，照实写「未验证」，不算通过 |

## 4. 分步落地计划（#690）

1. **第 1 步（本 PR）**：重写本 `README.md`，清除旧架构表述并补齐全部原始出处，待用户确认。
2. **第 2 步（独立 PR）**：在 `plugins/pack-stackup-jlcpcb/` 补齐嘉立创 6 层标准叠层数据文件（`jlcpcb-6layer-stackups.json`，含读取日期、复查日期与厂方计算器参考点）。
3. **第 3 步（独立 PR，待 `claude/impedance-one-gerber` 合并后再碰 `plugins/impedance-check/`）**：编写 `testcases/07-usb2-hs-6layer/case.mjs`、6 层好板与埋错夹具及自测（覆盖 `07-stackup-pack-and-solve`、好板零误报、跨分割、缺换层缝合地孔、阻抗超差与厂方改线宽回读，两项实板项标 `unverified`），同步更新 `testcases/README.md`、`docs/验收表.md` 与根目录 `README.md`。
4. **第 4 步（先独立文档 PR，确认后再写代码 PR）**：调研并设计介质有效介电常数 / 传播速度、微带与带状线传输延时、过孔（含过孔残桩）延时建模公式、误差范围及对照工具（如 Saturn PCB / KiCad / 2D FVM 电容电感法），用户确认后再落地代码与用例。

## 5. 运行命令

当前处于第 1 步文档定稿阶段，`case.mjs` 尚未建立，暂无可运行命令；第 3 步完成后运行方式与用例 6 一致：

```bash
cargo build --locked -p nexteda-host
node testcases/run.mjs 7 --offline --out testcases/.out
```

## 当前状态

`文档已按现行架构重写（待确认后依次落地 6 层叠层数据、case.mjs 与按时间等长）`
