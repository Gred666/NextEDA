# 后端清理清单：转向真实硬件交付后的 `crates/` 与技术文档盘点

2026-12-14 · 基线 `origin/main` `9b7048a`（[PR #215](https://github.com/Gred666/NextEDA/pull/215)） · 关联 [#192](https://github.com/Gred666/NextEDA/issues/192)、[#214](https://github.com/Gred666/NextEDA/issues/214)

**范围与原则**：经用户 2026-12-14 授权代写后端清理，本清单覆盖 `crates/`（7 个 crate、82 文件、16,232 行）及对应后端技术文档与实验文件。**第一步只提交清单、依赖、删除影响与保留价值，交 Codex 审查后再动手删除；本文件不设计任何新架构、新 trait、新协议或新 crate 来替代旧架构。**

**判定口径**（对照 [PR #215](../../AGENTS.md) 与七轮研究：[一](2026-12-12-engineering-environment.md)、[二](2026-12-12-eda-evidence.md)、[三](2026-12-12-route-equivalence.md)、[四](2026-12-12-claim-binding.md)、[五](2026-12-12-microstrip.md)、[六](2026-12-12-project-binding.md)、[七/#206](../工程数据模型IR.md#调研查两次再比快照够不够) 与 [五问复审](2026-12-13-five-questions.md)）：

- **保留（已实测独立能力）**：真机或真进程实测通过、直接服务真实硬件操作与防误写/防静默失败的独立能力。
- **去限制保留**：底层能力已实测有效，但被旧 M0/D52/D61 抽象或夹具上限锁死，需剥离旧依赖与人为限制。
- **拆解复用**：所在 crate 或模块整体属旧架构平台，但内含少量已验证的纯函数/规则，删除主体前记清可单独抽用或按需重用的原语。
- **暂留过渡（待前端协同）**：属旧架构契约，但当前 `apps/desktop/` 与 `ci-desktop` 有真实导入或 E2E 依赖，本轮后端不能单边硬删。
- **彻底删除**：无生产消费者、自测自证、旧架构强加抽象、已被七轮研究证伪或纯重复建设。

---

## 一、七个 Crate 总览与依赖现状

基线 `9b7048a` 离线实测：`cargo test --locked --offline` 共 125 通过、8 忽略、0 失败；`packs/` 目录在主干**不存在**。下表传递依赖数由 `cargo tree --locked --offline -e normal -p <crate>` 去重统计（含自身）。

| Crate | 文件 / 行数 | 传递依赖数 | 工作区被谁依赖 | 结论 | 核心理由 |
| --- | ---: | ---: | --- | --- | --- |
| `nexteda-eda` | 28 / 6,659 | 60 | 无（顶层库，未被 `nexteda-core` 依赖） | **保留真机核心 + 删除内部旧抽象** | 唯一与真实嘉立创 CLI 交互且反复实测的代码；但内部混入 IR 投影、能力探针、1,817 行静态帮助基线与 M0 夹具上限 |
| `nexteda-core` | 11 / 1,280 | 39 | `ci-desktop` / 桌面 E2E 构建运行二进制 | **保留 stdio 入口 + 删除 `eda.rs` 与禁词测试** | `stdio.rs` 为真进程 JSON-RPC 传输底座；`eda.rs` 仅服务内存假端口；`core_boundary.rs` 是旧架构词表枷锁 |
| `nexteda-protocol` | 12 / 2,194 | 37 | `core`、`eda`、`eda-port`、`eda-testkit` + 桌面/侧车生成物 | **保留传输与基础会话 + 删未接入模块 + 暂留报告兼容** | 唯一跨语言契约生成源；`eda.rs`/`capabilities.rs`/`pages.rs` 均零消费或仅服务旧抽象；`verification.rs` 待与桌面协同裁撤 |
| `nexteda-ir` | 11 / 2,782 | 20 | `core`、`eda`、`eda-port`、`eda-testkit`、`protocol` | **彻底删除（极少数纯函数按需拆解）** | 12 块中 8 块为空枚举占位，`Quantity`/`pair` 生产零调用；二/六/七轮已证伪全局投影，用户已确认停止建设（#210） |
| `nexteda-eda-port` | 2 / 48 | 38 | `core`、`eda`、`eda-testkit` | **彻底删除** | 9 方法 trait 强绑 `nexteda-ir::Op` 与 `AdapterSnapshot(Ir)`；全仓零真实实现，唯一实现是内存假对象 `MemoryEda` |
| `nexteda-eda-testkit` | 2 / 241 | 41 | 仅 `core`、`eda` 的 `[dev-dependencies]` | **彻底删除** | `MemoryEda` 调 `nexteda-ir::expect` 自模拟再自对账，不反映任何真实 EDA 行为 |
| `nexteda-verify` | 16 / 3,028 | **74** | **零**（全仓无任何 crate 依赖它） | **彻底删除（四态/豁免/重复键逻辑可参考）** | 拉入 55 个 `jsonschema` 传递包，却只硬编码 1 条合成双网纳米间距检查，从未接入真实工程；与 `protocol` 整套重复 |

---

## 二、六大重点专项审查

### 1. 统一 IR（`nexteda-ir` + `nexteda-eda/src/snapshot.rs`）

- **旧架构强加的抽象与限制**：
  - 12 块全局模型中 `outline`/`stackup`/`footprints`/`tracks`/`vias`/`zones`/`keepouts`/`constraints` 8 块为无值空枚举（`block.rs:363-372`）；`Quantity`/`Dimension`（`value.rs:51-118`）与 `pair`/`rekey`（`pair.rs`）全仓生产零引用。
  - `snapshot.rs::project_ir` 强迫单页平面键、强迫 `parts` 与 `placements` 1:1、强迫原理图与 PCB 网表完全一致、强迫 `fp.rotation == 0.0`（L214-217）、丢弃导线折线。
  - **七轮研究实测反证**：第二轮（#195）证明失配时正反两类故障只吐一句 `schematic and PCB designators disagree`，且空投影摘要 `5aa1acd5…` 无法分辨目标板/修订/过孔；第六轮（#200）证明空板外改目录摘要变而 IR 摘要不变；第七轮（#206）真机五态对照中，严格 IR 在 37.5° 旋转和原理图脱网两态整份拒收（仅答 3/5、折线 0/5），同次原生读数 5/5 全部定位。
  - `hash.rs::canonical` 非 RFC 8785 JCS（#165/#170 已测：码点序非 UTF-16 序、`-0.0` 写成 `0.0`）。
- **可拆解复用**：`snapshot.rs::nm(mil)`（微 mil→`i64` 纳米半格远离零换算，8 行）；正向 `format!("{designator}.{pin_number}")` 防点号歧义检查（`export.rs` 已有独立实现）；`project.rs:118` 与 `observation.rs:75` 仅借用 `nexteda_ir::object_hash` 各 1 行，可就地改用 `sha2` 脱钩。
- **判定**：彻底删除 `crates/nexteda-ir/` 与 `crates/nexteda-eda/src/snapshot.rs`。

### 2. 核验引擎（`nexteda-verify` + `schema/v1/`）

- **旧架构强加的抽象与限制**：
  - 源于旧 D39/D40/D60「所有电路知识进声明式规则包、统一引擎判闸门」平台设想；主干 `packs/` 目录不存在，无任何生产规则包或知识包。
  - `Identity.objects: [String; 2]`、`measured_nm/limit_nm/margin_nm: Option<i64>`、`unit: "nm"`、`Check::MinimumLengthV1`、`FixtureGeometry` 把整套引擎锁死在合成双网纳米间距夹具上。
  - **研究反证**：第四轮（#197/#198）证明 `Snapshot.verified_sources` 集合匹配无法感知换料与删样本；#151（`docs/基线对齐.md`）证明 `compare_baseline` 遇规则改文案或匿名网增减脚即误判 `Absent + New`；`report/provenance.rs`（147 行）无真实签名、基准库或证明检查器；`jsonschema` 宏独自引入 55 个外部依赖。
- **可拆解复用**：四态真值表（`lib.rs::minimum_length` 约 20 行，缺证/非法限值不放行）、豁免失效规则（`report.rs::Waiver::assess` 约 40 行，不豁免 `Insufficient`、缺时钟/过期/改版/余量变差失效）、防重复 JSON 键解码器（`pack.rs::UniqueVisitor`）、SARIF 2.1.0 状态映射（`report.rs::sarif_result` 约 25 行）。无需为这约 100 行纯逻辑保留 3,028 行孤立 crate。
- **判定**：彻底删除 `crates/nexteda-verify/`（含 `schema/v1/` 与 `validate.py`）并同步清理 `.github/workflows/ci-core.yml` 对应步骤。

### 3. 固定流程与核心边界约束（`core_boundary.rs` 及旧流程假设）

- **代码层现状**：主干从未实现 D57 配方引擎、调度器或 D58 覆盖降档，但留下了两类旧流程枷锁：
  1. `crates/nexteda-core/tests/core_boundary.rs` + `terms.json` + `allowlist.json`（381 行）：静态禁词表扫描 5 个 crate，禁止出现嘉立创字段、配方名与电路术语（`creepage`/`impedance`/`power tree` 等）。第七轮（B06）已指出词表不能证明隔离；PR #215 转向硬件交付后，按词表把电路知识挡在后端之外反而制造无意义的允许清单维护负担。
  2. `nexteda-eda` 内部多处固化 M0 固定流程：`edit.js` 把放件、连线、原理图保存、导入 PCB、PCB 保存焊死在单次脚本；`target.js:27` 硬拒多页/多板；`actions.rs:31-32` 硬锁 `MAX_BATCH_CHANGES = 3`、`MAX_ACTION_ARGS_BYTES = 472`；`process.rs:14,239` 硬锁单一构建 `4.1.123.e61f456f` 与 `HALF_OFFLINE`。
- **研究反证**：第三轮（#196）证明固定参考序列会误拒先仿真后布局等合法路线，真正要守的是产物版本时效（`c7` 改板后旧导出过期）与执行者授权；第七轮明确将「替模型决定设计路线的规划器」列为首号重复建设。
- **判定**：彻底删除 `core_boundary.rs` 及两份词表 JSON；在 `nexteda-eda` 中把 M0 夹具限制与底层 CLI 机制解耦。

### 4. 适配器抽象（`nexteda-eda-port`、`nexteda-eda-testkit`、`core/src/eda.rs`、`protocol/src/eda.rs`、`nexteda-eda` 内部抽象）

- **旧架构强加的抽象与限制**：
  - `nexteda-eda-port::EdaPort`（9 方法）、`nexteda-eda-testkit::MemoryEda`、`nexteda-core/src/eda.rs::PreparedBatch`、`nexteda-protocol/src/eda.rs` 构成一套闭环自转的抽象栈，**从未接通过任何真实 EDA 适配器**。
  - 第七轮代码删减实验已证实 `PreparedBatch` 仅调用 `EdaPort` 3 个方法，且其 `dispatch` 第 102 行用 `current.hashes().snapshot != self.base.hashes().snapshot` 检查基线漂移已被第六轮（#200）证伪（空板外改摘要不变）。
  - `nexteda-eda` 仅借用了 `nexteda-protocol::eda::PortError` 作为错误上下文，却因此被迫传递依赖 `nexteda-ir`、`ts-rs`、`schemars`。
  - `nexteda-eda/src/capabilities.rs`（300 行）+ `capabilities.json`（74 行）每次跑 119 秒建双电阻只翻转 3 个内存态标志、进程重启清空且未接核心；`drift.rs`（216 行）把 1,817 行 `api.json` 编进二进制仅用于在版本变动时拒绝连接。
- **真实实测、高保留价值的独立能力**（全在 `nexteda-eda`）：
  - `process.rs`（CLI 发现、无窗子进程、`wait-timeout` 强杀、退出码与 JSON 信封双检、状态锁、`transactions.jsonl` 事务日志）；
  - `session.rs`（隐藏会话打开、`session.json` 租约所有权校验、崩溃/重启只毁自有会话不碰用户 GUI 窗口、`invoke --code-file`）；
  - `project.rs`（工程目录有界盘点防符号链接/reparse point、逐文件 SHA-256 隔离副本 `fork`、Windows 清单大小写兼容、`ensure_closed`、源变更拒绝交付并保留副本）；
  - `observation.rs`（#207 原生受检读数与失败错误附证，不经 IR 投影即可定位单侧差异且不泄露原始读数）；
  - `actions.rs` 的事务记账与失败回读机制（`beginEdit` → 单次派发 → 失败仍重开回读并保留原错链、禁止整批重放）；
  - `templates/v1/common.js`（就绪等待、`waitForAllDocsConsistent`、`waitForPersistReady`、PADS 解析、本工程符号单单元证据核对）、`check.js`（ERC + 叠层 + 带坐标 DRC）、`create.js`、`export.js`；
  - `export.rs` 的 UTF-16LE TAB 解析、BOM/贴片表校验、ZIP 解压防炸弹预算与导出前双侧网表对照（#148/#208 实测有效；但其中的空顶铜 `.GTL` 与手拆单钻孔检查已在 #171 证伪，应移除）。
- **判定**：彻底删除 `nexteda-eda-port`、`nexteda-eda-testkit`、`core/src/eda.rs`、`protocol/src/eda.rs`、`eda/src/snapshot.rs`、`eda/src/capabilities.rs`、`eda/src/drift.rs` 与 `api.json`/`capabilities.json`；保留并解耦 `nexteda-eda` 实测能力。

### 5. 协议（`nexteda-protocol` + `nexteda-core/src/stdio.rs` + 生成物）

- **已实测并被跨仓消费的保留部分**：
  - `nexteda-core/src/{main,stdio}.rs`：真进程 `--version` 与 stdio JSON-RPC 2.0，含入/出站 16 MiB 有界缓冲、LF/CRLF 分帧、版本握手；被 `ci-desktop` 与 `apps/desktop/e2e/verification-live.spec.ts` 直接编译运行。
  - `nexteda-protocol/src/{lib,rpc}.rs` + `bin/generate-protocol.rs`：严格 `Object<T>` / `wire_strings!` 解码、错误码、侧车 `initialize`/`ping` Schema（被 `sidecar/tests/test_rpc_stdio.py` 直接校验）与 TS/Schema 单点生成。
  - `nexteda-protocol/src/desktop.rs` 中的基础会话消息（`initialize`、`thread/start`、`turn/start`、`turn/cancel`、`item/*`、`approval/request`、`turn/completed`）：被 `apps/desktop/` 12 个文件及 mock-core 直接依赖。
- **应彻底删除的零消费契约债**：
  - `src/eda.rs`（332 行，未进入生成物，唯一把 `nexteda-ir` 拉入 `nexteda-protocol` 的罪魁）；
  - `src/capabilities.rs`（128 行，核心返 `-32601`，桌面 `renderer/capability/model.ts` 自建独立类型、零导入生成类型，还产生 12 条 `ts-rs` 警告）；
  - `src/verification/pages.rs`（250 行，核心返 `-32601`，桌面零导入，且是 `nexteda-protocol` 依赖 `base64` 与 `sha2` 的唯一原因）。
- **须暂留过渡、待前端协同的部分**：
  - `src/verification.rs`（456 行）及 `stdio.rs` 中 `project/current`、`verification/report` 两条占位路由：`apps/desktop/src/renderer/verification/`、`shared/bridge.ts`、`main/window-session.ts` 和 `e2e/verification-live.spec.ts` 正在直接导入和断言这些类型。其中 `VerificationChangedNotification` 实查桌面零导入，可单独评估清理；其余报告类型须等 Claude 端前端清理协同走 `contract` PR，禁止后端单边删坏 `ci-desktop`。
  - 注意 `tests/contract.rs:18` 用 `include_str!("../../../docs/协议.md")` 解析全部 `jsonl` 块并断言 `>= 34` 条，改 `docs/协议.md` 时须同步更新测试。

### 6. 重复建设总表

| 重复建设 | 仓库中的平行副本 | 问题与处理 |
| --- | --- | --- |
| **三套 `Source` 出处模型** | `nexteda-ir/src/value.rs:11-49`；`nexteda-verify/src/pack.rs:31-46`；`nexteda-protocol/src/verification.rs:302-338` | 字段与校验规则各写一套，互不转换；随删 `ir`、`verify` 后仅余协议过渡副本 |
| **两套快照 + 一套原生读数** | `nexteda-eda` 原生 6 表；`nexteda-ir::Ir`（12 块 8 空）；`nexteda-verify::Snapshot`（手写 `pairs`） | 前两者冲突、第三者完全孤立；只保留原生读数，删后两套 |
| **两套核验报告 / 闸门模型** | `nexteda-verify/src/report.rs`；`nexteda-protocol/src/verification.rs` | 全量双份字段定义且无转换代码；删 `nexteda-verify`，协议侧暂留待前端协同 |
| **三套 EDA 能力状态模型** | `nexteda-eda/src/capabilities.rs`；`nexteda-protocol/src/capabilities.rs`；`apps/desktop/src/renderer/capability/model.ts` | 三套完全未打通、互不引用；后端两套彻底删除 |
| **两套写后对账机制** | `nexteda-eda/src/actions.rs::execute_edit`（真机实测）；`nexteda-ir::expect/reconcile` + `core/src/eda.rs::PreparedBatch`（仅内存替身） | 删后者，保留前者真机对账与 `Observation` |
| **三套非标 JSON 哈希路径** | `nexteda-ir/src/hash.rs`；`nexteda-verify/src/snapshot.rs:10-17`；`nexteda-protocol/src/verification/pages.rs:176` | 均非标准 RFC 8785 JCS，却各写一遍 `sha2` hex；删 `ir`/`verify`/`pages` 后 `eda` 就地收敛为 1 处哈希辅助 |
| **三套静态 API/能力声明脚本与基线** | `templates/v1/api.json` + `eda-api-baseline.cjs`；`capabilities.json` + `eda-m1.cjs`；`eda-capabilities.cjs` | 1,817 行 JSON 编进二进制仅做版本拒绝；彻底移出产品 crate |
| **手写制造文件伪检查** | `nexteda-eda/src/export.rs::verify_zip`（只查 `.GTL` 的 `%FS`/`M02*` 与单钻孔文件） | #171 用 Gerbonara 实测证伪（放行空顶铜）；删伪检查，不以自写正则充当 CAM 核验 |
| **三套平行架构文档** | `docs/架构设计.md`（2,030 行）、`docs/工程环境.md`（106 行）、`docs/架构逐项决策.md` + SVG + 852 KB PDF | 与 PR #215 新方向冲突，易误导后续研发按旧蓝图开工；清理/归档 |

---

## 三、`crates/` 逐文件清理清单

### 3.1 `crates/nexteda-core/`（11 文件，1,280 行）

| 文件（行数） | 依赖 | 结论 | 理由 / 删除影响 / 保留价值 |
| --- | --- | --- | --- |
| `Cargo.toml`（16） | `eda-port`, `ir`, `protocol`, `serde`, `serde_json`; dev: `eda-testkit`, `tempfile` | **精简依赖** | 删 `eda.rs`/`core_boundary.rs` 后移除 `nexteda-eda-port`、`nexteda-ir`、`nexteda-eda-testkit`、`tempfile` |
| `src/main.rs`（25） | `stdio` | **保留** | 真进程入口与 `--version`；桌面 `core.ts` 与 E2E 依赖 |
| `src/stdio.rs`（292） | `nexteda-protocol`, `serde_json` | **保留（去占位待协同）** | 已实测的 16 MiB 入/出站有界 JSON-RPC 分帧与握手；`project/current` 与 `verification/report` 占位为 `ci-desktop` E2E 暂留 |
| `src/lib.rs`（2） | `pub mod eda;` | **删除或随删 `eda.rs` 清空** | 仅导出 `eda` 模块；删 `eda.rs` 后 `nexteda-core` 仅需二进制目标 |
| `src/eda.rs`（120） | `eda-port`, `ir`, `protocol::eda` | **彻底删除** | `PreparedBatch` 仅被 `tests/eda_batch.rs` 用内存替身测试，基线哈希比较已被第六轮证伪；删后零生产影响 |
| `tests/stdio.rs`（169）、`tests/version.rs`（14） | `nexteda-core` bin, `nexteda-protocol` | **保留** | 守住真实子进程分帧、超长恢复、握手与 `--version` |
| `tests/eda_batch.rs`（261） | `eda.rs`, `eda-port`, `eda-testkit`, `ir` | **彻底删除** | 含 `cargo tree` 断言 `nexteda-eda-port` 存在；随 `src/eda.rs` 同删 |
| `tests/core_boundary.rs`（350）、`tests/core_boundary/{terms,allowlist}.json`（31） | `serde`, `tempfile`；硬编码扫描 5 个 crate | **彻底删除** | 旧 D52/D57/D60 禁词扫描；**必须先于或同步于删 `ir`/`verify`/`eda-port` 删除**，否则 `CORE_CRATES` 找不到目录会 panic |

### 3.2 `crates/nexteda-eda/`（28 文件，6,659 行）

| 文件（行数） | 依赖 | 结论 | 理由 / 删除影响 / 保留价值 |
| --- | --- | --- | --- |
| `Cargo.toml`（23） | `anyhow`, `base64`, `csv`, `sha2`, `tempfile`, `uuid`, `wait-timeout`, `zip` + `eda-port`, `ir`, `protocol`; dev: `eda-testkit` | **精简依赖** | 清理后可移除 `nexteda-eda-port`、`nexteda-ir`、`nexteda-protocol`、`nexteda-eda-testkit`（连带摆脱 `ts-rs`/`schemars` 传递依赖） |
| `src/lib.rs`（19） | 重导出各子模块 + `pub use nexteda_eda_port::EdaPort` | **保留并清理导出** | 移除 `EdaPort`、`capabilities`、`drift`、`snapshot`、`virtual_open` 模块声明与导出 |
| `src/process.rs`（435） | `anyhow`, `wait-timeout`, `tempfile`, `serde_json`, `protocol::eda::PortError` | **去限制保留** | **核心实测资产**：CLI 发现、无窗启动、超时强杀、结构化解码、锁、JSONL 日志。解除 `TESTED` 单构建死锁与 `HALF_OFFLINE` 死锁；去掉对 `protocol::eda::PortError` 的依赖，改用 crate 内轻量错误类型 |
| `src/session.rs`（196） | `process`, `tempfile`, `serde_json` | **去限制保留** | **核心实测资产**：隐藏会话 `session.json` 租约与只毁自有会话恢复；解除 `info["version"]=="4.1.123"` 硬编码 |
| `src/project.rs`（550） | `process`, `sha2`, `tempfile`, `uuid`, `nexteda_ir::object_hash`(L118) | **去限制保留** | **核心实测资产**：安全盘点（防符号链接/reparse point）、隔离 `fork`、Windows 大小写兼容、`ensure_closed`、源变更拦截。仅替换 L118 一行 `object_hash` 即可脱离 `nexteda-ir` |
| `src/observation.rs`（248） | `process`, `project`, `anyhow`, `nexteda_ir::object_hash`(L75) | **去限制保留** | **核心实测资产（#207）**：不依赖 IR 投影即可保存受检原生读数、附着于失败错误链并做单侧存在性诊断。替换 L75 一行 `object_hash`、单测去掉 `protocol::eda::PortError` 即可完全独立 |
| `src/actions.rs`（341） | `process`, `project`, `observation`, `nexteda_ir::PartIdentity`, `protocol::eda::PortError` | **去限制保留** | 保留**写前记账 + 单次派发 + 失败重开回读 + 保留原错链**机制；解除 `MAX_BATCH_CHANGES=3`、`MAX_ACTION_ARGS_BYTES=472`、强制 `nexteda_ir::PartIdentity` 与 `PortError` 耦合 |
| `src/export.rs`（461） | `actions`, `base64`, `csv`, `zip`, `tempfile` | **拆解保留 + 删伪检查** | 保留 UTF-16LE TAB 解析、BOM/坐标核对、双侧网表核对（标明 1:1 边界）、ZIP 解压总预算；**删除 `verify_zip` 中已被 #171 证伪的 `.GTL` 子串空铜检查与单文件钻孔手拆** |
| `src/snapshot.rs`（477） | `nexteda-ir`, `protocol::eda::AdapterSnapshot` | **彻底删除（拆留 `nm()`）** | D61 全局 IR 投影 `read_ir`；仅 `nm()`（L91-98）值得拆出备复用于单位换算 |
| `src/capabilities.rs`（300）、`templates/v1/capabilities.json`（74）、`tests/capabilities.rs`（48） | `nexteda-ir::CapabilityState`, `actions` | **彻底删除** | D52/D59 三态能力探针；跑 119 秒只翻 3 个内存位、重启丢失、未接核心与前端；删后零生产影响 |
| `src/drift.rs`（216）、`templates/v1/api.json`（1,817）、`tests/api_drift.rs`（82） | `process`, `serde_json` | **彻底删除（退出生产 crate）** | 把 1,817 行静态帮助表编入二进制只为锁死旧构建并拒绝连接；删后 `Adapter::connect` 不再因小版本更新卡死 |
| `src/virtual_open.rs`（84） | 仅 `#[cfg(test)]` | **彻底删除** | 已完成证伪（4.1.123 抛 `UNSUPPORTED`），结论已入 `PITFALLS/eda.md`；不留源码目录 |
| `templates/v1/common.js`（123）、`create.js`（18）、`check.js`（12）、`export.js`（18） | 官方 CLI 模板 | **保留** | 真机实测通过的文档就绪、持久化等待、PADS 读取、本工程符号单单元证据、ERC/叠层/DRC、导出脚本 |
| `templates/v1/target.js`（32）、`edit.js`（69） | 官方 CLI 模板 | **去限制保留** | 实测可用，但 `target.js` 硬锁 `4.1.123` + 单页板、`edit.js` 硬锁线性行摆放 + 新网名 + 强制导入 PCB；保留为当前基线模板同时标清夹具边界 |
| `tests/client.rs`（75）、`tests/partial.rs`（103）、`tests/single_units.cjs`（95）、`tests/support/mod.rs`（109） | 真机 CLI / Node 测试 | **保留（同步脱钩 `ir`/`PortError`）** | 守住隔离副本、源外改拒绝、部分写入不重放与原生观测、本工程符号单单元实测回归；`partial.rs`/`support/mod.rs` 同步去掉 `PortError`/`PartIdentity` 依赖 |
| `tests/round_trip.rs`（168） | 真机 CLI + `nexteda-ir` | **保留真机段，删 IR 段** | 删去 L28–70、L80–82、L105–138 的 `read_ir`/`expect`/`reconcile` 断言，保留真机放件/连线/重开回读/单单元/DRC/导出回归 |
| `tests/memory_conformance.rs`（466） | `eda-port`, `eda-testkit`, `ir`, `protocol::eda` | **彻底删除** | 纯内存假对象自测，零真实 CLI 覆盖 |

### 3.3 `crates/nexteda-protocol/`（12 文件，2,194 行）

| 文件（行数） | 依赖 | 结论 | 理由 / 删除影响 / 保留价值 |
| --- | --- | --- | --- |
| `Cargo.toml`（14） | `base64`, `sha2`, `nexteda-ir`, `schemars`, `serde`, `serde_json`, `ts-rs` | **精简依赖** | 删 `eda.rs` 去 `nexteda-ir`；删 `pages.rs` 去 `base64` 与 `sha2` |
| `src/lib.rs`（64）、`src/rpc.rs`（193）、`src/bin/generate-protocol.rs`（49） | `serde`, `schemars`, `ts-rs` | **保留（同步移除已删模块）** | 传输信封、`Object<T>`、`wire_strings!`、侧车 `SidecarMessage`、TS/Schema 生成器被三端真实依赖；删去 `eda`/`capabilities`/`pages` 的导出与方法字面量 |
| `src/desktop.rs`（181） | `rpc`, `verification`, `capabilities` | **保留会话段，删未接入方法** | 保留对话轮次、审批与暂留的 `project/current`、`verification/report`；**移除 `eda/capabilities`、`verification/report/summary`、`verification/report/page`**（同步走 `contract` 重生成 `apps/desktop/src/protocol/generated/index.ts`，桌面零调用破坏） |
| `src/eda.rs`（332） | `nexteda-ir`, `verification::{ObjectRef, Severity}` | **彻底删除** | 未生成到前端/侧车，仅绑死 `EdaPort` 与 `Ir`；先解除 `nexteda-eda` 对 `PortError` 的借用即可无痛删除 |
| `src/capabilities.rs`（128）、`tests/capabilities.rs`（114） | `rpc`, `ts-rs` | **彻底删除** | 核心返 `-32601`、桌面零导入、还触发 12 条 `ts-rs` 编译警告；需随 `contract` PR 重生成桌面 `index.ts` |
| `src/verification/pages.rs`（250）、`tests/pages.rs`（131） | `base64`, `sha2`, `verification` | **彻底删除** | 核心返 `-32601`、桌面零导入；过早设计的 >16 MiB Base64 分页传输；需随 `contract` PR 重生成桌面 `index.ts` |
| `src/verification.rs`（456） | `rpc`, `serde_json`, `ts-rs` | **暂留过渡（待前端协同）** | 属旧统一核验报告投影，后端零真实产出；但 `apps/desktop/src/renderer/verification/`、`shared/bridge.ts` 与 `ci-desktop` E2E 直接依赖。可先确认移除桌面零使用的 `VerificationChangedNotification` 或整体留待前端清理时一并走 `contract` PR |
| `tests/contract.rs`（282） | `nexteda-protocol`, `include_str!("../../../docs/协议.md")` | **保留（同步解耦文档示例）** | 守住双向编解码与反例；清理 `docs/协议.md` 对应章节时需同步调整 L18–38 的示例数量断言 |

### 3.4 整包彻底删除的四个 Crate 与工作区根配置

| 目录（文件 / 行数） | 包含文件 | 结论 | 删除前需完成的前置解耦与影响 |
| --- | --- | --- | --- |
| `crates/nexteda-eda-testkit/`（2 / 241） | `Cargo.toml`, `src/lib.rs` | **彻底删除** | 先删 `core/tests/eda_batch.rs` 与 `eda/tests/memory_conformance.rs`；从根 `Cargo.toml` 移除成员 |
| `crates/nexteda-eda-port/`（2 / 48） | `Cargo.toml`, `src/lib.rs` | **彻底删除** | 先删 `core/src/eda.rs`、`core/tests/core_boundary.rs`、`eda/src/lib.rs` 重导出；从根 `Cargo.toml` 移除成员 |
| `crates/nexteda-ir/`（11 / 2,782） | `Cargo.toml`, `src/{lib,block,hash,key,op,pair,value}.rs`, `tests/{blocks,ops,common/mod}.rs` | **彻底删除** | 先删 `protocol/src/eda.rs`、`eda/src/{snapshot,capabilities}.rs`；替换 `project.rs:118`、`observation.rs:75` 哈希与 `actions.rs` 料号字段；清 `round_trip.rs` IR 断言 |
| `crates/nexteda-verify/`（16 / 3,028） | `Cargo.toml`, `src/{lib,pack,snapshot,deriver,deriver/fixture_geometry,report,report/provenance}.rs`, `tests/engine.rs`, `schema/v1/*`（7 文件） | **彻底删除** | 零 Rust crate 依赖；需同步删 `.github/workflows/ci-core.yml` 第 28–31 行 `validate.py packs` 步骤及 `core_boundary.rs`；释放 55 个 `jsonschema` 外部传递依赖 |
| 根 `Cargo.toml` / `Cargo.lock` / `rust-toolchain.toml` / `.github/workflows/ci-core.yml` | 工作区清单、锁文件、工具链与核心 CI | **保留并同步清理** | 从 `Cargo.toml` 移除上述 4 个成员并更新 `Cargo.lock`；保留 `rust-toolchain.toml`（1.96.0）；`ci-core.yml` 移除 `validate.py packs` 步骤，保留 `fmt`、`clippy`、`test` 与契约生成对比 |

---

## 四、对应后端技术文档与实验文件清理清单

注意治理边界：用户维护文件（`AGENTS.md`、`docs/ENGINEERING.md`、`.github/scripts/*`）与 D 条裁决变更须走 `governance` 由用户合并；共享文档只改后端相关段落。

| 路径（行数 / 体积） | 关联代码或议题 | 结论 | 理由与影响 |
| --- | --- | --- | --- |
| `docs/工程数据模型IR.md`（265） | `nexteda-ir`, `eda/src/snapshot.rs`, D61 | **彻底删除** | 全局 IR 已停建；有价值的反例（JCS 整数截断 #170、五态脱网实测 #206）已在 `REVIEWS/` 与 `PITFALLS/` 留档 |
| `docs/核验引擎.md`（237） | `nexteda-verify`, `schema/v1/`, D39/D60 | **彻底删除** | 对应玩具核验引擎与规则包平台；阻抗截面与引用绑定实测已独立留存于 `REVIEWS/` |
| `docs/基线对齐.md`（165） | `nexteda-verify::compare_baseline`, `nexteda-ir::pair`, #151 | **彻底删除** | 完全建立在已删的 `Report` 字符键与 `Ir::pair` 之上 |
| `docs/工程环境.md`（106） | #192 M1 旧基线（④–⑦ 路线、EdaPort、IR） | **彻底删除** | 被 PR #215 新理念取代，继续保留会误导后续任务按旧 ④–⑦ 依赖开工 |
| `docs/架构逐项决策.md`（177）、`docs/NextEDA-architecture.svg`（23 KB）、`docs/NextEDA-review.pdf`（852 KB） | #211 12 域 72 项旧平台评审底稿 | **彻底删除** | 旧平台总图与 852 KB 表单 PDF；七轮五问结论已留存于 `docs/REVIEWS/2026-12-13-five-questions.md` |
| `docs/嘉立创CLI适配器.md`（1,029） | `nexteda-eda` 及全部真机实验 | **拆解保留 + 删旧架构段** | **保留**真机启动/冷启/双窗口并发覆盖、建工程回读、图元 ID 稳定性、PCB 放置/走线/DRC/DSN、工程符号库、`virtualOpenProject` 反例、导出双侧对照、原生观测与原始 CLI 实测日志；**删除** `EdaPort` 接入规划、`read_ir` 投影、三态能力探针与静态帮助漂移段落 |
| `docs/协议.md`（237） | `nexteda-protocol`, `nexteda-core/src/stdio.rs` | **保留传输段 + 删未接入段** | 保留传输、错误码、基础会话与侧车握手；删 `#101 能力查询` 与 `#152 大报告分页`；`#32/#84 核验报告` 标过渡待前端协同（同步改 `tests/contract.rs`） |
| `docs/VERIFICATION.md`（314） | 全仓验证命令 | **精简后端段** | 保留 PR 规范、Rust 基础检查、核心 stdio、嘉立创真机（#16/#43/#18）、协议生成；删去规则包、三合一核心边界、IR、能力探针、内存端口、端口错误、Rust 核验引擎与 release 基准段 |
| `docs/PITFALLS/eda.md`（104） | 嘉立创真机踩坑 | **精简保留** | 保留全部真实 CLI/硬件踩坑；删除纯 IR/内存端口/能力复测/端口依赖计数等旧架构条目 |
| `docs/PITFALLS/protocol.md`（39） | 协议解码与分帧踩坑 | **精简保留** | 保留 `serde`/`ts-rs`/16 MiB 出站缓冲/重复字段踩坑；删去能力表与分页两节 |
| `docs/PITFALLS/verify.md`（18） | `nexteda-verify` 踩坑 | **拆解留教训后删除** | 仅 5 条通用工程教训（JCS 整数截断、JSON 重复键、撤证不删样本、差分阻抗模态、改板旧导出过期）具通用价值，其余绑死玩具引擎 |
| `docs/REVIEWS/`（12 文件，757 行） | 七轮研究与历史审计记录 | **全部保留（标为历史研究存档）** | 记录 PR #215 转向的完整实测依据，删掉会丢失「为何清理」的证据链 |
| `docs/架构设计.md`（2,030）、`docs/决策记录.md`（660）、`The Next EDA.md`（113） | 跨方共享 / 用户治理文档 | **不直接删，交用户裁决标废或修订** | 含用户 D01–D61 决策与跨方段落，须经用户确认并走 `governance` 处理（特别是 D39/D40/D52/D57/D58/D59/D60/D61 的废止或重写口径） |
| `docs/验收表.md`（43）、`README.md` | 共享状态文档（结构归 Claude） | **删除代码后同步更新后端行** | 删除 `nexteda-verify`、`nexteda-ir` 等后须如实更新 Rust 核心与 M1 后端行状态，不留失效命令 |
| `docs/experiments/` — **真机硬件与独立算例**（13 文件） | `eda-object-location/*`、`eda-pcb-placement/*`、`eda-pcb-routing/*`、`eda-pcb-write/*`、`eda-pcb-freerouting/*`、`microstrip-review.py`、`binding-replay.py` | **保留** | 真实嘉立创 PCB 放置/走线/通孔/DSN/Freerouting/图元 ID 实测探针，以及零仓库依赖的阻抗对照与 SQLite 轮次回放脚本，对真实硬件交付仍有直接参考与复跑价值 |
| `docs/experiments/` — **旧架构实验与生成器**（26 文件，含 1,319 行 `dfm-runtime/Cargo.lock`） | `verify-rule-v1/*`、`dfm-runtime/*`、`ir-trial/*`、`backend-recheck/*`、`eda-handoff.rs`、`native-readback.rs`、`project-binding.rs`、`export-detach.rs`、`claim-binding.rs`、`report-pages.py`、`route-equivalence.py`、`eda-api-baseline.cjs`、`eda-capabilities.cjs`、`eda-m1.cjs` | **彻底删除** | 强绑已删 crate/旧提交存档、玩具规则选型、WASM DFM 跑分或旧 D52/D57/D61 声明生成脚本（实验结论已完整记入 `docs/REVIEWS/`） |

---

## 五、删除风险、跨仓依赖与审查前须知

1. **开放中的 4 个旧治理 PR（须在清理前与用户/Codex 确认关闭或整合）**：
   - `#177`（`codex/161-rule-policy`：未测规则包同意记录）、`#203`（`codex/192-ir-acceptance`：D61 跨适配器逻辑摘要验收）、`#210`（`codex/205-native-first`：D61 停止全局 IR）、`#213`（`codex/192-independent-eda`：D52 区分多 EDA 与跨 EDA 审核）。均修改 `docs/决策记录.md` 等旧架构文档，清理后除 #210/#213 的核心精神外，已无继续维护旧条款的必要。
2. **主工作区存在未提交改动**：
   - 2026-12-14 查得 `D:/Resonance` 检出在 `codex/202-native-net-evidence` 并有 `crates/nexteda-eda/src/{lib,observation}.rs` 及 `tests/{partial,round_trip}.rs` 未提交修改。实际执行删除前须请 Codex 确认该分支去留，避免冲撞正在进行的原生观测工作。
3. **跨仓与 CI 硬契约检查点**：
   - 删 `nexteda-verify` 必须在同一 PR 修改 `.github/workflows/ci-core.yml`（移除 `validate.py packs`）和 `core_boundary.rs`；
   - 删 `nexteda-protocol/src/{capabilities.rs,verification/pages.rs}` 须走 **`contract` PR** 并重新生成 `apps/desktop/src/protocol/generated/index.ts`（`sidecar/schema/protocol.json` 不受影响，零字节变化）；
   - `nexteda-core` 二进制与 `project/current`、`verification/report` 占位须在前端裁撤前保持 `ci-desktop` Playwright `e2e/verification-live.spec.ts` 通过；
   - 删 `nexteda-eda-port`/`nexteda-ir` 时须同步清理 `crates/nexteda-core/tests/eda_batch.rs` 中的 `cargo tree` 断言与根 `Cargo.toml` / `Cargo.lock`。
4. **建议拆步执行顺序（供 Codex 审查确认，纯机械解耦顺序，不引入新设计）**：
   - **第 1 步（无跨仓契约影响）**：删 `crates/nexteda-verify/`、`core_boundary.rs` 及 `ci-core.yml` 对应步骤；同步删 `docs/核验引擎.md`、`docs/基线对齐.md`、`docs/PITFALLS/verify.md` 及对应旧实验。
   - **第 2 步（后端内部去 IR 与端口抽象）**：先解耦 `nexteda-eda` 中 2 处 `object_hash`、料号入参与本地错误类型，再删 `nexteda-eda-testkit`、`nexteda-eda-port`、`nexteda-ir`、`core/src/eda.rs`、`protocol/src/eda.rs`、`eda/src/{snapshot,capabilities,drift,virtual_open}.rs` 及 `api.json`/`capabilities.json`；同步删 `docs/工程数据模型IR.md`、`docs/工程环境.md`、`docs/架构逐项决策.md`、SVG/PDF 与对应旧实验，并精简 `docs/嘉立创CLI适配器.md`、`docs/VERIFICATION.md`、`docs/PITFALLS/eda.md`。
   - **第 3 步（`contract` PR，由用户合并）**：删 `nexteda-protocol/src/{capabilities.rs,verification/pages.rs}`，重生成 `apps/desktop/src/protocol/generated/index.ts`，精简 `docs/协议.md`、`docs/PITFALLS/protocol.md` 与 `tests/contract.rs`。
   - **第 4 步（跨方协同，不单边执行）**：与 Claude 协同决定 `nexteda-protocol/src/verification.rs` 及桌面核验面板占位去留；请用户通过 `governance` 裁决 `docs/架构设计.md`、`docs/决策记录.md` 与 4 个开放治理 PR。

## 六、请 Codex 重点审查的裁决点

1. `crates/nexteda-eda/src/export.rs::verify_zip` 删去空顶铜与单钻孔检查后，是否仅保留 ZIP 完整性/解压防炸弹预算与 BOM/坐标/网表检查，直到真实硬件交付需要接入独立 Gerber/IPC-D-356 解析器？
2. `crates/nexteda-eda/src/drift.rs` 与 `docs/experiments/eda-api-baseline.cjs`：是否完全删除，还是保留 `eda-api-baseline.cjs` 作为人工升级嘉立创 CLI 时的离线排查脚本？
3. `crates/nexteda-eda/src/actions.rs` 脱离 `nexteda-ir::PartIdentity` 与 `nexteda-protocol::eda::PortError` 时，在现有 `codex/202-native-net-evidence` 未提交改动上是否有冲突或需优先合并的接口？
4. `crates/nexteda-protocol/src/verification.rs` 中桌面零使用的 `VerificationChangedNotification` 是否随第 3 步一并删去，还是与整份 `verification.rs` 留在第 4 步与前端统一清理？
5. `docs/REVIEWS/` 全部保留作为历史研究档案、而 `docs/工程环境.md` 与 `docs/架构逐项决策.md` + SVG/PDF 直接删除的分界是否合理？
