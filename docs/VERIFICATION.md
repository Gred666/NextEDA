# 验证方法

每次改动按对应模块的命令实测；没验过的照实写明原因，不虚报通过。

## PR 规范自检

推分支前在仓库根目录运行（与 `.github/workflows/pr-rules.yml` 同一份脚本）：

| 检查项 | 命令 | 预期结果 |
| --- | --- | --- |
| 提交 trailer | `bash .github/scripts/check-pr.sh commits origin/main HEAD` | 退出码 0，所有提交均含合规 `Agent:` 与 `Model:`。 |
| 目录所有权边界 | `bash .github/scripts/check-pr.sh paths origin/main HEAD <当前分支名> "<标签列表>"` | 退出码 0，未越界改动别家目录或未授权的受保护治理文件。 |
| PR 标题格式 | `bash .github/scripts/check-pr.sh title "<PR 标题>"` | 退出码 0，符合 Conventional Commits 且 ≤ 72 字符。 |

## 规则包和知识包（#5）

仓库根目录运行 `python -m pip install jsonschema==4.25.1`，再运行 `python crates/nexteda-verify/schema/v1/validate.py packs`。Windows 和 Linux CI 验证本地 Draft 2020-12 schema、两份合成包、三种带标点的器件型号与 16 个反例，并逐份检查内容目录中的 `*.pack.json`。只有样例时输出会说明没有正式内容包。包的约定与可用字段见[契约说明](../crates/nexteda-verify/schema/v1/README.md)。

## Rust 核心

在仓库根目录使用 rustup 提供的 Cargo。`rust-toolchain.toml` 固定编译器版本并指定 rustfmt 和 Clippy。本机和 GitHub Actions 的 Windows、Linux 作业使用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `cargo fmt --check` | 退出码 0，无格式差异。 |
| `cargo clippy --locked --all-targets -- -D warnings` | 所有目标检查通过，零警告。 |
| `cargo test --locked` | 所有测试通过；版本集成测试启动真实的核心进程，检查退出码、标准输出和标准错误。 |

手工检查可执行文件时运行 `cargo run --locked --quiet -p nexteda-core -- --version`，预期输出 `nexteda-core <工作区版本>`。

### M1 三合一核心边界（#94）

运行 `cargo test --locked -p nexteda-core --test core_boundary`，预期 3 项通过。生产树与带反例的临时树调用同一个扫描入口；夹具断言嵌套 Rust 源码、内置 TOML、Schema JSON 的文件、行号、类别及词，并验证不扫描适配器、包、生成物和测试，允许清单只在指定文件匹配指定词。

2026-12-10 在 Windows、Rust 1.96.0 上，向当前生产树临时加了 3 个文件：`nexteda-ir/src` 的 `getPrimitiveId`、`nexteda-core/resources` 的 `默认从零开始流程` 和 `nexteda-verify/schema/v1` 的 `derivePcbCreepageMm`。只跑 `core_has_no_domain_specific_terms`，退出码为 101，三条诊断均报在第 1 行，分别命中 `primitiveId`、`从零开始` 和 `creepage`。删掉探针后，fmt、工作区 Clippy（全目标、零警告）和工作区锁定测试全部通过：82 项通过、5 项按原标记忽略。两端契约重新生成无差异。未跑 Linux CI 或真实 EDA。

### 真实核心 stdio

在仓库根目录运行 `cargo test --locked -p nexteda-core`。Windows 上用 Rust 1.96.0 启动四次真实核心子进程，版本探测和三项 stdio 测试通过。覆盖 LF、CRLF、握手前请求、无共同版本、重复握手、畸形输入、超长行之后恢复以及先查工程再创建线程。

在 Windows 上用 Node 和桌面的 `openSession` 直接启动同一 Rust 可执行文件，逐次发送 `initialize → project/current → verification/report → thread/start`。同一连接返回 v1、`projectId:null`、`unavailable/noProject`、`th1`。关闭桌面连接后，核心以退出码 0 退出。工程绑定后实时报表、通知和实际 Electron 面板接入留给后续联调。

### 核心 stdio 响应字节上限（#152）

Windows、Rust 1.96.0，`cargo test --locked -p nexteda-core`。`limits_published_reports_by_encoded_bytes` 用 v1 报告结构和多字节中文构造两份响应：恰好 16,777,216 字节（不含 LF）的回包可写；再加一个三字节汉字后，用同请求 ID 的短 `1004` 替代整帧，未输出部分成功。`overlong_reply_does_not_break_the_connection` 启动真实核心，用能装进请求但放不进错误回包的 ID，得到 `id: null` 的短 `1004`，下一条 `thread/start` 仍返回 `th1`。变异对照：修复前原进程测试在「reply exceeds desktop frame limit」处失败；修复后通过。工作区 fmt、Clippy 和锁定测试通过（81 项通过、5 项原标记忽略）。报告入口未绑定真工程，测试中的报告只是传输夹具，不是整板实测或分页已接通。

### 嘉立创EDA 隔离工程（#16）

Windows 国内版 4.1.123.e61f456f 在半离线模式运行时，从仓库根目录执行下列命令。若客户端安装在其他位置，请替换第一行路径。

```powershell
$env:NEXTEDA_EDA_CLI = 'D:/lceda-pro/lceda-pro.exe'
cargo test --locked -p nexteda-eda --test client isolated_project -- --ignored --exact --nocapture
```

预期 1 项通过。测试通过隐藏会话新建工程，先请求不存在的板，并用事务日志中的路径核对失败副本已删除。随后复制实际板，向测试源工程写入 `external-edit`，核对交付被拒且副本仍可检查。用例成功时检查自建目录身份和活动会话，再删除本轮的源和副本。测试输出的 `journal` 目录保留 `transactions.jsonl`，失败时可用其中的 `fork`、`checkpoint` 和会话记录定位工程。

