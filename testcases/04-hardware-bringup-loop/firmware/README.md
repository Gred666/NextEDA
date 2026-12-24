# 用例 1 自检固件（ESP32-C3）

上电后从 USB-C 串口（USB Serial/JTAG）每 2 秒打印一行 JSON：

| `selftest` | 内容 | 正常时 |
| --- | --- | --- |
| `lines` | 启动时各线电平（内部上下拉关闭），只打一次 | `SDA`、`SCL`、`IO2`、`IO8`、`BOOT` 都是 1 |
| `scan` | I²C 扫描到的地址 | `["0x44"]` |
| `sht40` | 读一次温湿度，带 CRC 校验 | `result` 为 `pass` |

`lines` 只打一次，串口监视器开晚了就按一下复位键。

**这块板上没有可由程序控制的灯**：`LED1` 经 `R9` 接在 `+3V3` 上，是电源灯，通电就亮。固件不做点灯。

## 编译

需要 ESP-IDF 6.0（本机 6.0.1 编过），只用自带组件，不联网。在装好 IDF 环境的终端里：

```bash
idf.py -C testcases/04-hardware-bringup-loop/firmware -B build/case1-selftest -DSDKCONFIG=build/case1-selftest/sdkconfig build
```

**只验证过编译。烧录和在实板上运行：未验证**（没有打样，#355）。CI 不装 ESP-IDF，不编译它。
