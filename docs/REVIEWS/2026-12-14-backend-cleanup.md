# 后端清理清单：哪些能力值得保留，删掉会失去什么

2026-12-14 · 基线 `9b7048a`（[#215](https://github.com/Gred666/NextEDA/pull/215)）· [旧排期整理](https://github.com/Gred666/NextEDA/issues/214#issuecomment-7677244786)

**这是盘点，不是删除授权。** [Antigravity 原稿](https://github.com/Gred666/NextEDA/blob/1d3dbfc36b451479397ce89e67eab9619a073b4f/docs/REVIEWS/2026-12-14-backend-cleanup.md)建议重点保留 CLI、工程隔离、操作记录和 stdio，撤掉四个 crate、部分契约、限制和实验。审查发现其中一些被认为重复的检查能抓住不同的错误。下面把可精简的部分和必须先解决的依赖分开列。没有改代码、契约、验收或 D 条，也不提出替代架构。

[产品目标](../../AGENTS.md)来自真实硬件交付。七轮硬件研究的第六、七轮分别讨论 Corne 工程接手和团队替用户承担的工作，不是仓库的 [#192 架构复审](https://github.com/Gred666/NextEDA/issues/192)。下文用的是仓库自己的试验和当前源码；不把历史 CLI 结果当成本次真机复测，也不把测试覆盖当成产品已交付。

## 一、七个 crate 和直接消费者

`crates/` 共 82 个跟踪文件，16,232 个 LF，含清单、样例、测试和静态基线。下列依赖数含自身，分包统计不可相加。没有其他工作区 crate 依赖不表示没有用户、CI 或跨语言契约。

| `nexteda-` 后缀 | 文件 / LF | 普通依赖树去重 | 本仓库直接消费者及保留价值 |
| --- | ---: | ---: | --- |
| `core` | 11 / 1,280 | 39 | 桌面真进程测试构建二进制；库的批次接口另有故障测试 |
| `eda` | 28 / 6,659 | 60 | 独立库，CLI 实测入口；`core` 不直接链接它 |
| `protocol` | 12 / 2,194 | 37 | `core`、`eda`、`eda-port`、`eda-testkit`；另生成桌面 TS 和侧车 Schema |
| `ir` | 11 / 2,782 | 20 | `core`、`eda`、`eda-port`、`eda-testkit`、`protocol`。不再扩建全局投影不等于能立即删库 |
| `eda-port` | 2 / 48 | 38 | `core`、`eda`、`eda-testkit`。可研究收窄，先查类型、重导出和测试 |
| `eda-testkit` | 2 / 241 | 41 | `core`、`eda` 仅开发依赖；删它不能给这两者的普通依赖树减重 |
| `verify` | 16 / 3,028 | 74 | 无其他工作区 crate 依赖；规则包契约、CI 和回归仍使用，未接真实工程 |

复核：Windows、Rust 1.96.0。`git ls-files crates`，逐文件读取 Git blob 数 LF。`cargo metadata --locked --offline --no-deps --format-version 1` 区分普通和开发依赖。对每个包运行 `cargo tree --locked --offline -e normal --prefix none --format "{p}" -p <包>`，去掉行尾 ` (*)` 再按整行去重。`jsonschema` 子树 66 项，和另外六个工作区包普通依赖树的并集重叠 21 项；差集 45 项。不是移除后能减少的安装体积或锁文件条数。

## 二、六处容易误删的边界

1. **原生读数与全局 IR。** [五态对照](../工程数据模型IR.md)中，只读 IR 能回答两端成员 3/5、导线折线 0/5；原生查询各 5/5。另一个删脚反例恰好相反：两张网表仍相等，单看成员看不出引用悬空。保留原件和按需检查；没有证据支持把整个投影作为一切访问的前提，或删去全部引用检查。
2. **核验与报告。** `verify::report` 计算基线差异、豁免与结论；`protocol::verification` 表达桌面可读的结果，不执行那些检查。`ir`、`verify` 和协议中的来源结构也分别描述设计对象、规则输入和展示引用。同名不是可互换。当前最小间距夹具不能证明整板可投产；[换料与撤证反例](2026-12-12-claim-binding.md)也不能证明整套核验无用。
3. **固定流程与边界。** [顺序对照](2026-12-12-route-equivalence.md)区分了不同但合法的步骤和改板后误用旧导出。`core_boundary.rs` 查源码词表，不是运行时调度器或隔离证明。移除它会丢掉现有 D52/D57/D60 边界回归，不能靠删测试解除限制。
4. **回读与预期。** `actions.rs::execute_edit` 比较模板输出和重开结果；`PreparedBatch` 把写前推导的变化和返回结果对账。两个读数一致也可能多改了 R3。`round_trip.rs` 在真机用例中另有独立预期、过期指纹及内存附带改动反例。`PreparedBatch` 本身尚未接真实端口，摘要也不能单独识别[空板外改](2026-12-12-project-binding.md)。
5. **协议与实际路由。** `stdio.rs` 已处理 `project/current`、`verification/report`，不表示能出真实报告。能力与分页方法未分派，但已进入生成的 TS；`verification/changed` 在 `CoreMessage` 与方向测试中。桌面没有直接调用不能作为删除契约的依据。报告原始分页 720 KiB，响应目标 1 MiB，与 stdio 16 MiB 行上限不同。
6. **同名摘要与能力。** `ir::object_hash`、`verify` 快照哈希、协议分页的原始报告字节 SHA-256 绑定的输入不同。只改用同一个哈希函数不保证兼容。`eda` 的探针、`protocol` 的字段和桌面能力页分别是行为取证、传输与展示；现有链路未全通，不代表三者重复执行了探针。

## 三、逐文件影响清单

以下路径相对各 crate，花括号展开同目录文件。各 `Cargo.toml` 的直接依赖见上表及 `cargo metadata`。涉及成员和依赖时还需核对根 `Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml` 与 [.github/workflows/ci-core.yml](../../.github/workflows/ci-core.yml)。

### `nexteda-core` / `nexteda-eda-port` / `nexteda-eda-testkit`

| 文件 | 取舍及删除影响 |
| --- | --- |
| `core/src/{main,stdio}.rs`、`tests/{stdio,version}.rs` | 保留进程入口、握手、帧上限和拒错恢复；`ci-desktop` 构建真核心，桌面 `e2e/verification-live.spec.ts` 依赖实际响应。 |
| `core/src/{lib,eda}.rs`、`tests/eda_batch.rs` | 可拆分批次边界。`snapshot/analyze/apply` 是该调用者使用的三项，不是整个端口只需三项的证明。去掉前须能发现前置变化、身份不符、未支持动作和附带改动，未决操作不重派。测试另查普通依赖树。 |
| `core/tests/core_boundary.rs`、`core_boundary/{terms,allowlist}.json` | 保留现有检查和反例。扫描目录随代码迁移核对，不能把缺目录、清词表或放宽允许清单算作通过。 |
| `eda-port/src/lib.rs`、`eda-testkit/src/lib.rs` | 九方法端口绑定 `Op` 和 `AdapterSnapshot`。库内 `MemoryEda` 与批次测试的 `Recorder` 都不是真机；模拟器复用预测逻辑，不能独立证明真机正确，仍可注入坏回读。 |

### `nexteda-eda`

| 文件 | 取舍及删除影响 |
| --- | --- |
| `src/lib.rs`、`src/{process,session}.rs` | 保留公共导出、进程锁、限时、错误分类、隐藏会话所有权及事务记录。未知构建由 `process.rs::connect` 拒绝，编辑器版本和半离线模式也有限制，未验证新环境前不放开。 |
| `src/{project,observation}.rs` | 保留有界盘点、隔离副本、外改拒绝和失败观察。均用 `object_hash`，分别绑定修订和读数；不能把替换两行哈希调用当成完整迁移。历史读数不授予写权限。 |
| `src/actions.rs`、`templates/v1/{target,edit}.js` | 候选拆分：把夹具摆位与通用操作分开。保留精确料号、目标唯一性、记账、失败重开与未决错误。按板名筛选后要求唯一单页目标，不是一律拒绝多板工程。每批 3 项、472 字节是已测模板边界，不是 CLI 的普遍上限。 |
| `templates/v1/{common,create,check,export}.js` | 保留就绪与保存等待、工程库单元证据、检查和导出入口；脚本成功不替代回读与交付核对。 |
| `src/export.rs` | 保留两侧引脚和网络核对、UTF-16LE 制表符表格、ZIP 解压预算和局部检查。`Ref X/Y` 不能证明贴装中心；`.GTL` 两个标记不能证明有铜；指定通孔文件比对不是整板 CAM 核验。见下方删除对照。 |
| `src/snapshot.rs`、`tests/round_trip.rs` | 不扩建统一 IR；迁移前保留 `read_ir` 调用和独立预期，单位换算、引脚引用、单元来源、缺失覆盖、非预期改动都要有去处。 |
| `src/capabilities.rs`、`templates/v1/capabilities.json`、`tests/capabilities.rs` | 保留声明与实际行为之分。`verify` 有独立夹具期望和失联、复测失败撤销旧成绩的检查；不是每次查看声明都启真机。 |
| `src/drift.rs`、`templates/v1/api.json`、`tests/api_drift.rs`、`src/virtual_open.rs` | 保留帮助目录、方法和签名差异诊断与隐藏接口不可用的回归。`inspect_api` 可独立检查；删静态基线不能使新构建自动兼容。虚拟打开探针仅在测试中编译。 |
| `tests/{client,partial}.rs`、`tests/support/mod.rs`、`tests/single_units.cjs`、`tests/memory_conformance.rs` | 保留工程隔离、部分写入、单元与不可信回读反例。部分测试借用协议错误类型或 IR 料号；真机、Node、内存测试不互相替代。 |

### `nexteda-protocol`

| 文件 | 取舍及删除影响 |
| --- | --- |
| `src/{lib,rpc,desktop}.rs`、`src/bin/generate-protocol.rs`、`tests/contract.rs` | 保留双向编解码、握手、会话消息、TS 与侧车 Schema 生成。测试编译时读取 [协议示例](../协议.md)，检查方向和至少 34 条报文，不能靠减断言过关。 |
| `src/eda.rs` | 候选拆分。Rust 端 `PortError`、`PortFailure`、`PortOperation` 与 `AdapterSnapshot` 等有调用者；即便不直接生成桌面类型也不能先移除。 |
| `src/capabilities.rs`、`tests/capabilities.rs`、`src/verification/pages.rs`、`tests/pages.rs` | 评估是否还需要这些查询时，核对方法映射、未知方法错误、内容身份及分片大小。现有契约的删改须走 `contract`，重新生成并对比两端产物。 |
| `src/verification.rs` | 保留桌面正在消费的结果和通知契约。检查 `apps/desktop/src/main/window-session.ts`、`renderer/verification/`、桥接与真核心 E2E；不能单改后端或手改 TS。 |

### `nexteda-ir` / `nexteda-verify`

| 文件 | 取舍及删除影响 |
| --- | --- |
| `ir/src/{lib,block,key,value}.rs` | 四个已建模块和八个占位类型不代表完整整板。逐个核对上表五个依赖者。可先盘点量纲和占位类型的真实需求；未发现使用不等于可以改变公共类型或既有序列化。 |
| `ir/src/{hash,op,pair}.rs`、`tests/{blocks,ops,common/mod}.rs` | 保留改动预期、引用、配对歧义与覆盖反例；[JCS 数值差异](../工程数据模型IR.md)说明未经兼容验证不能迁移历史摘要。 |
| `verify/src/{lib,pack,snapshot,deriver,deriver/fixture_geometry}.rs` | 不把双网夹具扩充为通用签核依据。可独立评估复用四态、重复键拒绝和缺证处理；增量结果与全量重算仍需对照。 |
| `verify/src/{report,report/provenance}.rs`、`tests/engine.rs` | 保留豁免失效、基线、来源、实现身份与回归。无真实入口不代表这些规则已经在产品生效，也不说明可以撤掉。 |
| `verify/schema/v1/`（README、3 份 Schema、2 个样例、`validate.py`） | 无跟踪的 `packs/` 目录，仍有包格式契约。CI 调验证器，`engine.rs` 编入两个样例，不能删除验证步骤代替兼容性处理。 |

## 四、文档与实验

- 保留 [工程数据模型 IR](../工程数据模型IR.md)、[核验引擎](../核验引擎.md)、[基线对齐](../基线对齐.md)、[嘉立创适配器](../嘉立创CLI适配器.md)、[协议](../协议.md)、[验证命令](../VERIFICATION.md)、`PITFALLS/{eda,verify,protocol}.md`。旧计划与可重放证据分开标明。`README.md`、验收表只随真实实现更新相应段落。
- [工程环境](../工程环境.md)、[架构逐项决策](../架构逐项决策.md)、SVG、PDF、`REVIEWS/` 和 `The Next EDA.md` 是历史资料，不用它们派工。保留原始链接和表单；[架构设计](../架构设计.md)和[决策记录](../决策记录.md)不能由清单代改。
- `docs/experiments/` 共 39 文件。保留 `eda-object-location`、`eda-pcb-*`、`microstrip-review.py` 和 `binding-replay.py` 的复跑条件。其余 26 件也不能只因是旧架构实验而删：`verify-rule-v1/snapshots.json` 由 `engine.rs` 编入，`backend-recheck` 依赖它及包样例；`eda-*.cjs` 用于核对 API 和能力声明。`dfm-runtime`、`ir-trial`、`*.rs` 反例、分页和路线脚本应能按原版本复核。实验说明不是原始输入和代码的替代品。

## 五、删除对照及审查答复

1. **不能把 `verify_zip` 减到只验 ZIP。** 在 `git archive` 临时副本跑 `cargo test --locked --offline -p nexteda-eda --lib export::tests::reject_incorrect_gerber_drills_and_missing_top_copper -- --exact`。原版接受只有格式与结束标记的顶铜，说明检查不充分；单独去掉顶铜 `ensure!` 后，缺顶铜文件被放行。恢复该行，再在解析后对非空钻孔表提前返回成功，`X2.5410` 代替 `X2.5400` 也被放行。两次原测试都在 `unwrap_err()` 得到 `Ok(())`，恢复后通过。要替换，先覆盖这些已能检出的错误以及空铜反例。
2. **保留 `drift.rs` 与 `eda-api-baseline.cjs`**。诊断变化与准许写入是两件事，升级需单独验证。
3. **不要求先合 #202**。草稿与料号及错误链有相邻调用者，保留现场；不在清理中改变 `PartIdentity` 或 `PortError` 语义。
4. **保留 `VerificationChangedNotification`**。协议调整与前端共同验证，未接线不等于可破坏兼容性。
5. **保留架构图、决策索引和实验原件**。把历史排期退出任务队列，不用删除记录来表达方向变化。

规则包同意范围、夹具口径、原生工程与多 EDA 边界分别见 PR #177、#203、#210、#213；本清单不替这些治理提案作决定。任何改变正式架构、权限、验收或契约的删除都需另行确认。

复核：`cargo test --locked --offline --workspace` 125 通过、8 忽略；`node --test crates/nexteda-eda/tests/single_units.cjs` 4 通过。运行 `cargo run --locked --offline -p nexteda-protocol --bin generate-protocol -- <空目录>`，生成的 `apps/desktop/src/protocol/generated`、`sidecar/schema` 与基线逐文件相同。未运行真机、桌面交互或实物试验；没有测得删除后的性能收益。