### 嘉立创EDA 写入与重开回读（#43）

使用与 #16 相同的客户端和环境变量，在工作区根目录分别运行以下命令。

| 命令 | 实测结果（Windows 国内版 4.1.123.e61f456f，半离线） |
| --- | --- |
| `cargo test --locked -p nexteda-eda --test round_trip schematic_round_trip -- --ignored --exact --nocapture` | 133.11 秒。重开后原理图与 PCB 网表均读回 M0_LINK 上的 R1.2、R2.1，DRC 返回两条带坐标的违规。 |
| `cargo test --locked -p nexteda-eda --test partial partial_batch_is_reconciled_and_not_replayed -- --ignored --exact --nocapture` | 62.23 秒。重复 R1 的批次报错，重开只读回一个 C25804 的 R1，日志有一次写入、一次对账且无交付记录。 |

两个用例都在新的独占临时工程上串行运行。默认会确认自有窗口关闭并删除工程，事务日志保留在测试输出的目录中。要复现 #45 图元定位探针，按[夹具保留步骤](嘉立创CLI适配器.md#32-图元定位实测)仅保留成功交付的副本。

首轮修复后的 Windows 复测中，默认回读用例耗时 156.58 秒，自动删除源工程和交付副本。启用保留开关的回读用例耗时 166.00 秒，自动删除源工程。两次单次编辑调用分别为 15.079 和 13.216 秒；两份日志中实际传给 CLI 的 `--args` 均为 472 个 UTF-8 字节，包含两个放件和一个连线。M0 因此仅接受每批 1–3 项改动和最多 472 字节的序列化动作参数。整板标定仍属 #32 的待测项。

故障用例首次复跑耗时 80.03 秒。日志中 367 字节的两项重复放件只调用一次，编辑器报错后，重开的工程中只有一个 R1。默认清理删除了该工程。

在 `c6f32d2` 上按表中命令复跑故障用例，65.45 秒通过。真实编辑错误从夹具回调返回，外层断言检查临时工程已删除。事务日志记录一次 `edit`、一次 `reconcile`、一个立创料号为 C25804 的 R1，且没有 `verified` 或 `deliver`。结束后 `session list` 所有会话均已关闭。

同步 #41（`3450963`）后，使用 `nexteda-eda` 和 `NEXTEDA_EDA_CLI` 复跑上述用例。重开回读耗时 119.20 秒，原理图和 PCB 的 M0_LINK 均为 R1.2、R2.1，DRC 返回两条带坐标的违规。部分写入对账耗时 60.76 秒，重开只读回一个 R1，日志没有重放写入。

#77 错误分类复验（2026-12-12，国内版 `4.1.123.e61f456f`，半离线，Rust 1.96.0）：按上面两条命令串行跑。`partial_batch_is_reconciled_and_not_replayed` 初跑 78.72 s，补强 `EXECUTION_ERROR` 与本地诊断隔离断言后 86.07 s。第二次放 R1 被拒，回读仅有第一颗 C25804，日志一次编辑，`PortError::OutcomeUnknown`，未交付。`schematic_round_trip` 186.94 s，原理图及 PCB 均为 M0_LINK 的 R1.2、R2.1，读回两条 DRC 违规并核对四份导出；用例生成的临时工程均已清理。`cargo test --locked -p nexteda-eda --lib` 另覆盖异常载荷、超时、错误码与失败链。[错误实测](嘉立创CLI适配器.md#cli-错误和副作用)

### 嘉立创EDA 制造文件导出（#18）

在 #43 的同一 `schematic_round_trip` 命令上，除改图回读和 DRC 外，还会生成并核对 PADS 网表、BOM、贴片坐标和 Gerber ZIP。测试打印导出目录，四份文件随事务日志保留；测试工程沿用 #43 的默认清理。离线运行 `cargo test --locked -p nexteda-eda --lib export::tests::`，覆盖错误编码、ZIP 损坏、缺件，以及首轮审查发现的六类错误。BOM 料号或数量错误、贴装坐标偏移 0.01 mm、Gerber 缺顶层铜、钻孔多于快照、钻孔坐标偏移 0.001 mm，均验证了对应的拒绝原因。临时逐个关闭或放宽对应检查，六次均在预期断言处失败；复原后导出组 4 项通过。[独立实机复核与首轮审查](https://github.com/Gred666/NextEDA/pull/18#issuecomment-7539982839)

2026-12-05 的独立双电阻工程分别耗时 148.06 秒、151.29 秒。两次均读回 R1.2 与 R2.1 的连接，PCB 报告 2 条带坐标的违规。两组输出均含 243 字节 PADS 网表、340 字节 BOM、1062 字节坐标表。Gerber 包分别为 5931 和 5926 字节，各有 10 个成员，独立复核 ZIP CRC 通过。每轮创建的 9 个会话均已关闭。

2026-12-08 基于 #17 的 `d415a91` 复跑，耗时 144.19 秒。独立读取落盘的 PADS 网表确认 M0_LINK 两端为 R1.2、R2.1，BOM 两颗 C25804，贴片表覆盖 R1、R2 且坐标单位为 mm。网表、BOM、坐标、Gerber 分别为 243、340、1062、5939 字节，Gerber ZIP 的 10 个成员通过 CRC 校验，9 个自有会话已关闭。

2026-12-08 基于 #43 的 `a18d24a` 复跑，耗时 145.79 秒。确认四份文件位于 `nexteda-export-` 目录，网表、BOM、坐标、Gerber 分别为 243、340、1062、5934 字节。M0_LINK 端点、两颗 C25804、毫米坐标及 Gerber 10 个成员的 CRC 均核对通过，9 个自有会话已关闭。

