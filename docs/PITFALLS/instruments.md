# 仪器驱动（SCPI / 示波器 / 台式仪器）

每一条末尾写「守它的测试」，没有的写「没有测试守」和原因；`docs/PITFALLS/check.mjs` 在 CI 里核对。

## Rigol 与 Keysight 的 `yorigin` 单位不同，混用公式会偏差数十伏（#516）

同为 `:WAVeform:PREamble?` 十段 CSV，两家厂商对 `yorigin` 的单位定义相反：

- **Rigol（DS1000Z 手册 p. 2-221、2-223；DHO800/DHO900 手册 p. 404、411）**：`yorigin` 与 `yreference` 均为 **ADC 计数（整数）**，换算公式为 `V = (raw - yorigin - yreference) * yincrement`。
- **Keysight InfiniiVision**：`yorigin` 单位为 **伏特**，换算公式为 `V = (raw - yreference) * yincrement + yorigin`。

如果在 Rigol 上误套 Keysight 公式（或反过来），当通道有垂直偏置时结果会直接偏出数十伏。做法：档案里显式声明 `waveform.scaling`（当前实现 `"rigol"`），换算按档案选择公式，禁止凭空套用通用公式。

守它的测试：`plugins/dev-scpi/src/scope.rs` 的 `rigol_scaling_subtracts_both_yorigin_and_yreference_in_counts`

## Rigol `RAW` 深存储波形必须先停机，且须按批次上限分块读取（#516）

依据官方手册（DS1000Z p. 2-218–2-221、DHO800/DHO900 p. 404–408）及 `libsigrok`（`rigol-ds/protocol.c`）与 EEVblog 社区实测记录：

- `:WAVeform:MODE RAW` 读取内存波形只能在 `STOP` 状态执行；驱动先发 `:SINGle`，轮询 `:TRIGger:STATus?` 直至返回 `STOP` 后再读波形，绝不在运行态直接读 `RAW`（DS1000Z 慢时基运行态还会返回短块）。
- DS1000Z 每次 `:WAVeform:DATA?` 有明确上限：`BYTE` 最多 250,000 点、`WORD` 最多 125,000 点、`ASCii` 最多 15,625 点。总点数超过上限时必须通过 1 起始、闭区间的 `:WAVeform:STARt` / `:WAVeform:STOP` 分批拼接。

守它的测试：`plugins/dev-scpi/tests/scope_sim.rs` 的 `captures_130k_word_points_in_multiple_batches_without_trailing_newline`；`plugins/dev-scpi/tests/scope_sim.rs` 的 `four_error_modes_return_distinct_structured_errors`

## IEEE 488.2 二进制块末尾的 `\n` 在不同固件间可能存在也可能省略（#516）

`:WAVeform:DATA?` 返回 `#<N><byte_len><payload>`（`<byte_len>` 是**字节数**而非点数，`WORD` 下为点数的 2 倍）。部分 Rigol 固件在 `<payload>` 后附加 `\n`（或 `\r\n`），另一些版本不附换行：

- 若完全不吃末尾换行，有换行的机型会把残留的 `\n` 留在 TCP 读缓冲里，导致紧接着的 `:SYSTem:ERRor?` 读到空行并误报坏帧；
- 若按 3 秒长超时阻塞等待换行，省去换行的机型每批次都要白等 3 秒。

做法（`plugins/dev-scpi/src/link.rs`）：精确读满 `<byte_len>` 字节后，先看已经收到、还没用的字节；一个都没有时只等 50 ms，且只消费队首的 `\r`/`\n`（最多 2 字节），绝不误吞后续应答。

守它的测试：`plugins/dev-scpi/tests/link.rs` 的 `query_block_handles_optional_trailing_newline_and_preserves_next_query`

## 示波器探头衰减比须先于垂直档位和触发电平下发（#516）

