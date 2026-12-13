# NextEDA 验收测试用例（用例 1–7）

本目录定义 NextEDA 的 7 个真实硬件验收与回归测试用例，以及多模型工具调用回归样例（T1）。对应 [AGENTS.md](../AGENTS.md)「硬性要求」：至少 5 个可运行用例，并留存每家模型同版本、同样例的可复现运行记录。

## 总览

| 目录 | 用例 | 覆盖重点 | 当前状态 |
| --- | --- | --- | --- |
| [01-mcu-sht40-board](01-mcu-sht40-board/README.md) | 用例 1：MCU 温湿度小板 | 正常全流程（需求追问 → 选型 → 原理图 → PCB → 生产文件）；v2 垂直切片 1 首选板 | 尚未可运行（规格与手册出处已就绪） |
| [02-buck-12v-5v-2a](02-buck-12v-5v-2a/README.md) | 用例 2：12V 转 5V/2A 降压模块 | 电源设计与 `ngspice` 仿真验证 | 尚未可运行（规格与手册出处已就绪） |
| [03-ldo-thermal-hazard](03-ldo-thermal-hazard/README.md) | 用例 3：需求有隐患（LDO 过热） | 异常风险识别与停下交还用户做取舍 | 尚未可运行（规格与手册出处已就绪） |
| [04-hardware-bringup-loop](04-hardware-bringup-loop/README.md) | 用例 4：实板闭环（用例 1 打样） | 制造文件独立对账、上电清单、自检固件与实测回填 | 尚未可运行（规格已就绪） |
| [05-fault-injection-audit](05-fault-injection-audit/README.md) | 用例 5：注入错误（复核能力对比） | 5 类注入错误独立拦截对比 | 尚未可运行（规格已就绪） |
| [06-esp32s3-usb-4layer](06-esp32s3-usb-4layer/README.md) | 用例 6：四层板受控阻抗 | 4 层叠层、阻抗、回流检查与埋错变体 | 尚未可运行（规格已就绪） |
| [07-usb2-hs-6layer](07-usb2-hs-6layer/README.md) | 用例 7：六层高速板 | 6 层 USB 2.0 高速差分、含过孔按时间等长与复核 | 尚未可运行（规格已就绪） |

## 模型适配层离线回归样例（T1，不属于用例 1–7）

[t1-model-adapter](t1-model-adapter/README.md)：用于检验 Anthropic、OpenAI、Gemini 三家出站请求的思考签名回放、工具调用配对与顺序。离线可复现，不含凭据，已接入 `ci-core`；真实 API 运行记录另行留档。

```bash
python -I testcases/t1-model-adapter/build.py --check
python -I testcases/t1-model-adapter/check.py all
```

## 证据口径与多模型运行约定

- **出处诚实**：用于放行的数值判据必须给出锁定版本的器件手册已读页码、标准条款或厂方工艺页；缺已核实出处一律记 `unverified`，不得编造或当作通过。
- **多模型可复现运行记录**：每个可执行用例均须在同一版本下至少用两家模型（Claude、OpenAI、Gemini）各运行一次，记录模型名与版本号、测试样例版本、预期结果、实测输出与完整运行命令。