2026-12-09 在含 #43 的 `4a35749` 上串行运行两次，耗时 157.80 秒、156.14 秒。按事务日志中的 `exportVerified` 找到四份文件，用 Python 3.12 独立读取网表、按 UTF-16 制表符解析两张表，并用 `ZipFile.testzip()` 验证 Gerber。两次网表、BOM、坐标均为 243、340、1062 字节，Gerber 分别为 5935、5929 字节，每份 10 个成员且 CRC 均通过。M0_LINK 在两份落盘网表里都是 R1.2、R2.1；两颗 C25804 与 R1、R2 的毫米坐标均核对通过，每轮报告两条带坐标的 DRC。两个源工程和两个交付副本均已删除，`session list` 无活动会话。同步 #42 后 `crates/nexteda-eda` 的源码与 `cargo tree --locked -p nexteda-eda` 的依赖版本一致。

### 实现记录（#1）

工作区包含核心可执行文件和预留的协议库。Windows 本机使用 Rust 1.96.0 通过以上三项检查，版本集成测试 1 个通过，手工运行输出 `resonance-core 0.1.0`。

### 更名验证（#33）

同步 #19 后在 Windows 使用 Rust 1.96.0 复跑上表三项检查。10 个测试通过，其中 5 个覆盖 stdio 协议，1 个子进程超时夹具有意标记为忽略。手工运行得到 `nexteda-core 0.1.0`。使用下节的命令重新生成桌面端与侧车契约，两份产物与提交内容一致。使用 jsonschema 4.25.1 通过 2 个合成包、3 个器件型号变体和 16 个反例。主干基线没有 `packs/` 目录，另以包维护工作树的 `10915ea` 提交运行同一校验器，两份知识包均通过。

2026-12-08 将更名提交叠到 #16 的 `96b40fa` 后，在 Windows 使用 Rust 1.96.0 验证 `0c3407a`。格式、Clippy 和锁定依赖的测试通过，共 14 个常规测试通过、2 个忽略。重新生成桌面端和侧车契约，两处目录比对无差异，文件 SHA-256 分别与提交内容相同。手工运行输出 `nexteda-core 0.1.0`。使用上面的 `NEXTEDA_EDA_CLI` 命令单独运行 `isolated_project`，1 项通过，退出码 0，耗时 58.79 秒。实机事务见[适配器记录](嘉立创CLI适配器.md#16-的文件夹工程边界与失败恢复)。

### 工程数据模型 IR（#95）

运行 `cargo test --locked -p nexteda-ir`。`tests/blocks.rs` 的性质测试每条跑 256 个带种子的随机设计，覆盖对象重排和 JSON 重读后哈希不变、单块改动只动本块哈希、指纹只看内容、覆盖为 `absent` 一定回数据不足，以及 `validate()` 的拒收规则；双电阻夹具的快照哈希钉死。`tests/ops.rs` 用同一批设计生成互不相交的 op，覆盖对账干净、没落实和变错指到对应 op、附带改动被抓、读不全不算核过、前置指纹不对一定拒绝、改位号后挂件不丢。

2026-12-09 在 Windows、Rust 1.96.0 上通过工作区 fmt、Clippy 和锁定测试，共 52 项通过、5 项按原标记忽略，其中 `nexteda-ir` 8 项（已同步到含 #97、#99、#100 的主干）。逐个改坏 10 处实现，对应测试均失败，恢复后重新通过，明细见[实现记录](工程数据模型IR.md#实现记录)。op 部分加上后工作区 60 项通过、5 项忽略，其中 `nexteda-ir` 16 项；另改坏 10 处，对应测试均失败。

### EDA 本机能力探针（#77）

Windows Git Bash，国内版 `4.1.123.e61f456f`、半离线、可查 C25804。最后一条写入临时新工程，需要确认允许本机测试；不要指向用户项目。生成器默认只核对声明，`--update` 只在审过变动后显式使用。

```sh
export NEXTEDA_EDA_CLI=D:/lceda-pro/lceda-pro.exe
d=$(mktemp -d)
npm install --prefix "$d" --ignore-scripts --no-fund --no-audit @jlceda/pro-api-types@0.4.33 typescript@5.9.3
NODE_PATH=$(cygpath -m "$d/node_modules") node docs/experiments/eda-m1.cjs
cargo test --locked -p nexteda-eda --lib capabilities
cargo test --locked -p nexteda-eda --test capabilities local_capabilities -- --ignored --exact --nocapture
```

2026-12-12，Rust 1.96.0、Node 24.10.0。声明重取一致；离线两项通过，覆盖失联、构建后缀/路径/端点变化、错网和附带改动。初跑 143.20 s。增加独立几何金值、缓存时间与临时目录清理断言后复跑 143.56 s，其中 `verify` 119.40 s，`inspect` 带缓存核对运行环境 3.80 s。只记一批 `beginEdit`，原理图与 PCB 均为 M0_LINK 的 R1.2 和 R2.1，无遗留临时工程和自有会话标记。保留状态目录日志，不将其当成下次已核凭据。

### EDA 内存端口一致性（#95 第三步）

运行 `cargo test --locked -p nexteda-core --test eda_batch`。2026-12-12 Windows 实测 6 项通过。正常批次返回四个实读库引脚，缺块、过期前置、支持度数量错误、分析后漂移均零派发；附带 R3、身份变化和写后未知均只派发一次，不重放。另查 `cargo tree --locked --offline -e normal,build -p nexteda-core -p nexteda-eda` 不含测试包。这里只测内存端口，不替代真机。

