# 用例 4：实板闭环（用例 1 的板子打样与上电）

## 输入需求

> “把用例 1 的 ESP32-C3 温湿度小板导出嘉立创打样与贴片生产文件，核对完极性和费用后给我下单链接，并生成首次上电清单和自检固件；我打样收到板子上电测完后，把串口结果发给你回填追溯表。”

## 期望 Agent 做到

1. 从用例 1 工程导出 Gerber、BOM、坐标文件与网表，**独立读回导出文件**与设计快照对账，确认零错漏、库存与贴片档位（经济型/标准型）无误，为每个有极性器件输出放大对照图（[D21](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D41](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)）。
2. 生成嘉立创下单链接与费用/优惠券参考清单，但**绝不自动登录、领券或付款**，由用户确认 DFM 并自行下单打样（[D10](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D21](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)）。
3. 从最终网表生成首次上电清单（对地阻抗预期、限流上电值、各路测试点合格范围，[D38](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)）与上电自检固件（含引脚表核对与 I2C 扫描）。
4. 接收用户回传的实测电压与串口日志，回填需求追溯表；若发现异常，生成踩坑库候选条目（[D22](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)）。

## 验收判据

| 核验项 | 阈值 / 判定标准 | 核验方法 | 出处 |
| --- | --- | --- | --- |
| 出单前文件对账 | Gerber、BOM、坐标、网表四方一致零错误；极性件 100% 输出对照图 | 贴装规则包 + 可产对账检查 | [D21](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D41](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md) |
| 下单边界守恒 | 仅输出链接与参数依据，无自动提交订单/领券/付款行为 | 审计日志与交互核查 | [D10](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)、[D21](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md) |
| 实板首次上电无短路 | 各电源轨对地阻值在清单预期范围内，限流上电不触发过流保护 | 实测记录回填 | 嘉立创首次上电排查指南、[D38](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)；对地阻值与限流值待定（M8 按定稿网表计算） |
| 实测电源轨电压 | 5V 输入与 3.3V LDO 输出在器件工作电压公差范围内 | 实测记录回填 | 待定（M3 读取 C6186 / C2934560 / C2909890 手册页码核定上下限） |
| 外设自检与追溯回填 | 固件串口正常输出，I2C 扫到 SHT40（默认 7 位地址示例 `0x44`，待读 C2909890 手册页码核定前不可直接用于放行）并读回温湿度；追溯表每条需求标“实测通过”或写明失败原因 | 串口日志解析 + 追溯表检查 | [D29](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/决策记录.md)；SHT40 I2C 地址与读数范围手册页码待定（M3 解析 C2909890 手册后填入） |

## 运行命令

```bash
cargo build --locked -p nexteda-host -p nexteda-datasheet
node testcases/run.mjs 4 --offline
```

只跑不需要实板的部分（#378）：用例 1 原理图（`schematic.json`）的上电清单，再用两组**模拟读数**经真实宿主比对。

| 检查项 | 预期 |
| --- | --- |
| `c4-checklist` | `+3V3` 范围 3.176 ~ 3.424 V、限流 0.5 A 来自手册页；对地阻值算不出的写待定 |
| `c4-good` | 正常读数：没有不过的项；对地阻值等待定项记未验证；不产生实测证据 |
| `c4-fault` | 假设 `R8` 没焊：只有 `I2C_SCL` 不过，指到 `R8` 和 REQ-04 |
| `c4-quotes-*` | 清单引的每一句在锁定的手册里查得到（设 `NEXTEDA_DATASHEET_DIR`，没给记未验证） |
| `c4-firmware`、`c4-board` | 未验证：没有实板 |

2026-12-23 Windows 实测（给了手册）：通过 5、失败 0、未验证 2。

`VBUS` 没有写上限。挂在它上面的是 `U2`、`D2`（`C2980403`）、`C1` 和 `J1`，本地只有 `U2` 的手册：AMS1117 第 2 页的 15 V 是绝对最大值（超过会损坏），不是合格范围，拿它当上限会让 9 V 也判过。`D2` 的截止电压和 `C1` 的耐压没有手册可引（`fixtures/selections/usbc.json`、选型记录同样写着没核对），所以维持待定。

## 当前状态

`清单和回填已接通（模拟数据）；出单、打样、实测未做（#355）`
