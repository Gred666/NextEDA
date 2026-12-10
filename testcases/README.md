# NextEDA 验收测试用例（用例 1–7）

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

## 模型适配层回归样例（T1，不属于用例 1–7）

[t1-model-adapter](t1-model-adapter/README.md)：给 M1 第 6 步适配层选型用的离线多轮对话样例（#126），三家（Anthropic、OpenAI、Gemini）同一套中立输入，断言各家出站请求的思考签名回放、工具调用配对与顺序。与实现无关，离线可复现，不含任何凭据；真实 API 实测另做。

```bash
python -I testcases/t1-model-adapter/check.py all
```

## 判据出处与多模型运行约定

- **阈值出处铁律与待定项禁放行（D05、D18、D39）**：每个用于放行的数值判据必须给出锁定版本的器件手册已读页码、标准条款或嘉立创工艺页；凡标注「待定」「架构示例」「插件示例」的数值仅用于说明检查维度，在锁定具体器件/文档版本并实读原页核定前**不得参与放行**（缺已核实出处一律记「数据不足」，绝不当作通过或编造出处）。
- **多模型可复现运行记录（D47）**：每个可执行用例均须在同一版本下至少用两家模型（Claude、OpenAI、Gemini）各运行一次，记录模型名与版本号、测试样例版本、预期结果、实测输出与完整运行命令。