DS1000Z（p. 2-14、2-163）与 DHO800/DHO900（p. 75–76、306）手册均注明：`:CHANnel<n>:SCALe` 与 `:TRIGger:EDGe:LEVel` 的合法范围依赖当前 `:CHANnel<n>:PROBe` 探头比（例如 1X 与 10X 差 10 倍，触发电平范围分别为 `±5 * Vscale - Offset` 与 `±4.5 * Vscale - Offset`）。驱动必须在参数校验阶段就乘上探头比校验，下发命令时也必须先发 `:PROBe` 再发 `:SCALe` / `:OFFSet` / `:TRIGger:*:LEVel`。

守它的测试：`plugins/dev-scpi/tests/scope_sim.rs` 的 `captures_over_10k_points_scales_accurately_preserves_peaks_and_hashes_raw_file`；`plugins/dev-scpi/tests/scope_sim.rs` 的 `identify_is_read_only_and_invalid_capture_requests_send_no_writes`

## 示波器自动测量在无边沿或平直信号上返回 `9.9e37`（#516）

电源纹波采集时常同时请求 `vpp_V`、`vavg_V` 与 `rise_time_s` / `frequency_Hz`；对平直直流轨，示波器无法算出频率或上升时间，会返回 SCPI 过载哨兵 `9.9e37`。不能因此把整次已采完的波形当失败丢弃：单条自动测量返回 `>= 9.9e37` 时标为 `status: "out_of_range", value: null`，其余有效测量和波形原样返回。

守它的测试：`plugins/dev-scpi/tests/scope_sim.rs` 的 `captures_over_10k_points_scales_accurately_preserves_peaks_and_hashes_raw_file`

## Siglent 老一代与新一代示波器的波形协议不兼容（#516）

调研 `libsigrok`（`siglent-sds/protocol.c`）记录：老一代 Siglent SDS1000X-E / SDS2000X（TCP 5025）沿用 LeCroy 风格命令（`C1:VDIV?`、`C1:OFST?`、`C1:WF? DAT2`），数据头带 `DAT2,#9...` 前缀且样本为**有符号 `int8`**（`V = (int8 / 25.0) * vdiv - offset`）；新一代 SDS800X HD / SDS2000X HD 才转向标准 `:WAVeform:*`。后续补 Siglent 档案时不能按同一套命令或同一套无符号解码处理。

没有测试守：还没有 Siglent 档案，没有可跑的代码。

## 削顶的波形看起来很稳（2026-12-26，#516）

- 超出 ADC 量程的信号读出来是最边上的那个码值，一条平线，`stable` 会判成稳定。按原始码值数打到尽头的点（`clippedSamples`），有就报警并判不稳定。

  守它的测试：`plugins/dev-scpi/tests/scope_sim.rs` 的 `a_waveform_at_a_converter_rail_is_marked_clipped_and_not_stable`
- 尽头按 `yreference` 是中间码推（码值 0，和不小于 2×yreference−1），只在模拟器上验过；真机的 12 位 WORD 是否右对齐**未验证**。

  没有测试守：要接真示波器才能看到 12 位码值怎么对齐。

## 等回答等到一半，调用已经结束了，仪器还占着（2026-12-30，#579）

很多台式仪器只收一个网口连接。替插件连仪器的程序如果卡在「等 3 秒回答」里，上一次调用结束后它还占着连接，下一次——可能正是要关输出——就连不上。做法：等待切成 50 ms 一段，输入一关就挂断；关输出时先停掉同一个插件正在读的数。

守它的测试：`crates/device/tests/device.rs` 的 `it_hangs_up_at_once_when_the_call_is_over`；`crates/host/tests/scpi_stdio.rs` 的 `switching_off_does_not_wait_for_a_reading`

## 改输出改到一半被取消，打开的输出没人关（2026-12-30，#579）

驱动发现不对时会把自己刚打开的通道关掉。连接归一次调用所有，用户点了停止、调用跟着取消的话，这一步就发不出去了。做法：同意过的改动不再听取消，做完为止，审计里照常记结果。

守它的测试：`crates/host/tests/scpi_stdio.rs` 的 `a_change_that_was_approved_runs_to_its_end_when_the_call_is_cancelled`
