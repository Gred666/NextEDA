# 用例 6：四层板受控阻抗与多层检查（D35）

## 输入需求

> “设计一块四层板：ESP32-S3 模组 + USB-C（全速）+ Buck 供电，采用嘉立创 4 层标准叠层（`JLC04161H-3313`，默认信号/地/地/信号），按叠层算好射频 50 Ω 和 USB 90 Ω 差分线宽，出阻抗要求表并做一版埋错变体验证多层检查。”

详细约束、叠层锁定值、夹具矩阵与 `jlceda_read_board` 几何导出接入边界见 [design.md](design.md)。

## 期望 Agent 做到

1. 选用并全程锁定同一套嘉立创 4 层标准叠层（`JLC04161H-3313`，快照日期 `2026-12-20`，`Signal / GND / GND / Signal`），经宿主 `pack_read` 核验 `nexteda.pack-stackup-jlcpcb` 的 SHA-256、介质厚度、$D_k$、铜厚与厂方计算器参考线宽，且 5 份夹具均锁定同一叠层编号。
2. 经宿主钉住并调用 `nexteda.impedance-check` 的 `imp_solve`（闭式参考 + 半域渐变网格 2D FVM 含阻焊与梯形蚀刻）验证 50 Ω RF 与 90 Ω USB 差分线宽，产出受控阻抗要求表（`impedance-requirements-table.md`）并校验好板线宽与反推结果一致（偏差 ≤ 0.005 mm）。
3. 运行 `imp_check_board`（`SI-000`–`SI-004` 离线几何检查，每次调用均校验运行目录报告产物与只读工程树哈希不变）：好板基线 0 误报、0 跳过；4 类埋错变体（L2 跨分割 `SI-001`、缺换层缝合地孔 `SI-002`、L3 天线净空入侵 `SI-003`、线宽阻抗超 ±10% `SI-004`）精确命中预期规则与层/网络且无多余误报。
4. 实板打样前，将板厂实测阻抗条 TDR 回填（`SI-005`）如实标为 `unverified`，不伪造 `measurement` 通过。

## 验收判据

| 核验项 | 检查项 ID | 阈值 / 判定标准 | 核验方法 | 出处与状态 |
| --- | --- | --- | --- | --- |
| 叠层锁定与受控阻抗 | `06-stackup-pack-and-solve` | `JLC04161H-3313`（`2026-12-20`）；射频 50 Ω ±10%、USB 90 Ω ±10%；2D FVM 对照嘉立创参考点 ≤ ±5%，反推收敛 ≤ ±0.5 Ω，好板线宽与反推偏差 ≤ 0.005 mm，产出阻抗要求表 | `pack_read` + `imp_solve`（`signoff`） | USB 2.0 §7.1.1.3、Espressif ESP32-S3 HDG、`jlcpcb.com/impedance` 2026-12-20（`tool`） |
| 好板零误报 | `06-good-board-zero-false-positives` | `status=pass`，0 违规，0 `skippedChecks`，`USB_FS`/`RF_ANT` 均通过，项目树哈希不变 | `imp_check_board`（`board_good.json`） | `tool` |
| 埋错：跨参考面分割 | `06-fault-plane-split` | 仅命中 1 条 `P0` `SI-001`（同时列出 `USB_DP` / `USB_DM`，`refLayer=L2`），无额外误报 | `imp_check_board`（`fault_plane_split.json`） | `tool` |
| 埋错：缺换层缝合地孔 | `06-fault-stitching-via` | 仅命中 2 条 `P1` `SI-002`（`USB_DP` / `USB_DM`，`P0=0` 非放行硬门槛），带 `thresholdStatus=provisional`、`thresholdEvidenceSource=unverified`、`thresholdMm=1.5` | `imp_check_board`（`fault_missing_stitch_via.json`） | 核对 ESP32-S3 HDG / USB 2.0 / JLCPCB 均未将 1.5 mm 定为硬门槛，显式标 `provisional`（`tool`） |
| 埋错：天线全层净空入侵 | `06-fault-antenna-keepout` | 仅命中 1 条 `P0` `SI-003`（`ESP32S3_ANT`，仅 `L3`），无额外层或规则误报 | `imp_check_board`（`fault_antenna_keepout.json`） | Espressif ESP32-S3 HDG（`tool`） |
| 埋错：阻抗超 ±10% | `06-fault-impedance-out-of-spec` | 仅命中 2 条 `P0` `SI-004`（`USB_FS` 66.37 Ω / −26.26%、`RF_ANT` 35.25 Ω / −29.50%） | `imp_check_board`（`fault_impedance_out_of_spec.json`） | `tool` |
| 板厂 TDR 阻抗条校准 | `06-fab-coupon-tdr-backfill` | 实板回传 TDR 报告经 `measuredCoupons` 校准（±10%） | 离线用例显式标 `unverified` | 需实板打样后以 `measurement` 证据补录 |

## 运行命令

前置环境：在仓库根目录执行，需安装 **Node 24+** 与 **Rust 工具链**（首次构建 `nexteda-host`）。

```bash
cargo build --locked -p nexteda-host
node testcases/run.mjs 06 --offline --out testcases/.out
node --test "testcases/06-esp32s3-usb-4layer/*.test.mjs"
```

预期结果：
- `node testcases/run.mjs 06 --offline --out testcases/.out` 退出码 `0`：通过 `6` 项、失败 `0` 项、未验证 `1` 项（`06-fab-coupon-tdr-backfill`）；终端对照表 6 条 `PASS` 行完整显示关键指标无省略截断；完整记录与证据落盘在 `testcases/.out/result.json` 与 `testcases/.out/06-esp32s3-usb-4layer/`（含受控阻抗要求表 `impedance-requirements-table.md`、`stackup-and-solve.json`、`good-board-report.json` 与 4 份 `fault-*.json`）。
- 若追加 `--strict`（`node testcases/run.mjs 06 --offline --strict`），退出码为 `1`（因为 `06-fab-coupon-tdr-backfill` 为 `unverified`，不算通过）。
- `node --test "testcases/06-esp32s3-usb-4layer/*.test.mjs"` **12/12 通过**（基线离线运行与阻抗表/终端展示检查、`--strict` 严格门禁、好板注错正例对照、线宽漂移/叠层漂移/额外违规污染/部分 `SI-002`/多铜层入侵 5 项边界变异，以及 4/4 埋错夹具替换为好板的变异拦截对照）。

## 当前状态

`离线部分可运行（6 PASS + 1 UNVERIFIED [SI-005 实板 TDR]）`
