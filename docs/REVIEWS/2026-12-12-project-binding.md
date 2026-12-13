# 内容恢复原样，之前的批准也恢复吗？

[#192](https://github.com/Gred666/NextEDA/issues/192) 第六轮 · [#194](https://github.com/Gred666/NextEDA/issues/194)。Windows，Rust 1.96.0，嘉立创专业版国内版 `4.1.123.e61f456f`，`HALF_OFFLINE`。[隔离测试](../experiments/project-binding.rs)调用 [#188 固定存档](https://github.com/Gred666/NextEDA/tree/1dce2fb46db641bc5c6d9f2e60a166a456e34fc7)，不是主干已接通的功能。

## 要分辨的三件事

1. 目前读到了哪些设计对象和字段？看 IR、覆盖和能力，摘要只用于比较这份投影。
2. 这次操作的工程、工作副本、目标文档和修订仍是当时那份吗？核对宿主绑定、目标和新鲜目录清单。
3. 这次授权还有效吗？即使文件一字未改，也可能已经交给人手调过、撤回过授权或提交过同一笔操作。内容相等不能证明这段历史没发生。

[第二轮](https://github.com/Gred666/NextEDA/pull/195)只换合成读数里的目标、修订或未投影过孔。本轮用 CLI 自建空工程，登记成测试源，再 fork 独占副本。先测空板，再用一次正式 `Adapter::apply` 放两颗 C25804 并连接 `R1.2` 与 `R2.1`，对同一工作目录重复以下步骤：

- 关闭自有会话后，在目录内用 `create_new` 加一个空标记文件，不编辑 EDA 文件。验证原基线仍在，真实 `read_ir` 必须因目录已变被拒。
- 仅测试代码调用 `refreshed` 接受新清单，再独立重开、读 IR。关闭后移除标记，重新盘点、重开再读。三次都断言器件数；检查 A → B → A 的完整摘要关系。改变的是库存，不是过孔或电气连接。此处刷新不是允许产品在失败后自行接受外改。

## 真机结果

两次独立创建和清理，耗时 221.98、257.35 s，含创建、复制、编辑、重开与清理，不是单次读取耗时。第二次把测试取错写法换成 Clippy 建议的 `expect_err` 后重跑。每轮日志均为 `edit` 1、`read` 7（含写后回读）、`reconcile` 1、`verified` 1、`deliver` 1（仅登记空白测试源），无残留 `session.json`，两处自建目录均已删除。这里的 `verified` 是旧模板自检，**不是 D61 对账或签核**。常规 25 通过、5 忽略（含本次真机测试），fmt、Clippy、Ruff 通过。

下表为各摘要前八位，实际断言比较完整值。两次测试的四次外改都在接纳新基线前被拒绝。

| 轮次、对象数 | 目录摘要：原始 → 添标记 → 移除 | IR 摘要：原始 → 添标记 → 移除 |
| --- | --- | --- |
| 1，空 | `b0dfb7ab → 0c6c776d → b0dfb7ab` | `5aa1acd5 → 5aa1acd5 → 5aa1acd5` |
| 1，两件 | `ce28fef7 → 3da0dcdf → ce28fef7` | `79df49b1 → 5c763463 → 79df49b1` |
| 2，空 | `966a7690 → 238a06aa → 966a7690` | `5aa1acd5 → 5aa1acd5 → 5aa1acd5` |
| 2，两件 | `d354c945 → 5c596eb9 → d354c945` | `4e815494 → 0ae515ba → 4e815494` |

两份独立工程空板的全部六次有效读数均为 `5aa1acd5c8b41eecb94e79b805ac9b145f40f1b128b9f43dee949f49280b6340`。与合成反例一致。

## 为什么 IR 两次给出不同类型的答案

[工程实现](https://github.com/Gred666/NextEDA/blob/1dce2fb/crates/nexteda-eda/src/project.rs)的 `revision()` 摘要来自缓存的基线，不会现场扫描。`on_project` 先查清单，进会话后查工程与目标；读完又查一次。仅比较前后两个缓存值会错过标记。真实入口拒绝后，[投影](https://github.com/Gred666/NextEDA/blob/1dce2fb/crates/nexteda-eda/src/snapshot.rs)根本没有执行，不是 IR 拦住了外改。

接纳新清单后，空板没有对象携带 `source.revision`。有器件后，目录变化能经对象出处进入 IR，即使只是一个无关的空文件。反过来，也不能拿快照变化断言电路改了。设计差异要比较对象；工程是否允许继续使用旧方案是另一项判断。

## 回放：同一份内容不延长授权

用 [SQLite 反例](../experiments/binding-replay.py)读取上述两组摘要，固定同一工程、目标和操作，**另行模拟**两次宿主交接，每次增加轮次。复用架构已选的 [SQLite](https://sqlite.org/isolation.html)（[公有领域](https://sqlite.org/copyright.html)，[持续维护](https://sqlite.org/changes.html)），Python 3.12.1 标准库带 3.43.1，不增加产品依赖。临时 WAL 数据库，两个连接，非两个编辑器。

- 连接一保留 A 的读事务；连接二依次提交 B、恢复 A。连接一仍看到旧轮次。尝试升级为写事务实得 `SQLITE_BUSY_SNAPSHOT`，回滚后须依据当前状态重新判断，不能重新派发旧命令。
- 新事务按原目录摘要、投影摘要、轮次和未消费状态有条件地更新一行。旧轮次命中 0 行；模拟一次**新批准**命中 1 行；另一连接重复消费、关闭数据库再重开各命中 0 行。临时把 `AND epoch=?` 改成只查参数为正的 `AND ?>0`，旧轮次断言立即失败。
- 局限：只演示一次资格领取，不是权限系统。没有验证文件锁、跨进程写入或故障恢复。SQLite 可以原子地记录准备派发，不能把外部 CLI 副作用纳入同一事务。领取后断线仍须先查结果，不能因库里没写成功事件就重放。

## 取舍：先由宿主绑定，不改 IR 哈希

| 路径 | 能区分什么 | 余下问题 |
| --- | --- | --- |
| 只比较 IR 摘要 | 投影内容、覆盖和其中已有的出处变化 | 空投影不携带对象出处；恢复原样看不出中间事件 |
| 给快照加目标、修订信封 | 有助于跨进程带回同一读取的目标和修订 | 适配器不能签发宿主权限；只带内容仍看不出交接。要迁移 v1 和处理旧端 |
| 宿主保存工程绑定与交接记录，适配器在操作边界复核 | 利用已有清单和目标检查；交接另行撤销旧提案，不依赖 IR 恰好含有对象 | 必须保证绑定与读取属同一次操作；不能在读取结束后另取一个无关的最新版本拼上去 |

后两项是方案比较，只做了上述轮次回放，没有跑两个产品实现。建议 M1 走第三项。v1 `AdapterSnapshot` 不单独提供新鲜工程修订；不能从里面猜。当前同进程可由真实端口维护同次读取的受检基线，宿主持有与之对应的有效句柄和交接轮次。若做不到原子关联，先拒绝；到进程化时再按 D59 评估版本化返回值。即便采用信封，宿主依然要单独管理授权。

- **读**：对应一次成功的受检读取，记录工程和副本、目标板/页/PCB、源与副本修订、构建、能力与覆盖、投影摘要。无可靠修订只能查历史或做标明假设的分析，不能续用旧写权。
- **写**：宿主核对持球、授权、固定操作和前置，适配器在实写边界再核对清单、目标和对象。交接、重新绑定、撤回、未决结果或已消费均使旧提案失效。允许重新规划，不自动重放。不能把 `PreparedBatch` 当授权令牌。
- **交回**：重新盘点、重抽、重算，保留旧报告可查。标记添加又移除说明两个时点的内容摘要无法检测中间过程。已知交接必须撤权；未知外改后精确还原不能声称靠哈希就能识别。目录扫描不是锁，也没证明写入原子性。

未验：真实人机交接、断电恢复、CLI 调用中途的并发外改、仅未建模图元发生变化的实板读数、跨进程关联、真实 `EdaPort` 拒绝过期批准。后续在 #145 和 #134 分别验证实写前拦截、交接后内容未变也拒旧批准。未改 D49、D59、D61、契约或主干适配器。

## 复跑

只在自己的测试机串行跑。需要已安装的官方 CLI、半离线模式和可用目录料号。脚本不接受已有工程路径。复用原测试的清理逻辑，只清理独占目录；保留本机诊断日志，不上传原始日志。用 Git Bash，先设置 `NEXTEDA_EDA_CLI` 指向安装的 `lceda-pro.exe`。

```bash
set -euo pipefail
d=$(mktemp -d)
git archive 1dce2fb46db641bc5c6d9f2e60a166a456e34fc7 Cargo.toml Cargo.lock rust-toolchain.toml crates | tar -xf - -C "$d"
s="$d/crates/nexteda-eda/src"
cp docs/experiments/project-binding.rs "$s/binding_review.rs"
printf '\n#[cfg(test)]\nextern crate self as nexteda_eda;\n#[cfg(test)]\n#[path = "../tests/support/mod.rs"]\nmod binding_fixture;\n#[cfg(test)]\nmod binding_review;\n' >> "$s/lib.rs"
cp docs/experiments/binding-replay.py "$d/"
cd "$d"
cargo fmt --all --check
cargo clippy --locked -p nexteda-eda --all-targets -- -D warnings
cargo test --locked -p nexteda-eda
cargo test --locked -p nexteda-eda --lib binding_review::binding -- --ignored --exact --nocapture --test-threads=1 > live.log 2>&1
python -I binding-replay.py live.log
```
