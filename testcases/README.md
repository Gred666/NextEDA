# Resonance 验收测试用例（用例 1–7）

本目录对照 [架构设计](../docs/架构设计.md)「测试用例」一节，定义产品的 7 个验收与回归测试用例。

## 总览

| 目录 | 用例 | 覆盖重点 | 当前状态 |
| --- | --- | --- | --- |
| [01-mcu-sht40-board](01-mcu-sht40-board/README.md) | 用例 1：MCU 温湿度小板 | 正常全流程（需求 → 选型 → 原理图 → PCB → 下单参数） | 未实现（要等 M7） |
| [02-buck-12v-5v-2a](02-buck-12v-5v-2a/README.md) | 用例 2：12V 转 5V/2A 降压模块 | 电源插件 + `ngspice` 仿真自动判定 | 未实现（要等 M6） |
| [03-ldo-thermal-hazard](03-ldo-thermal-hazard/README.md) | 用例 3：需求有隐患（LDO 过热） | 异常拦截路径，算出隐患停下交还用户 | 未实现（要等 M3） |
| [04-hardware-bringup-loop](04-hardware-bringup-loop/README.md) | 用例 4：实板闭环（用例 1 打样） | 制造文件对账、上电清单、自检固件与实测回填 | 未实现（要等 M8） |
| [05-fault-injection-audit](05-fault-injection-audit/README.md) | 用例 5：注入错误（核验能力对比） | 5 类注入错误拦截验证 + `easyeda-agent` 对比 | 未实现（要等 M9） |
| [06-esp32s3-usb-4layer](06-esp32s3-usb-4layer/README.md) | 用例 6：四层板受控阻抗（D35） | 4 层叠层、阻抗、回流检查、埋错变体与实测校准 | 未实现（要等 M10） |
| [07-usb2-hs-6layer](07-usb2-hs-6layer/README.md) | 用例 7：六层高速板（D35） | 6 层 USB 2.0 高速差分、含过孔按时间等长与复核 | 未实现（要等 M10） |

## 判据出处与多模型运行约定

- **阈值出处铁律（D05、D18）**：每个数值判据必须给出手册页码、标准条款或嘉立创工艺页；凡尚未读取原页核实或尚待实测标定的值，一律标注「待定」，绝不编造出处。
- **多模型可复现运行记录（D47）**：每个可执行用例均须在同一版本下至少用两家模型（Claude、OpenAI、Gemini）各运行一次，记录模型名与版本号、测试样例版本、预期结果、实测输出与完整运行命令。
