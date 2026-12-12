# 两块板，同一句报错

[《The Next EDA》第一篇](https://github.com/Gred666/NextEDA/pull/193)留下一颗 R1。原理图上有它，PCB 上没有。我们这次把问题倒过来：如果原理图没有 R1，PCB 上反倒有它，接手的人能分辨吗？

把两份读数分别交给同一个转换器，得到两句一模一样的话：

> schematic and PCB designators disagree

它说得对。假如有人问能不能把这两张图当成一份一致的设计，两个回答都该是「不能」。可是下一位工程师问的是「R1 在哪边」。恰恰在最需要查看两边差异的时候，我们递给他的那张纸上只写了「不一致」。

这次实验改变了我们衡量一个接口的方式：**它既要能拒绝一份不可靠的结论，也要给下一步调查留下线索。** 没必要为了方便排错，勉强拼出一份看似完整的工程；也没必要把整本日志扔给模型。这个问题只需要读两个位置。至于该往哪边改，还要先看设计意图。

## 1. 这次到底验了哪一段

[#192](https://github.com/Gred666/NextEDA/issues/192) 第二轮。主干 `6dc30a8` 没有嘉立创 IR 转换器。临时导出 [#188 固定版本](https://github.com/Gred666/NextEDA/blob/1dce2fb46db641bc5c6d9f2e60a166a456e34fc7/crates/nexteda-eda/src/snapshot.rs)，直接调用私有 `project_ir`，成功结果再经 `AdapterSnapshot` JSON 往返。没有改在审分支，也没有重写一份转换器。这里比较的是信息能否区分两种状态，不是模型能力、真实工具调用次数或界面体验。

两份基础输入来自 #188 在国内版 `4.1.123.e61f456f`、半离线、自有临时工程的历史记录。重复 R1 失败后一次 `read`、双电阻正常写入后四次 `read`，分别与各自 `reconcile.read` 相等。本地另用原始读数回放；替换符号、引脚前缀、导线和封装 ID 后，逐字段比较与[公开样例](../experiments/eda-handoff.rs)相等。两份样例的别名各自独立，不据此跨项目配对。目标和修订使用实验值，不提交真实路径、脚本或日志。下文反向失配、空读数、缺字段、折线和过孔均为**合成对照**，未重新操作客户端。

## 2. 拒绝理由能否告诉人下一步查哪里

在同一份输入上对照 `project_ir` 的输出与直接查 `parts`、`placements` 两张表中是否有键 `R1`。后者只描述本次采集到的键，不是授权，不证明整板覆盖，不推断修改历史。

| 输入 | 严格投影 | 两个位置的观察（原理图，PCB） |
| --- | --- | --- |
| 正常双电阻 | 得到 2 件、4 脚、1 网、2 放置 | 有，有 |
| 两表均空 | 可投影 | 无，无 |
| 重复放件后只剩原理图 R1 | 拒绝：两端位号不一致 | 有，无 |
| 只保留 PCB 上 R1 | 同一条拒绝 | 无，有 |
| 缺 `placements` / 整份读数不可用 | 均拒绝 | 两者都不能给出完整的一对值 |

**不能从「两表均空」推断「没写过」**。判定零写入还需要可信的写前状态和动作记录。`null` 只模拟没有读数，并非一次真的读超时。现有 [M0 日志](../../crates/nexteda-eda/src/actions.rs)可以单独保存读数；损失发生在调用者只拿到投影结果或错误时。D61 规定模型按需看视图，未规定诊断只能看一句报错，没理由先推翻 D61。

## 3. 接得一样，画得一样吗

只改原理图导线的 `line`：`(240,200) → (280,200)` 变成经 `(240,230)`、`(280,230)` 的折线。保持端点、网表和出处参数不变，原读数摘要改变，IR 逐字段相等。再把修订改成另一个值，双电阻快照摘要就变了。**知道文件变过，仍然画不出它怎么绕的。** 固定修订只是隔离变量，不模拟真实保存；这里不是 PCB 走线实验。D61 有意不把原理图呈现层塞进 IR。问网络成员用 IR，问折线是否绕过某个符号要能追到同版原图几何。

## 4. 连「哪块板」也可能答不出来

只改目标 PCB 标识，或只改传入的修订值：双电阻的两次对照都能区分，空读数的两次对照都得到相等的 IR。最后给空读数加一个过孔并换修订，读数不同，投影仍相等，`vias.all()` 明确返回 `BlockAbsent(Vias)`。三种空投影对照的共同快照为 `5aa1acd5c8b41eecb94e79b805ac9b145f40f1b128b9f43dee949f49280b6340`。

原因是 `project_ir` 把目标和修订放在对象出处里。没有已建模对象就没有这些出处，过孔又是未建模块。**不是 SHA-256 碰撞**，也不等于能绕过写入保护。#188 的 `Project::check` 另核目录清单；[#191](https://github.com/Gred666/NextEDA/blob/7ad0ca27d5acfb0e5c407da258c22dddf79abb4c/crates/nexteda-core/src/eda.rs) 还绑定适配器和句柄。两者未生产接通，没测实际跨工程派发。已开 [#194](https://github.com/Gred666/NextEDA/issues/194) 跟踪：接手时单独核对工程、目标、修订，不能拿投影摘要代替全部身份。

## 5. 给环境留什么，给模型看什么

- **保留**严格投影和覆盖检查。不能为生成诊断而给 PCB 补一颗不存在的器件，也不能从缺块批准交付。
- **先试最小的只读查询**：在同一授权范围内，按一次采集和对象取两端的观察，能区分未读取与已读未见。允许模型决定先查哪边。查询失败时仍能追到局部证据，不开放工程写权限、整本日志或任意路径。
- **先不扩充所有 IR 字段**。D52 的中性对象和 D61 的领域视图仍有价值。专业问题若需要原图，先比较按需查看原始片段和扩充核心模型的代价。D49 用户持球时不得为此另开工程会话。
- **不要只按摘要大小推算效率**：上述正常样例紧凑 JSON 为 1,183 B，IR 为 3,683 B，后者还带出处、身份和覆盖。这不是发给模型的工具视图，不能据此断定 token、速度或成本优劣。下一轮只读实验应把反向失配也加入盲测，测错判、请求次数、字节和耗时。通用 Agent 也能自己查两张表，环境是否有净增益仍待同模型对照。

## 复跑

仓库根目录，Git Bash，Rust 1.96.0。先核对下方固定提交，再取到新临时目录，不共用工作区 `target`。若本地缺提交，先 `git fetch origin 1dce2fb46db641bc5c6d9f2e60a166a456e34fc7`；缺锁定依赖时在临时目录先 `cargo fetch --locked`。本实验仅使用该提交已有的 Rust、Serde、Cargo 测试和 Git 导出，无新产品依赖。

```bash
set -euo pipefail
sha=1dce2fb46db641bc5c6d9f2e60a166a456e34fc7
tmp=$(mktemp -d)
git archive "$sha" Cargo.toml Cargo.lock rust-toolchain.toml crates | tar -xf - -C "$tmp"
src="$tmp/crates/nexteda-eda/src"
mkdir -p "$src/snapshot"
cp docs/experiments/eda-handoff.rs "$src/snapshot/handoff.rs"
printf '\n#[cfg(test)]\nmod handoff;\n' >> "$src/snapshot.rs"
cd "$tmp"
cargo fmt --all --check
cargo test --locked --offline -p nexteda-eda --lib snapshot:: -- --nocapture --test-threads=1
cargo clippy --locked --offline -p nexteda-eda --all-targets -- -D warnings
cargo test --locked --offline -p nexteda-eda
```

Windows 实测：`snapshot::` 原 3 项与对照 3 项通过；适配器全包 28 通过、4 忽略（含上述 6 项，不重复计数），fmt、Clippy 通过。公开复跑只需去标识样例，不需要历史事务日志。
