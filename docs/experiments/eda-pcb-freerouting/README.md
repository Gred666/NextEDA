# FreeRouting 离线生成 SES 实测

[#59 的 A 路线](https://github.com/Gred666/NextEDA/issues/59)把嘉立创EDA 导出的 Specctra DSN 交给外部进程布线，再把 SES 导回。本次在 Windows x64（10.0.26300）验证中间的 DSN → SES。输入是 [#70](https://github.com/Gred666/NextEDA/pull/70) 用国内版 `4.1.123.e61f456f` 半离线模式导出的双电阻合成夹具，包含顶底两层，`wiring` 为空。首次导出与关闭重开后的导出均为 1396 字节，SHA-256 相同。

## 上游版本和离线依据

- 正式版 `v2.6.0` 自带原生 CLI，该 tag 的 CLI 启动时无条件启动版本检查线程。离线开关于 2026-12-07 加入，晚于该 tag。[v2.6.0 CLI 源码](https://github.com/freerouting/freerouting/blob/aa7d6c0a0dc8b2e861fe20a501839ac5a6a79519/src/main/java/app/freerouting/cli/FreeroutingCli.java#L58-L65)、[离线开关提交](https://github.com/freerouting/freerouting/commit/f97d8db765254092331c8b9c690167c535f4c932)
- 实测预发行显示 `Freerouting 2.6.1-SNAPSHOT`，对应 Windows x64 ZIP `freerouting-cli-SNAPSHOT-20261208_183500-windows-x64.zip` 和源码提交 `3295f06311e134b63b71df0271658bedf8c22f82`。ZIP 的本地 SHA-256 同时匹配 GitHub 资产摘要和上游校验清单。预发行标签会被自动更新，复跑须核对资产哈希。[Windows 构建记录](https://github.com/freerouting/freerouting/actions/runs/48118261797/job/147718137885)、[发布记录](https://github.com/freerouting/freerouting/actions/runs/48118261797/job/147744835559)、[官方预发行页](https://github.com/freerouting/freerouting/releases/tag/SNAPSHOT)
- 固定提交的原生入口关闭 GUI、REST 和 MCP，启用 `offline_mode` 后跳过版本检查线程。遥测初始化在离线模式下提前返回，配置引导跳过写入 `freerouting.json`。运行日志显示 `Offline mode is enabled; telemetry is disabled`，临时用户数据目录只有日志。离线行为依据固定提交的实现和本次日志。[CLI 参数](https://github.com/freerouting/freerouting/blob/3295f06311e134b63b71df0271658bedf8c22f82/docs/command_line_arguments.md#L192-L199)、[原生入口](https://github.com/freerouting/freerouting/blob/3295f06311e134b63b71df0271658bedf8c22f82/src/main/java/app/freerouting/cli/FreeroutingCli.java#L63-L84)、[遥测初始化](https://github.com/freerouting/freerouting/blob/3295f06311e134b63b71df0271658bedf8c22f82/src/main/java/app/freerouting/startup/AnalyticsBootstrap.java#L36-L52)、[配置引导](https://github.com/freerouting/freerouting/blob/3295f06311e134b63b71df0271658bedf8c22f82/src/main/java/app/freerouting/startup/GlobalSettingsBootstrap.java#L153-L160)

## 复跑

从仓库根目录用 Windows PowerShell 5.1 或 PowerShell 7 运行，将 `-DsnPath` 指向 [#70](https://github.com/Gred666/NextEDA/pull/70) 导出的 `first.dsn` 或 `reopened.dsn`。不带 `-CliPath` 时，脚本用 `gh` 将固定 ZIP 与校验清单下载到新建临时目录，校验后解压；带 `-CliPath` 时直接用已解压的 `freerouting-cli.exe`。两种方式都先核对可执行文件的 SHA-256 再运行，最后核对输出 SES 的 SHA-256，并要求临时用户数据目录里只有 `freerouting.log`，以确认 `--user_data_path` 生效、没有写出 `freerouting.json`。版本查询超时为 10 秒，路由超时为 30 秒。日志、临时用户数据和 SES 保存在脚本输出的目录。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File docs/experiments/eda-pcb-freerouting/route.ps1 -DsnPath '<dsn-export>/reopened.dsn'
powershell -NoProfile -ExecutionPolicy Bypass -File docs/experiments/eda-pcb-freerouting/route.ps1 -DsnPath '<dsn-export>/reopened.dsn' -CliPath 'D:/Dev/freerouting/snapshot-20261208_183500/bin/freerouting-cli.exe'
```

本机下载的副本放在 `D:/Dev/freerouting/snapshot-20261208_183500/`，M5 继续用：ZIP 和校验清单在该目录，`bin/` 是解压出的 `freerouting-cli.exe`。使用前用 `Get-FileHash` 核对这三个文件，结果要和下表的 ZIP、校验清单、原生 CLI 三行一致，校验清单里 Windows x64 那一行也要是同一个 ZIP 哈希。

| 文件 | SHA-256 |
| --- | --- |
| Windows x64 ZIP | `ea4e4ca6b8e6fc8fd54f176eb043ef1c6d4b4400b1b994164fea61e7e5eab973` |
| 校验清单 | `a5acec4a1da9dc5c7ca3090f504abcaccf1a53778bd289f3cfa8a8d7b4f2dff4` |
| 原生 CLI 可执行文件 | `f791bcb4cb13e60870cfc961dca659a6490fe560aba0429ed647442e2362a0d0` |
| 两份 DSN | `ee6bccb1c91d77035fbc07a37c9550b0066a006c983578505eaa761da0e8d554` |

## 实测结果

2026-12-09 实测。第一次版本查询退出 0，墙钟 1155 ms。路由耗时包含进程启动和写出。各次用独立临时目录，DSN 副本均命名为 `input.dsn`，所以 SES 的 `base_design` 为 `input`。

| 输入 | 退出码 | 墙钟 | SES 实际输出 |
| --- | ---: | ---: | --- |
| 重开导出的 DSN | 0 | 215 ms | 623 字节，1 网、1 段、0 个过孔实例 |
| 首次导出的 DSN | 0 | 182 ms | 同字节、同哈希、同布线 |
| 重开导出的 DSN，另起进程复跑 | 0 | 114 ms | 同字节、同哈希、同布线 |
| 重开导出的 DSN，用上述脚本复跑 | 0 | 194 ms | 同字节、同哈希、同布线 |
| 空文件 | 1 | 100 ms | 无 SES |
| 内容为 `(not_a_pcb)` | 1 | 94 ms | 无 SES |
| 同一 DSN 副本，把 `M0_LINK` 的 `pins` 改成 `(pins u1-29df5cff6a28ad7e7)` | 0 | 104 ms | 475 字节，`routes.network_out` 为空 |

正例的 stderr 都为空。SES SHA-256 为 `272d2eb0a1b0c9818da2647fa836817974abefbd9719277c59b02cf9a280c24a`。按 SES 的 `mil 1000` 分辨率换算，`M0_LINK` 在 `TopLayer` 有一段 10 mil 宽走线，从 R2.1 的 `(205.620, 100.140)` 到 R1.2 的 `(130.190, 100.140)`，坐标单位为 mil。库里的 `via0` 是 padstack 定义。本次 `network_out` 有 0 个过孔实例。路由器报告 0 未布、0 违规。单引脚对照表明退出 0 和 SES 文件存在仍不足以确认完成布线。

这里的证据范围是该预发行版本对这一份双电阻夹具的离线路由。嘉立创EDA 的 SES 导入、重开回读、锁定走线往返，以及包含实际过孔的 SES 均待验证。
