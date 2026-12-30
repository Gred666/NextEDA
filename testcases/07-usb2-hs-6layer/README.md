# 用例 7：六层高速板与按时间等长（D35）

## 输入需求

> “设计一块带 USB 2.0 高速（480 Mbps）接口的 6 层板（例如基于 ESP32-P4），采用嘉立创 6 层标准叠层，受控差分对和等长组由系统约束布线并按含过孔的时间等长核验；若嘉立创阻抗审核修改了线宽，读回后复核并通过 USB 高速枚举。”

## 期望 Agent 做到

1. 选择嘉立创公开 6 层标准叠层模板（板厚 0.8–2.0 mm，明确叠层编号，[D35](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)），并依据**实际选定的主控/PHY 料号**锁定其手册版本与已读页码，完成引脚、电源域、启动脚与复位时序要求核验（[D37](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D38](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)；如选 ESP32-P4，架构示例中的 1 ms 复位脉宽须实读对应手册原页及适用条件核定后再用于放行）。
2. 由核心约束布线器布通并锁定 USB 2.0 高速差分对与等长组（其余普通网络可交 Freerouting v2.5+），计算包含焊盘与过孔延时的飞行时间。
3. 运行多层阻抗、接口与 EMC 规则包，确保差分 90 Ω ±10%、对内偏斜、组内时延与参考平面回流全部满足判据；生成 ±10% 阻抗管控要求表。
4. 模拟或接收嘉立创工程师审核后的线宽调整，读回工程重跑阻抗与时延复核，实板验证 USB 2.0 High-Speed 枚举。

## 验收判据

| 核验项 | 阈值 / 判定标准 | 核验方法 | 出处 |
| --- | --- | --- | --- |
| 主控电源域、启动脚与复位时序 | 按实际选定主控/PHY 锁定版本手册的已读页码与适用条件核验电源域、启动脚锁存与复位脉宽（架构 D38 中 ESP32-P4 的 1 ms 复位要求仅为示例；未锁定实际器件手册版本、适用条件与已读页码前，该阈值标待定且不可参与放行，缺出处记“数据不足”） | 引脚规则包 + 供电入口规则包 | [D05](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D18](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D37](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D38](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)；实际选定器件手册版本、页码与适用条件待定（M3/M10 核定） |
| USB 2.0 高速差分阻抗 | 差分阻抗目标 90 Ω ±10%（待锁定规范条款页码与叠层快照日期后用于放行），且与嘉立创工厂实测报告偏差在 ±10% 内 | 阻抗推导器 + 工厂实测报告 | USB 2.0 规范、[D35](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)；规范条款页码与 6 层叠层快照日期待定（M10 核定） |
| 含过孔按时间等长与对内偏斜 | 差分对内偏斜与等长组飞行时间差（计入焊盘与过孔延时，非 0 ps）均在核定限值内（具体 ps 限值待定前不可参与放行） | `多层阻抗` 规则包（核心自算过孔延时） | [D35](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)；具体 ps 限值、适用条件与规范条款待定（M10 接口插件与实际选定主控指南核定） |
| 回流与换层过孔 | 差分换层配成对缝合地孔，无跨分割，关键信号不走平面层 | `多层阻抗` 规则包 + `EMC` 规则包 | [D35](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D44](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md) |
| 厂方改线宽回读复核 | 读回工程师调整后的线宽/间距，全量重算阻抗与间距零阻断 | 写后回读 + 核验引擎全量复核 | [D19](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D35](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md) |
| 实板高速枚举 | 实板连接主机完成 USB 2.0 High-Speed（480 Mbps）稳定枚举并回填追溯表 | 实板主机枚举测试记录 | USB 2.0 规范、[D35](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md) |

## 运行命令

当前尚无可运行命令（依赖 M10 6 层受控布线、含过孔按时间等长与多层阻抗规则包，待 M10 实测后补录）。

## 当前状态

`未实现（要等 M10）`
