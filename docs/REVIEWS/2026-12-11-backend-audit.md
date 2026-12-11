# 后端清点（#155 第 4 项）

基线：2026-12-11 的 `origin/main` `0764c23`。Windows x64、Rust 1.96.0；临时目录和独立 Cargo target 均在 D 盘。只修正文档现状，不改源码、契约、生成物或历史实测记录。

## 文档与待办

| 清点路径 | 主干状态与去向 |
| --- | --- |
| [协议](../协议.md)、[PITFALLS/protocol](../PITFALLS/protocol.md) | 核心在无工程时能应答查询，未接工程绑定、真实报告发布、刷新通知和轮次执行；生成类型不代表运行时已接入。报告传输归 [#152](https://github.com/Gred666/NextEDA/issues/152)，M1 第 ⑥ 步前定，本次不定格式。 |
| [核验引擎](../核验引擎.md)、[PITFALLS/verify](../PITFALLS/verify.md) | 冻结基线用 `Identity.objects` 的字符串 ID 对，代码已区分变好和未变；修正引擎说明，踩坑记录无需改。基线对齐归 [#151](https://github.com/Gred666/NextEDA/issues/151)，先于桌面「新增 / 存量」分组；导入冻结持久化、改动闸门与协议适配未接。#132/#138 仍按各自 PR 审查。 |
| [IR](../工程数据模型IR.md)、[嘉立创 CLI](../嘉立创CLI适配器.md)、[PITFALLS/eda](../PITFALLS/eda.md) | 仅测试夹具 `MemoryEda` 实现 `EdaPort`；M0 `Adapter` 的重开回读不等于 IR 对账。嘉立创真端口接入归 #95，须先于 M1 第 ⑦ 步双适配器同哈希验收（#81 更正、#145）。IR 冻结前的评估归 #142。 |

`crates/` 未找到 `TODO`、`FIXME`、`todo!`、`unimplemented!`。共有 5 个显式忽略项，保留原标记；用 `-- --ignored --list` 核对名称，未把列出当执行。

| 路径与测试 | 原因及复现入口 |
| --- | --- |
| `crates/nexteda-eda/tests/client.rs`：`isolated_project` | 需官方 CLI、半离线；见 [#16](../VERIFICATION.md#嘉立创eda-隔离工程16)。 |
| `crates/nexteda-eda/tests/round_trip.rs`：`schematic_round_trip`；`crates/nexteda-eda/tests/partial.rs`：`partial_batch_is_reconciled_and_not_replayed` | 需官方 CLI 与器件库；见 [#43](../VERIFICATION.md#嘉立创eda-写入与重开回读43)。 |
| `crates/nexteda-eda/src/process.rs`：`process::tests::slow_fixture` | 有意休眠的子进程夹具，默认不单跑；本次 `timeout_is_recorded_as_unknown` 启动它并验证超时日志。 |
| `crates/nexteda-verify/tests/engine.rs`：`benchmark_verification` | 独立的 [release 基准](../VERIFICATION.md#release-基准)，非默认回归。 |

## 本机复验

按 [VERIFICATION.md](../VERIFICATION.md#核心协议3) 用 `cargo run --locked -p nexteda-protocol --bin generate-protocol -- "$out"` 生成到空目录。`git diff --no-index --exit-code` 对 `apps/desktop/src/protocol/generated/` 和 `sidecar/schema/` 两处均无输出、退出 0；`index.ts` 和 `protocol.json` 各自的 SHA-256 也与工作区文件相同。

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --check` | 通过。 |
| `cargo test --locked -p nexteda-protocol --test contract`；`cargo test --locked -p nexteda-protocol --lib eda::tests` | 8 项契约、5 项端口载荷测试通过。 |
| `cargo test --locked -p nexteda-core` | 3 项真实子进程 stdio、1 项版本测试通过。直接回放握手、两条查询、建线程、两条轮次命令，依次返回 v1、`null`、`unavailable/noProject`、`th1`、`-32601`、`-32601`，正常退出且 stderr 为空。 |
| `cargo test --locked -p nexteda-ir` | 21 项通过。 |
| `cargo test --locked -p nexteda-verify --test engine baseline` | 4 项通过，含失败转通过、失败余量改善与已通过余量变大。 |
| `cargo test --locked -p nexteda-eda --lib`；`cargo test --locked -p nexteda-eda --test memory_conformance` | 15 项库测试通过、1 项子进程夹具按标记忽略；7 项内存端口一致性通过。 |

未跑嘉立创实机、真实工程报告、双适配器同哈希、release 性能、桌面窗口、侧车进程或 Linux CI；此次只复验文档涉及的离线路径与 Rust 核心进程，历史实机结果不是本次复测证据。
