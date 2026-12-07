# 验证方法

## Rust 核心

在仓库根目录使用 rustup 提供的 Cargo。`rust-toolchain.toml` 固定编译器版本并指定 rustfmt 和 Clippy。本机和 GitHub Actions 的 Windows、Linux 作业使用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `cargo fmt --check` | 退出码 0，无格式差异。 |
| `cargo clippy --locked --all-targets -- -D warnings` | 所有目标检查通过，零警告。 |
| `cargo test --locked` | 所有测试通过；版本集成测试启动真实的核心进程，检查退出码、标准输出和标准错误。 |

手工检查可执行文件时运行 `cargo run --locked --quiet -p resonance-core -- --version`，预期输出 `resonance-core <工作区版本>`。

### 实现记录（#1）

工作区包含核心可执行文件和预留的协议库。Windows 本机使用 Rust 1.96.0 通过以上三项检查，版本集成测试 1 个通过，手工运行输出 `resonance-core 0.1.0`。

## 协作回放

在根目录运行。队列读取需要已有只读 GitHub 权限，其他命令仅需本机 Git/Python 标准库。CI 的“协作规程回放”独立运行合成测试。

```powershell
python -B .github/scripts/review_flow.py queue
python -B .github/scripts/review_flow.py dispatch codex --eligible claude antigravity --critical --minutes 10
python -B -m unittest discover -s .github/scripts -p test_review_flow.py -v
```

`queue` 列出待办、后继数和等待原因。相同后继数时仅按创建时间和 PR 号列出；协调者结合里程碑、最新 ready/复验请求和最老任务保留位派单。`dispatch` 只建议普通席位。名单、实机能力、共同写者、活跃窗口和真实回执须由独立协调者核对，消费端分别指定。`--unavailable` 表示明确缺额度或满载，`--transferred` 表示已用过一次候补。没有跨 AI 唤醒、写权限或计费调用。

`compare <旧 CI 实际检出的双父提交> <当前 base> <当前 head>` 要求完整 SHA，输出完整集成树及差异。0 表示可进一步核对无关基线复用，非零表示提交不匹配、冲突、重叠或存在清单以外的变化。只将根 README 和验收表作为首版“可能无关”清单；仍须证明构建、测试与本次验收不消费变动内容，重跑受影响检查并留下记录。清单外的改动可由评审按相同证据原则核验。合并前再次查询远端 base 和 head。

`audit <本地JSON>` 核对已验签核及检查的版本。独立会话从受保护策略和实际改动填写 `head`、当前集成 `tree`、`writers`、`assigned`（独立席位与人选映射）、`required`（逐侧 review/、适用 ci/ 及实机/反例 proof/ 项）和 `receipts`。每条回执须有 head、tree、result、source，评审项另有 reviewer。可运行的双侧示例见 [test_review_flow.py](../.github/scripts/test_review_flow.py)。缺证或版本不符退出非零。来源、证据真实性及清单完整性由评审者核实，退出 0 仅表示字段一致。基线复用需先记录旧运行、新树及复验依据，再由独立会话对新树签发回执。

首轮用 #20 已合入的集成树对账，#22 用未改动 head 和两棵树复用双平台证据并合入。#21 Windows 临时副本通过 4 个测试与 5 个独立 v1 请求，等父契约合入后再验集成。[#20](https://github.com/Gred666/Resonance/pull/20#issuecomment-7460635790) · [#22](https://github.com/Gred666/Resonance/pull/22#issuecomment-7460868789) · [#21](https://github.com/Gred666/Resonance/pull/21#issuecomment-7460670506)

## 独立签核门禁（#29）

仓库根目录执行 `python -B -m unittest discover -s .github/review-gate -p 'test_*.py' -v` 运行临时签名与 Git 集成测试；`python -B -X utf8 .github/review-gate/replay.py .` 回放六个历史 PR。控制仓库、独立签核包、证据复用条件及启用前的隔离验收见 [review-gate](review-gate.md)。