运行 `cargo test --locked -p nexteda-eda --test memory_conformance`（也由 CI 的工作区测试执行）。夹具在 `crates/nexteda-eda-testkit/`，不进产品库的公开接口。Windows、Rust 1.96.0 实测 7 项通过：端口参数、IR 回读和错误实际经 JSON 字节序列化再解码（测试记下每段 JSON 文本并断言内容，绕过文本即失败）；放置和连线对账通过；附带改动、改已有放置、写错计划内放置、漏写一条 op、多加器件各按预期被对账抓到；批次第二条失配并返回 op 下标、对象和指纹，整批未写入；不支持的 op、夹具没有的引脚同样整批不写；读回自称「已核」被宿主拒收，写后读回被拒收时返回 `outcomeUnknown` 且重读后对账通过。源不受副本写入影响，也拒绝直接写入。未启动真实编辑器，这不是生产转换或跨适配器哈希验收。

反向对照：临时跳过未触及对象的对账，附带改动用例失败；临时在失配时提交第一条，整批不动用例失败。审查时又逐个改坏并恢复：写后读回失败改成 `failed`、前置失配改成 `failed`、不支持改成 `failed`、测试里的 JSON 往返直接返回原对象、不拒绝夹具没有的引脚、不支持的 op 照写、对账忽略未触及对象、忽略计划内写错、忽略未落实、`AdapterSnapshot` 放过已核，各自都有对应用例失败。同步 #125 后，fmt、Clippy、工作区锁定测试均通过（75 项通过，5 项按原标记忽略）。Windows 默认 `%TEMP%` 空间不足，改用工作区 `target/` 下的独占临时目录设置 `TEMP` 和 `TMP` 后通过；既有的超限工程测试会创建 512 MiB 夹具。

### EDA 端口错误与能力来源（#124）

`cargo test --locked -p nexteda-protocol --lib eda::tests` 检查四种错误载荷的 JSON 往返、前置失配的对象和指纹、合法的声明态回读，以及适配器自填「在场」「已核」在 Rust 构造和 JSON 解码时被拒收。测试同时验证宿主 IR 可以保存并重读自己的已核状态。

2026-12-10 审查在 Windows、Rust 1.96.0 上复跑：fmt、Clippy、锁定测试通过，71 项通过、5 项忽略（审查补一条测试后 72 项）；重新生成桌面类型和侧车 schema 到空目录，与提交无差异（`eda` 模块的类型不在生成物里）。变异对照：能力检查改成永不拒收，或只拒 `verified`，或去掉 `AdapterSnapshot` 的解码校验，或把错误 `kind` 的命名改成蛇形，各有对应测试失败。让 `failed` 兼收一个未知的 `kind` 时，`unrecognized_error_kind_is_rejected_not_read_as_a_known_kind` 失败。

## 核心协议（#3）

在仓库根目录重新生成两端契约：

```sh
cargo run --locked -p nexteda-protocol --bin generate-protocol
```

TypeScript 类型统一写入 `apps/desktop/src/protocol/generated/index.ts`，侧车的 Draft 2020-12 JSON Schema 写入 `sidecar/schema/protocol.json`。需要核对提交时，可在 Git Bash 或 Linux 上生成到空目录再比较：

```bash
out=$(mktemp -d)
cargo run --locked -p nexteda-protocol --bin generate-protocol -- "$out"
git diff --no-index --exit-code -- apps/desktop/src/protocol/generated "$out/apps/desktop/src/protocol/generated"
git diff --no-index --exit-code -- sidecar/schema "$out/sidecar/schema"
```

两个目录比对均应无输出且返回 0。CI 在 Windows 和 Ubuntu 执行相同比对，过期文件和漏提交的文件也会产生差异。运行 `cargo test --locked -p nexteda-protocol --test contract`，预期 8 个测试通过，包含从 [协议文档](协议.md) 读取示例并按发送方向逐条往返。

### 核验报告契约（#84）

Windows 上用 Rust 1.96.0 跑格式、Clippy 和锁定依赖的工作区测试，37 项通过，5 项按原设置忽略。8 项契约测试覆盖两条查询、报告四态与历史归属、基线缺省、刷新通知、闸门结论、出处、对象定位及纳米坐标的安全整数边界。重新生成的桌面 TS 与工作区一致，侧车 schema 与主干逐字节一致。

TypeScript 7.0.2 严格检查两条方法映射、通知、对象和报告形状，验证拒绝三元素坐标、`bigint` 坐标、缺页但可定位、空工程带快照、历史状态缺时间、无基线用 `null` 等反例。桌面 lint、typecheck、build、50 项 Vitest、13 项 Windows Playwright 通过。Node 24.10.0 上同一旧 mock 进程先握手回版本 `1`，两条新查询返回 `-32601`，随后正常创建线程 `th1`。报告发布、通知订阅、基线计算和真实工程定位由后续运行时验证。

## Python 侧车（#10）

在 `sidecar/` 目录下用 `uv` 管理依赖，`sidecar/.python-version` 固定 Python 3.12。本机和 `ci-sidecar`（Ubuntu、Windows，uv 0.11.6）用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `uv sync --locked` | 按 `uv.lock` 同步虚拟环境，退出码 0。 |
| `uv run --locked ruff check` | 静态检查通过（含 `benchmarks/`）。 |
| `uv run --locked ruff format --check` | 格式无差异。 |
| `uv run --locked pytest -v` | 全部通过。`tests/test_rpc_stdio.py` 以 `python -I` 启动真实侧车子进程，用 `jsonschema==4.25.1` 对照 `sidecar/schema/protocol.json`（Draft 2020-12）校验请求和回包，覆盖握手、版本协商、`ping`、非空字符串 ID、CRLF、通知不回复，以及 `1001`、`1002` 等错误码；`tests/test_benchmark_scoring.py` 是 #12 手册解析评测的打分器回归。 |
| `uv run --locked nexteda-sidecar --version` | 输出 `nexteda-sidecar 0.1.0`，退出码 0。 |

### 实现记录（#10）

