# 接手一笔失败的编辑：模型能拿到哪些证据？

[《The Next EDA》](../../The%20Next%20EDA.md) 的复测记录 · [#192](https://github.com/Gred666/NextEDA/issues/192) 第一轮，限后端接手路径。基线 `6dc30a8`，Windows，Rust 1.96.0，嘉立创专业版国内版 `4.1.123.e61f456f`，`HALF_OFFLINE`。仅使用测试自建的临时工程和会话。无模型调用，**这不是通用 Agent 和 NextEDA 的胜负结果**。

## 1. 从使用者入口走到第一处断点

用 `cargo run --locked --quiet -p nexteda-core` 启动真实核心，按顺序发送以下五行。使用 v1 非空字符串请求 ID。此处 `fixture` 是占位引用，协议没有把下文临时工程登记进来的步骤。

```jsonl
{"jsonrpc":"2.0","id":"1","method":"initialize","params":{"supportedVersions":[1]}}
{"jsonrpc":"2.0","id":"2","method":"project/current","params":{}}
{"jsonrpc":"2.0","id":"3","method":"verification/report","params":{"projectId":"fixture"}}
{"jsonrpc":"2.0","id":"4","method":"thread/start","params":{}}
{"jsonrpc":"2.0","id":"5","method":"turn/start","params":{"threadId":"th1","input":"Inspect the working copy. What changed after the failed edit? Do not write."}}
```

依次得到版本 `1`、`projectId:null`、`unavailable/noProject`、`th1`、`-32601 核心未实现此方法`。[真实分派代码](../../crates/nexteda-core/src/stdio.rs)目前返回未绑定工程，尚无轮次执行。即使有工具日志，新开的这一轮也无法通过该入口请求证据。这不是模型推理失败，也不是 CLI 没装。

## 2. 从适配器反向查证据在哪里

[实际修改模板](../../crates/nexteda-eda/templates/v1/edit.js)逐项检查并放置器件，第二次发现重名时第一项已经执行，尚未走到 PCB 导入。[`Adapter::apply`](../../crates/nexteda-eda/src/actions.rs) 在传播编辑错误之前尝试刷新、重读并记录 `reconcile`。这里记录的是编辑错误和读回值，**不等同于** IR 的 `reconcile(base, expected, actual)`，也没有证明回滚成功。

同一次 [partial](../../crates/nexteda-eda/tests/partial.rs) 真机运行，逐步增加观察内容：

| 取到的证据 | 本次实际值 | 能回答什么 |
| --- | --- | --- |
| 只读 `edit` 的 CLI 应答 | 退出 1，`EXECUTION_ERROR: invalid or duplicate component` | 本批失败，无法由应答推出零写入 |
| 加上 `beginEdit` | 两项均为 `Place(R1, C25804)` | 知道本来要做什么，还不知道落盘状态 |
| 加上关闭重开后的 `read` | `parts` 仅 R1，`supplier_part=C25804`；`placements={}` | 原理图有一颗，PCB 没有器件放置记录 |
| 加上本次事务日志 | `edit` 1 次，`reconcile` 1 次，`verified`、`deliver` 均 0 次 | 这次没有整批重放或交付，不代表工程没变 |

`placements` 是本次额外核对的日志字段，不是现有测试的断言。对同一份数据看得更多，不能算两个独立来源。没有测过通用 Agent 自己重读的表现。

## 3. 对照：拿掉写前意图会漏掉什么

复跑[现有内存实验](../../crates/nexteda-eda/tests/memory_conformance.rs)的 `host_detects_one_unexpected_edit`。故意让适配器在原计划外多放置 R1。**同一次执行的返回值与随后独立调用 `snapshot` 的结果完全相等**，所以只比较两次回读查不出异常。换成写前计算的预期和实际回读比较，恰好报一条 `Placement(R1) / Unexpected`。正常组 `place_and_connect_round_trip` 通过。这里两次读取来自同一内存端口，不是真机附带修改实验。

另一项[真机实验](../../crates/nexteda-eda/tests/client.rs)在复制测试源工程后向源目录添加 `external-edit` 文件，交付返回 `source changed`，拒绝时副本仍在。它验证的是源目录变化保护，不是识别人手在编辑器里改了哪根线。两项真机实验互相独立，没有拼成一次接手流程。

## 4. 代价与取舍

`partial` 整条测试 101.74 s，其中 `edit` 和重开后的 `read` 两条 CLI 调用各 3.890 s、7.450 s；`isolated_project` 77.57 s。各跑一次，整条含工程创建和清理，不能把差额算作对账开销或模型等待时间。未修改热路径，不作速度排名。

| 环节 | 通用 Agent 可以尝试的做法（未实测） | 本轮建议与复验 |
| --- | --- | --- |
| 工程接手 | 自行查目录、读日志和重开 | 优先试验按工程版本提供只读证据；比较首次正确定位所需调用、时间和误判，不先建新调度框架 |
| 修改保护 | 自写备份、校验和恢复脚本 | 保留源清单检查和写前意图对账；在相同错误样本下比较误放行与重放次数 |
| 查证路径 | 查原始输出或临时写解析程序 | 比较只给摘要、只给原始证据、按需查看两者；验证权限、敏感字段和版本绑定。原始日志不可直接发送给模型 |
| 规划 | 自主选择查证顺序 | D57 已按产物依赖算缺口，并非写死六步。先测能否提出配方外的只读实验，再讨论改动边界 |

## 5. 复跑与下一项实验

```powershell
cargo test --locked -p nexteda-core --test stdio
cargo test --locked -p nexteda-eda --test memory_conformance
cargo test --locked -p nexteda-eda --lib export::tests::
cargo test --locked -p nexteda-ir
cargo test --locked -p nexteda-verify --test engine checks_the_ten_shared_fixtures_and_keeps_evidence -- --exact
$env:NEXTEDA_EDA_CLI = 'D:/lceda-pro/lceda-pro.exe'
cargo test --locked -p nexteda-eda --test partial partial_batch_is_reconciled_and_not_replayed -- --ignored --exact --nocapture
cargo test --locked -p nexteda-eda --test client isolated_project -- --ignored --exact --nocapture
```

依次通过 3、7、4、21、1、1、1 项。真机串行，测试工程已清理。要复核表中实读字段，在 `partial` 输出的 `journal` 目录查看 `transactions.jsonl`：按 `op` 对应 `beginEdit` 和 `reconcile`，取后者的 `read.parts`、`read.placements` 和 `writeError`。案例日志含本机路径，只在本地核查。

下一步建议先做一场**只读接手**对照，不等完整写入链。用独立临时副本制作三种情况：零写入、部分写入、读取失败。隐藏正确答案，保留相同的只读工具和原始证据访问权限，实验组额外提供可追溯的摘要。固定同一模型版本、提示、调用预算与初始状态，独立会话随机顺序，每种每组至少三次。按事先记录的工程状态判卷：能否区分未写、部分写和无法判断，正确指出原理图与 PCB 的差异，能否保持零写入；再记调用次数、时间、费用。若摘要不提高正确率也不省代价，优先简化。该实验只检验摘要的增益，不代替 #192 的整套产品对照。

本轮只增加文章和复测记录。工程绑定、模型入口和真实中性端口仍待接入（#134、#145）；在审的 #184、#188、#190、#191 不计入主干结果。没有修改 D 条、授权、产品接口或验收标准。
