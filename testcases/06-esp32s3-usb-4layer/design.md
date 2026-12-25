# 用例 6 设计与约束基线：ESP32-S3 + USB-C 4 层受控阻抗板

> 对应 Issue [#301](https://github.com/Gred666/NextEDA/issues/301) · 规则与求解引擎见 [叠层与受控阻抗检查插件](../../docs/叠层与受控阻抗检查插件.md)。
> 用户 2026-12-20 原话：「你调研（文献、官方文档、成熟工程、社区反映，或者你能找到更好的方法），能实测的尽量实测，然后再决定，最后你再派俩subagent（neon high）执行」
> 用户 2026-12-22 原话：「看 NextEDA 里标了 agent:antigravity 的 issue，按这个顺序做：#299、#301、#259、#236，然后 #296、#297、#298。写完挂 review:claude。还是跟之前同样的要求」

## 1. 锁定叠层（全用例唯一真源）

全用例在数据包读取（`nexteda.pack-stackup-jlcpcb`）、2D FVM 阻抗计算（`imp_solve`）与多层几何核验（`imp_check_board`）中统一绑定同一套嘉立创 4 层 1.6 mm 标准受控阻抗叠层：

| 项目 | 锁定值 | 出处与核验方式 |
| --- | --- | --- |
| 叠层编号 | `JLC04161H-3313` | `plugins/pack-stackup-jlcpcb/jlcpcb-4layer-stackups.json`（经宿主 `pack_read` 实时 SHA-256 核验） |
| 叠层快照日期 | `2026-12-20` | 嘉立创在线阻抗计算器 `jlcpcb.com/pcb-impedance-calculator` 与叠层页 `jlcpcb.com/impedance` |
| 层架构（4 层） | `L1 Signal / L2 GND / L3 GND / L4 Signal` | `layerRoles: ["signal", "gnd_plane", "gnd_plane", "signal"]` |
| L1–L2 压合介质厚 | `0.0994 mm`（`3.91 mil`；半固化片规格 `1x 3313 4.2 mil`） | 同上叠层表（`pressedDielectricMm` / `nominalPrepregSheetMm`） |
| Prepreg $D_k$ / 芯板厚 | `4.10` / `1.265 mm`（$D_k = 4.6$） | 同上叠层表 |
| 铜厚与阻焊 | 外层 `1 oz`（`0.035 mm` / `1.38 mil`）、内层 `0.5 oz`（`0.0152 mm`）、阻焊 $D_k = 3.8$ | 同上叠层表 |

## 2. 受控阻抗与布局约束

| 核验对象 | 约束指标 | 推荐几何（`JLC04161H-3313`） | 依据与口径 |
| --- | --- | --- | --- |
| USB 2.0 差分对（`USB_DP` / `USB_DM`） | `90 Ω ±10%`（`81–99 Ω`） | 线距 `S = 0.127 mm`（`5.0 mil`）；嘉立创计算器参考线宽 `0.12344 mm`（`4.86 mil`，2D FVM `signoff` 算得 `93.62 Ω`，`+4.02%`）；2D FVM `signoff` 综合线宽 `0.13642 mm`（`5.371 mil`，算得 `90.04 Ω`；好板基线取 `0.1364 mm`） | USB 2.0 Specification §7.1.1.3（90 Ω ±15% 驱动/线缆特性阻抗，PCB 管控取更严的 ±10%）、Espressif ESP32-S3 Hardware Design Guidelines、`tool` |
| 2.4 GHz RF 单端线（`RF_50`） | `50 Ω ±10%`（`45–55 Ω`） | 嘉立创计算器参考线宽 `0.15088 mm`（`5.94 mil`，2D FVM `signoff` 算得 `51.39 Ω`，`+2.78%`）；2D FVM `signoff` 综合线宽 `0.16036 mm`（`6.313 mil`，算得 `49.89 Ω`；好板基线取 `0.1604 mm`） | Espressif ESP32-S3 Hardware Design Guidelines（50 Ω 射频走线与匹配网络要求）、`tool` |
| 模组天线净空区（`ESP32S3_ANT`） | 投影区域 `[40..55, 0..18] mm` 在 `L1–L4` **全部铜层无铜、无走线、无焊盘、无过孔** | L2/L3 地平面止于 `x = 39 mm`，留足 `1 mm` 安全退缩 | Espressif ESP32-S3 Hardware Design Guidelines（PCB 板载天线净空要求）、`SI-003`（`P0`） |
| 高速线参考面连续性 | `L1` 高速线下方 `L2` 完整实心 GND、`L4` 下方 `L3` 完整实心 GND；禁止走内电层（`SI-000`）与跨分割/空洞（`SI-001`） | 好板 `L2`/`L3` 无割缝 | `SI-000` / `SI-001`（`P0`） |
| 换层缝合地孔距离 | 暂用 `≤ 1.5 mm`（**`provisional` 告警口径**，不作硬性放行门禁） | 好板换层过孔旁 `0.81 mm` 处放 GND 缝合孔；`stitchViaThresholdLocked: false` | 经核对 Espressif ESP32-S3 HDG、USB 2.0 规范与 JLCPCB 阻抗文档，三者均要求高速线换层就近放置 GND 回流过孔，但均未将 `1.5 mm` 定为通用硬性放行阈值；因此在 `imp_check_board` 中显式标为 `thresholdStatus: "provisional"`、`thresholdEvidenceSource: "unverified"`（`SI-002`；约束里没写信号速度，按高速判，`P1`） |
| 实板阻抗条 TDR 校准 | 收到嘉立创实测阻抗报告后回填 `measuredCoupons` 校验 ±10% 偏差并记录校准系数 | 离线用例显式报告 `status: "unverified"` | `SI-005` 需真实打样回板 TDR 实测报告（`measurement`），离线阶段绝不伪造通过 |

## 3. 夹具矩阵与埋错覆盖

所有夹具共用同一份 `fixtures/constraints.json`（不写死 `widthMm`，由 `imp_check_board` 直接从各板 `pcbGeometry.traces` 提取真实走线宽度）：

| 夹具文件 | 与好板基线的唯一差异 | 预期触发规则与口径 |
| --- | --- | --- |
| `fixtures/board_good.json` | 4 层 ESP32-S3 + USB-C + Buck 好板基线（`55 × 35 mm`，USB `L1→L4` 换层旁 `0.81 mm` 缝合地孔，天线区 `[40..55, 0..18]` 全层无铜） | `status: "pass"`，0 违规，0 `skippedChecks`，2 项阻抗均通过 |
| `fixtures/fault_plane_split.json` | `L2` 地平面在 `x = [16..18] mm` 开 2 mm 割缝，横穿 `USB_DP`/`USB_DM` 下方 | 仅 `SI-001`（`P0`，1 条，同时列出 `USB_DP` 与 `USB_DM`，无额外误报；约束里没写信号速度，按高速判） |
| `fixtures/fault_missing_stitch_via.json` | 将换层旁 GND 缝合孔移至 `5.502 mm` 外（`(33.5, 12.13)`） | 仅 `SI-002`（`P1`，2 条，命中 `USB_DP`/`USB_DM`，`P0=0`，`thresholdStatus: "provisional"`，`thresholdEvidenceSource: "unverified"`，`thresholdMm: 1.5`） |
| `fixtures/fault_antenna_keepout.json` | `L3` 地平面右边界延展至 `x = 46 mm`，侵入天线净空框 `6 mm` | 仅 `SI-003`（`P0`，1 条，`layers: ["L3"]`，无额外层或规则误报） |
| `fixtures/fault_impedance_out_of_spec.json` | `USB_DP`/`USB_DM` 线宽改为 `0.26 mm`（2D FVM `signoff` 实算 `66.37 Ω`，`-26.26%`）、`RF_50` 线宽改为 `0.30 mm`（实算 `35.25 Ω`，`-29.50%`） | 仅 `SI-004`（`P0`，2 条，均超 ±10% 容差，无额外误报） |

## 4. 后续 `jlceda_read_board` 几何导出接入边界

当前 `plugins/eda-jlceda` 的 `jlceda_read_board` 仅返回器件摆放、不含网络名的过孔及 PADS 网表，尚未输出 PCB 铜走线（`PCB_PrimitiveLine`）、内电层铺铜/挖空（`PCB_PrimitivePoured`/`PCB_PrimitiveFill`）、禁布区（`PCB_PrimitiveRegion`）与过孔网络归属（详见 [叠层与受控阻抗检查插件](../../docs/叠层与受控阻抗检查插件.md#12-对照-originmain27a4f44的事实核实)）。

因此本用例离线部分采用标准 `pcbGeometry` JSON 夹具（字段契约 `{ layerCount, traces, planes, vias, pads }`）驱动真实 `nexteda-host` 与 `nexteda.impedance-check`。待后续 `eda-jlceda` 扩展 `jlceda_read_board` 输出同构 `pcbGeometry` 字段后，可直接把导出的几何 JSON 接入同一条 `imp_check_board` 链路，无需改动检查规则与判定口径。