侧车骨架由 Antigravity 在 #21 写成，Claude Code 接手后迁到最新 `main`（分工改动见 #85）。包名随项目改名从 `resonance-sidecar` 改为 `nexteda-sidecar`；`sidecar/schema/protocol.json` 沿用 `main` 的生成物，和 #21 分支逐字节一致，没有手改。处理请求时的意外异常把堆栈写到 stderr，stdout 只回 `-32603`，连接继续。

2026-12-09 在 Windows 11 上用 uv 0.11.6、CPython 3.12.1 跑：`uv lock` 只改了包名；`uv sync --locked` 通过；`ruff check` 通过；`ruff format --check` 13 个文件无差异；`pytest` 37 项通过（0.95 s），其中 4 项是侧车子进程集成测试，33 项是评测打分器；`nexteda-sidecar --version` 输出 `nexteda-sidecar 0.1.0`。

## 模型适配层离线样例（T1，#126）

仓库根目录运行，只用标准库的 Python 3.12，不需要联网、密钥或依赖。样例格式 v0，供 M1 第 6 步适配层选型；与实现无关，离线回放不等于真实 API 实测，后者归第 6 步另做。说明见 [testcases/t1-model-adapter/README.md](../testcases/t1-model-adapter/README.md)。

| 命令 | 预期结果 |
| --- | --- |
| `python -I testcases/t1-model-adapter/check.py all` | 退出码 0；`selfcheck` 每份期望出站请求 0 处违反，`negatives` 每种反例都至少应用一次且全部抓到，末行「0 处漏报或未覆盖」。 |
| `python -I testcases/t1-model-adapter/build.py --check` | 退出码 0；已提交的 `cases/` 与脚本重新生成的结果逐字节一致。 |
| `python -I testcases/t1-model-adapter/check.py verify <目录>` | 检查某个实现产出的 `<样例>/<厂商>/step-<k>.request.json`；有违反或缺文件时退出码 1。 |

2026-12-10 在 Windows、Python 3.12.1 上实测，6 个样例（T1-02、03、04、07、08、13）：`selfcheck：6 个样例，42 份期望出站请求，0 处违反`；`negatives：43 种反例，0 处漏报或未覆盖`，其中 373 次破坏全部被抓到，覆盖 C1–C6、A1–A3、O1–O3、G1–G3 共 15 条不变量；`build.py --check` 为 0 处不一致。#133 审查时新增四类反例（错用 Anthropic／OpenAI 历史角色、Gemini 结果名字与调用不符、工具声明重复），原检查器对新增的 72 次破坏全部漏报；修正后共 47 类、445 次破坏全部检出，原 42 份预期请求仍全过。把 42 份期望请求原样写成 `verify` 的输入目录，检查 42 份、0 处违反；删去其中一份时退出码为 1，加 `--allow-missing` 时为 0。样例集在 `ci-sidecar` 工作流的 `t1-fixtures` 作业里于 Linux 上同命令复跑。

## 桌面端

在仓库根目录先 `pnpm install --frozen-lockfile`，其余命令在 `apps/desktop/` 下跑。本机和 `ci-desktop` 用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `pnpm lint` | Biome 检查和格式都过，退出码 0。 |
| `pnpm typecheck` | 主进程、预加载和渲染层两套 tsconfig 都零错误。 |
| `pnpm test` | Vitest 全过：`guard.ts` 只认自己的页面、`turn/start` 参数核对和 100 万字输入上限；核心版本探测的成功、退出码非 0、看不懂的输出、超时、输出超上限、找不到可执行文件；会话客户端连 mock 子进程跑正常、审批被拒、出错、等审批时取消、流式中途取消五条剧本和错误码；按行切分（半行、粘包、CRLF、跨块多字节字符）、不认识的请求回 -32601 且不认识的通知被丢掉、超长单行、非 JSON 行、核心崩溃、找不到核心。 |
| `pnpm build` | electron-vite 构建出 `out/`；渲染层 HTML 带 CSP。 |
| `pnpm exec playwright test` | 一次只开一个窗口（`workers: 1`，见 `docs/PITFALLS/desktop.md`）；先 `pnpm build`，再在仓库根目录 `cargo build -p nexteda-core`（`e2e/verification-live.spec.ts` 用 `target/debug` 里的真核心）；新机器先跑 `node node_modules/electron/install.js` 下好 Electron，否则下载时间会算进第一条测试的 30 s 超时。`e2e/mock-session.spec.ts`：打包出的 `out/main/mock-core.js` 用 Electron 外壳加 `ELECTRON_RUN_AS_NODE`（和 `--core=mock` 同一条命令）跑正常、审批被拒、出错、等审批时取消四个剧本。`e2e/session-ui.spec.ts`：真窗口里用 `--core=mock` 在界面上走正常（同意后完成，再发第二轮）、审批被拒、出错（显示 1004 和原因、条目标「没输出完」）、流式时取消（输入带「卡」字时 mock 把条目流出一半后停 60 s，取消一定落在流式当中）四个剧本，等核心（输入带「慢」字时 mock 停 6 s：先淡入「正在处理」，5 s 后写出已等几秒，条目一到就收起），外加用 CDP 模拟输入法组字时按回车不发送、核心崩溃后这一轮和标题栏都显示「核心意外退出」且再发一条能重连，控制台无错误。`e2e/session-bridge.spec.ts`：渲染层只经预加载的 `session` 接口开线程、发一轮、回审批，收到以 `completed` 结束的完整事件流；没连上核心时取消回「核心没连上」，类型不对的参数被主进程拒掉。`e2e/verification-live.spec.ts`：真核心（没有工程）点「核验」显示「还没有工程，没法核验」且没有「通过」「可以定稿」，核验页只拉起一个核心进程，点「重新查询」不再多拉，关窗后核心进程退出；`--core=mock` 显示「核验功能未接入」；不给 `--core` 显示「没连上核心」和原因。`e2e/shell.spec.ts` 真窗口里：标题 NextEDA；`contextIsolation`、`sandbox` 开，`nodeIntegration` 关；渲染层只看得到 `nexteda.coreVersion`、`nexteda.session` 和 `nexteda.verification`，没有 `require`；CSP 挡住外网请求；控制台无错误；用 `--core=mock` 启动，标题栏显示「核心 mock-core 0.1.0」；设了 `ELECTRON_RENDERER_URL` 时 `out/` 照样加载自己的 `index.html`，会话照常。 |

