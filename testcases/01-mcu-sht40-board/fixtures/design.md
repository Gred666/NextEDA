# 用例 1 设计需求（锁定的输入）

用户原话：「帮我做一块双层 MCU 温湿度监测小板：主控用 ESP32-C3 模组，接一颗 SHT40 温湿度传感器，通过 USB-C 5V 供电，用 AMS1117-3.3 降压到 3.3V，适合在嘉立创打样贴片。」

| 编号 | 需求 | 机读验收字段 |
| --- | --- | --- |
| REQ-01 | USB-C 5 V 供电，CC1/CC2 各有独立 5.1 kΩ 下拉 | `review:R048=0` |
| REQ-02 | 3.3 V 由 AMS1117-3.3 提供；供电能力不小于 ESP32-C3 模组对外部电源要求的 0.5 A（指能给出的电流，不是持续电流） | `datasheet:ams1117:currentLimitMin>=500mA` |
| REQ-03 | 主控 ESP32-C3-WROOM-02-N4，EN 不浮空，GPIO8/GPIO9 满足启动模式 | `review:R0xx=0` |
| REQ-04 | SHT40 经 I²C 接主控，SDA/SCL 有上拉，VDD 1.08–3.6 V | `review:R009=0` |
| REQ-05 | 双层板，制造文件与板子一致，适合嘉立创贴片 | `mfg:status=pass` |
| REQ-06 | 电源脚去耦电容布局满足所选器件布局指南 | `geometry:decoupling` |