手工检查：

- `pnpm dev`：打开 NextEDA 窗口，开发服务器在 `localhost:5173`。
- `pnpm dev -- --core=<核心可执行文件>`：标题栏右边显示「核心 <名字> <版本>」；`--core=mock` 显示「核心 mock-core 0.1.0」；不给 `--core` 时显示「核心没连上：没有指定核心」。
- 核验面板：`pnpm dev -- --core=../../target/debug/nexteda-core.exe`（先 `cargo build -p nexteda-core`），点顶栏「核验」，现在核心没有工程，显示「还没有工程，没法核验」。
- 核验面板开发态预览：`pnpm dev -- --core=mock`，窗口里把地址的 hash 设成 `#preview=blocked`（或 `passed`、`baseline`、`historical`、`mismatch`、`computing`、`reclaiming`、`noProject`、`coreError`、`notWired`、`connection`）就整窗显示样例；hash 清空回到正常界面。EDA 能力页（#101）同一个入口：`#preview=capability`（一次连接后）、`capabilityUpgraded`（客户端升级后）、`capabilityNotConnected`、`capabilityNotFound`、`capabilityDetecting`、`capabilityFirstDetect`；`capabilityCoverage` 先停在核验面板，点盲区的原因文字跳到能力页，再点「覆盖矩阵」链接跳回来。截图加 `--force-device-scale-factor=1` 和 `1.5`，再加 `--remote-debugging-port` 用 CDP 驱动。
- mock 核心单独跑：`node src/mock-core/index.mts`，往 stdin 按行贴 `docs/协议.md` 里的桌面报文，stdout 按协议回放。
- 安装包和开发模式看界面：fuses 关了 `--inspect`，Playwright 的 `_electron` 连不上安装包，但 Chromium 的 `--remote-debugging-port=<端口>` 仍有效。启动时加上它，再用 Playwright 的 `chromium.connectOverCDP('http://127.0.0.1:<端口>')` 取页面、截图、收控制台；连上后等 `load`，不要 `reload`（见 `docs/PITFALLS/desktop.md`）。
- `pnpm dist`：在 `dist/` 出 Windows x64 按用户安装包（NSIS，不签名）。用 `node ../../node_modules/.pnpm/@electron+fuses@*/node_modules/@electron/fuses/dist/bin.js read --app dist/win-unpacked/NextEDA.exe`（依赖装在仓库根的 `node_modules/`） 核对 RunAsNode、NODE_OPTIONS、命令行调试三个开关都是 Disabled。

### 打包实测（2026-12-09）

Windows 11 Home 10.0.26300、Node 24.10.0、pnpm 10.30.3、Electron 45.6.1、electron-builder 26.18.0，基于 `65ce6ef`（#54 合入后）。

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 出包 | `pnpm dist` | 39 s；`NextEDA Setup 0.1.0.exe` 121,628,570 字节（116 MiB）；`dist/win-unpacked` 359 MB |
| 安装 | `& "dist/NextEDA Setup 0.1.0.exe" /S` | 11.3 s；装到 `%LOCALAPPDATA%\Programs\nexteda`，占 358.4 MB；开始菜单和桌面都有 `NextEDA.lnk`；卸载项在 `HKCU`，带静默卸载命令 |
| 安装目录名 | 同上 | 改前装到 `%LOCALAPPDATA%\Programs\@nextedadesktop`，用户数据在 `%APPDATA%\@nexteda\desktop`：按用户一键安装时 electron-builder 拿包名 `@nexteda/desktop` 做目录名。`electron-builder.yml` 加 `extraMetadata.name: nexteda` 后安装目录和用户数据目录都变成 `nexteda`（`%APPDATA%\nexteda`）|
| 首屏 `--core=mock` | 安装后的 `NextEDA.exe --core=mock --remote-debugging-port=<端口>`，Playwright `connectOverCDP` 计时：从拉起进程到页面 `load`、到标题栏状态出来 | 装完第一次启动 3758 ms / 3810 ms；之后 291–310 ms / 333–349 ms。标题栏和输入框上方都是「▲ 核心没连上：安装包不带 mock 核心」，按设计不起 mock。截图 2139×1296（系统缩放 150%） |
| 首屏真核心 | 同上，`--core=D:/Resonance/target/debug/resonance-core.exe` | 370 ms / 566 ms，标题栏「● 核心 resonance-core 0.1.0」。发一条后核心以退出码 2 退出，界面显示断开：Rust 核心还没接对话，属预期 |
| 源码跑 mock | `pnpm build` 后 `pnpm exec electron . --core=mock` | 409 ms / 565 ms，标题栏「核心 mock-core 0.1.0」，发「给 R1 加上 10 kΩ 标注」后出审批卡片 |

没验：图形界面安装（只跑了 `/S`）；干净机器（这台装过开发依赖）；升级安装；`pnpm dev -- --core=mock`。

### 实现记录（#6）

2026-12-08，Windows 11、Node 24.10.0、pnpm 10.30.3：

- `pnpm lint`、`pnpm typecheck`（TypeScript 7.0.2）通过；`pnpm test` 8 项通过（0.7 s）；`pnpm build` 通过。
- `pnpm exec playwright test` 1 项通过（3.7 s）。
- 用 `--core=D:/Resonance/target/debug/resonance-core.exe` 启动，标题栏显示「核心 resonance-core 0.1.0」。
- `pnpm dev` 2 s 内出现标题为 NextEDA 的窗口。
- `pnpm dist` 出 `NextEDA Setup 0.1.0.exe`，121,621,192 字节；fuses 读出 RunAsNode、EnableNodeOptionsEnvironmentVariable、EnableNodeCliInspectArguments 为 Disabled，asar 完整性校验和只从 asar 加载为 Enabled；`dist/win-unpacked/NextEDA.exe` 启动 6 s 后窗口仍在。
- 没验：安装包没在干净机器上装过；1.25 / 1.5 倍缩放和深色没看（骨架只有一条标题栏）。

### 实现记录（#7）

2026-12-08，Windows 11、Node 24.10.0、pnpm 10.30.3，叠在已 rebase 到含 #19 的 main 的 #39 上：

- `pnpm lint`、`pnpm typecheck` 通过；`pnpm test` 19 项通过（后补「不认识的请求和通知」一项，共 20 项），连跑 4 次都过（约 3 s，其中剧本测试各 0.4–0.8 s，花在 mock 的流式间隔上）；`pnpm build` 出 `out/main/mock-core.js`。
- `pnpm exec playwright test` 1 项通过（2.4 s）：真窗口里主进程借 Electron 自带的 Node 拉起 mock，标题栏显示「核心 mock-core 0.1.0」。
- 类型约束：把 mock 的终态写成 `rejected`、把 `turnId` 写成 `turn`，`tsc` 分别报 TS2322，改回后通过。
- `electron-builder --dir` 后列 `app.asar`：只有 `out/main/index.js`、预加载和渲染层，没有 `mock-core.js`。
- 关了 RunAsNode 的 `NextEDA.exe` 带 `ELECTRON_RUN_AS_NODE=1 -e "console.log(42)"` 启动：没输出 42，5 s 后进程还在并开出 NextEDA 窗口，说明安装包里借外壳跑 mock 会再开一个应用，所以 `app.isPackaged` 时直接拒绝 `--core=mock`。
- 没验：`pnpm dev -- --core=mock` 没看界面（和 `out/` 走同一段主进程代码，只差渲染层地址）；安装包里 `--core=mock` 的提示文字没看（fuses 关了调试口，Playwright 连不上）；Linux 上没跑。

### 补验（#7，2026-12-08）

Windows 11、Node 24.10.0、pnpm 10.30.3、Electron 45.6.1（自带 Node 24.23.0）：

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 开发模式接 mock | `pnpm dev -- --core=mock --remote-debugging-port=9333`，CDP 连上截图 | 标题栏「核心 mock-core 0.1.0」，1.5 倍缩放下清晰；控制台只有 Electron 的「Insecure Content-Security-Policy」警告（开发模式按设计不加 CSP，打包后不出现），无错误；主进程输出无错误 |
| 剧本走打包产物 | `pnpm exec playwright test`（新增 `e2e/mock-session.spec.ts`） | 5 项通过（5.0 s）：正常 1.4 s、被拒 1.1 s、出错 0.4 s、等审批时取消 1.0 s，外加原来的外壳检查。把 `out/main/mock-core.js` 挪走后 4 条剧本全部失败（`Cannot find module`），说明测的确实是打包产物 |
| 安装包里给 `--core=mock` | `electron-builder --win dir --x64` 后 `dist/win-unpacked/NextEDA.exe --core=mock --remote-debugging-port=9334`，CDP 连上截图 | 标题栏「▲ 核心没连上：安装包不带 mock 核心」，控制台无错误；按设计不起 mock 子进程（fuses 关了 RunAsNode，见 `docs/PITFALLS/desktop.md`）。fuses 读数同 #6 |
| Linux | WSL2 Debian 13.6（内核 6.18.33.2）、官方 Node 24.10.0 压缩包（SHA-256 核对过）、corepack 给的 pnpm 10.30.3，在 WSL 自己的文件系统里从 `origin` 克隆 `claude/7-mock-core` | `pnpm install --frozen-lockfile` 锁文件一致；`lint`、`typecheck` 通过；`test` 20 项通过（3.0 s）；`build` 通过。`playwright test` 第一次超时：Electron 在测试里才下载，超过 30 s；下好后用 WSLg 的显示（`DISPLAY=:0`）重跑通过。`2137cd5` 上整套重跑：`test` 20 项通过，`playwright test` 5 项通过（4.6 s），含打包 mock 的四个剧本。没有 sudo，装不了 xvfb，所以没在虚拟显示下跑；`ci-desktop` 的 Ubuntu 作业仍不跑真窗口 |

截图只留在本机（不进仓库），路径和看到的内容写在 #46 的评论里。

### 转正复验（#7，2026-12-08）

#39 合入后用 `git rebase --onto origin/main 779b38f` 把 #46 自己的 8 个提交迁到 `b34648c`（含 #39、#47、#49），整段重跑：`pnpm install --frozen-lockfile` 锁文件一致；`lint` 25 个文件 0 问题；`typecheck` 零错误；`test` 20 项通过（3.1 s）；`build` 通过；`playwright test` 5 项通过（4.6 s），其中打包 mock 的四个剧本：正常 1.6 s、被拒 1.0 s、出错 0.4 s、等审批时取消 0.9 s。


## M1 Rust 核验引擎（#5）

运行 `cargo test --locked -p nexteda-verify`。测试重放 #37 的十组四态快照、校验出处和定位，覆盖 D51 闸门、豁免、距离采样缺失或非法、改位号与单对增量重算。用测试计数确认两条规则共享一次推导。

Windows 和 WSL Debian 上用 Rust 1.96.0 通过 fmt、Clippy 和 25 项工作区测试，3 项标记忽略。Windows 重新生成两端协议产物，与提交逐字节一致。用包维护方本地提交 `10915ea` 实测 Rust 导入两份知识包共 5 条。四种 SARIF 结果通过 [OASIS SARIF 2.1.0 Schema](https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json) 校验，非法 kind 与 level 均被拒绝。真实工程抽取未验证。

规则参数的三个反例可单独运行 `cargo test --locked -p nexteda-verify --test engine registered_check_rejects_`。在 Windows、Rust 1.96.0 上，临时将 `pack.rs` 中的事实编号校验条件替换为 `false`，测量事实和适用性事实两项失败。恢复后将样例阈值校验条件替换为 `false`，只有通过样例低于限值一项失败。三次失败均检出本应拒绝的包进入逐规则核验。恢复源码并核对文件哈希后，工作区格式、Clippy 和锁定测试通过，共 30 项通过、5 项按原标记忽略。

### 签核闸门成员

Windows 上运行 `cargo test --locked -p nexteda-verify --test engine gate`。夹具覆盖同一报告内的四组成员、有效豁免、阻断级和警告级数据不足、缺规则目标、没有启用包和旧报告缺字段回读。Rust 1.96.0 的格式、Clippy 和工作区测试通过，共 36 项通过、5 项按原标记忽略。与 #96、#97 和 #99 的临时合并树无冲突。

为闸门成员改动对照 `7caa415`，在同一台 Windows 机器上交替运行下节的 release 基准各三次。首次核验中位数 82.85 → 74.78 ms，重复核验中位数 66.43 → 60.17 ms。两版各轮范围重叠，夹具的 8,192 条发现均通过。

### Release 基准

运行 `cargo test --release --locked -p nexteda-verify --test engine benchmark_verification -- --ignored --exact --nocapture`。4,096 对网络各有一个距离采样，跑两条规则，得到 8,192 条发现。加载包和构造快照后计时，每次执行取五轮首次与重复核验的中位数。全量一致性检查、报告序列化和快照抽取在计时外；核验内部的哈希编码仍计时。

在 i9-13980HX 的 Windows release 构建上，修复前 `f509beb` 加同一基准夹具与修复后版本交替各运行五次。首次中位数 113.52 → 97.91 ms，重复中位数 91.54 → 77.88 ms。

按 `check` 分派的改动用 Rust 1.96.0 在同一台 Windows 机器上对照 `fd185c8`，交替执行两版 release 基准各五次。首次中位数 76.41 → 78.15 ms，重复中位数 64.79 → 63.70 ms。两版各轮耗时范围重叠。

### D60 试验推导器

2026-12-10，Windows 11（10.0.26300）、i9-13980HX、Rust 1.96.0（x86_64-pc-windows-msvc）。同步主干 `938079c` 后，工作区 fmt、Clippy 和锁定测试通过：80 项通过、5 项按原标记忽略；桌面与侧车协议重新生成到空目录后二者都无差异。同步未改变两版基准涉及的核验源码或锁文件。`cargo test --locked -p nexteda-verify` 覆盖 `Pair`、`Facts` 和规则包 JSON 文本往返的四态回归，拒绝推导器 ID 未知、版本不符或缺声明；计数验证两条规则共享一次推导、重排复用、改采样和签核重推。十组既有夹具的报告 JSON 和 SARIF 依夹具顺序交替拼接，拆分前后 SHA-256 均为 `ce6f25d59d1186c76079cfbecefb2f91e00ce6feb8b75c89158a79d44315a769`；覆盖状态、出处、余量和原快照/块哈希。

两版都按上节 `benchmark_verification` 命令在同一 D 盘工区构建，保留拆分前 `f15271a` 的 release 测试可执行文件后再构建新版，不用别的工区的 `target`。按相同参数直接启动两版测试程序，各跑 10 次：前五对先启基线，后五对先启新版。每次均核对 8,192 条发现和全量签核一致性。下表是每次程序输出的五轮中位数，单位 ms（首次 / 重复）。

| 对次 | 先启动 | 拆分前 | 拆分后 |
| --- | --- | ---: | ---: |
| 1 | 基线 | 71.35 / 58.27 | 68.24 / 55.32 |
| 2 | 基线 | 70.23 / 57.90 | 70.22 / 56.55 |
| 3 | 基线 | 72.07 / 56.89 | 69.99 / 56.83 |
| 4 | 基线 | 70.44 / 57.14 | 68.47 / 55.57 |
| 5 | 基线 | 69.54 / 56.63 | 68.53 / 55.59 |
| 6 | 新版 | 70.09 / 59.16 | 66.95 / 57.07 |
| 7 | 新版 | 66.14 / 53.15 | 68.63 / 56.96 |
| 8 | 新版 | 66.57 / 57.99 | 70.68 / 54.94 |
| 9 | 新版 | 67.18 / 57.07 | 66.20 / 52.46 |
| 10 | 新版 | 70.29 / 57.95 | 68.08 / 54.32 |
| 中位数 | — | 70.16 / 57.52 | 68.50 / 55.58 |

两版耗时范围重叠；本夹具未观察到中位数回退，不据此宣称提速或外推真实板。新增 JSON 文本往返只在测试中运行，原有哈希编码不变。

### D53 冻结基线

`cargo test --locked -p nexteda-verify --test engine baseline` 在 Windows 上两项通过。多目标夹具同时比较上次报告与导入时报告，覆盖新增、未变、实测退化、余量退化、证据丢失和已消失。另核对规则改版、稳定对象指纹、旧报告回读、SARIF 结果无重复，以及缺目标库存时全板结论仍为数据不足。
