# 嘉立创 CLI 适配器

`plugins/eda-jlceda` 的调研、实测和实现记录，2026-12-15 以后的。有哪些工具看 [`tool-surface/eda-jlceda.json`](../tool-surface/eda-jlceda.json)，怎么验看 [VERIFICATION](VERIFICATION.md)，坑看 [PITFALLS/eda](PITFALLS/eda.md)。

v0 时期（`4.1.123`，包名 `nexteda-eda`）的调研和实测原始记录不在这里，在 [archive/v0-legacy 的同名文件](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md)。那里的命令在 main 上跑不了。

启动时比对接口的口径（2026-12-25）：

- 比对没做完（超时、CLI 报错）和接口变了是两回事：前者报「没比完，什么都没运行，可重试」，读到的回答按可执行文件和版本行留在插件进程里，下次接着比；后者才报 drift。时间上限：MCP 路线 120 s，逐条 CLI 路线 360 s（2026-12-25 放宽：冷启动且机器忙时 180 s 不够）。插件进程重启后从头比，没有落盘。

## 证据的对象指纹（#357 第 3 步，2026-12-23；已撤，#588）

工具 `jlceda_object_fingerprints` 只给宿主用，在板子的副本上给器件、网络、过孔、铺铜算指纹。2026-12-30 连同代码一起删了，原因和替代办法见 [证据体系重构](证据体系架构重构.md#重新导出没变下游结论就还有效)。

## v2 Layer 2 标准 MCP 封装、宿主工作副本接入与视觉 Diff（#228，2026-12-14）

### 调研与实测依据

对应 [NextEDA v2 架构设计](架构设计.md)（L4）、[插件规范](插件规范.md)（第四节；v2 演进为 `pack` + `process` 两层活跃插件，`wasm` 保留为契约槽位）与 #228 决策 D1、D2、D5：

1. **只走官方 CLI 单一入口（已本机实测 `4.1.123.e61f456f`）**：实测将 `.eprj3` 移出 `D:\LCEDA\projects` 到任意 `<project>/hardware/<board>/` 仍可经 `lceda-pro open --path`、`invoke` 写入并 `save()` 落盘（`p1.esch2` `304 B → 595 B`，原根目录零残留）；`lceda-pro --mcp stdio` 缺少隔离副本/球权/回读保护，故绝不手写 `.eprj3` 源文件、绝不裸接官方 `--mcp`。（更正，2026-12-16，`4.1.128.eafc08c8`：原文「在 Windows 管道返回空」不对。它的 stdout 第一行是一个空行 `\r\n`，跳过后正常应答，见 [#232 调研](#232-解除-m0-限制与按能力域抗改版2026-12-16)。）
2. **常驻标准 MCP 进程通信开销实测**：采用官方 Rust SDK [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk) `3.13.0`（Apache-2.0，与 `crates/host` 共用工作区依赖），本机复测 debug 二进制经 Node.js stdio 客户端 5 轮×100 次 `jlceda_diff_snapshots` 往返中位数 **`0.285 ms`**（暖态 Rust 原生对照约 `0.092 ms`），可独立隔离外部软件而几乎无 IPC 负担。
3. **官方渲染导出 API 实测查询（`lceda-pro doc api`，2026-12-14，`4.1.123.e61f456f`）**：以下 3 个接口在官方帮助中均标注 `visibility: "beta"`，现已一并纳入 `templates/v1/api.json` 静态签名基线（共 **41** 个已审查方法签名，已于 2026-12-14 通过本机只读 `current_api_matches_the_reviewed_surface` 全量复核，耗时 73.35 s 零漂移）：
   - `eda.sch_ManufactureData.getSvgFile(fileName?)`（自 EDA `v4.1.23`，beta）：导出原理图 SVG（多图页返回 `.zip`）；
   - `eda.sch_ManufactureData.getPngFile(fileName?, { width, height })`（自 EDA `v4.1.23`，beta）：导出最高 4096 px 原理图 PNG（官方备注警示与 `getSvgFile` 多页同名 `schematic.zip`，需分别命名为 `schematic-svg` / `schematic-png` 并按 ZIP 魔数 `PK\x03\x04` 与压缩包成员校验保留真实扩展名防覆盖）；
   - `eda.pcb_ManufactureData.getPdfFile(fileName?, ...)`（自 EDA `v4.1.68`，beta）：导出 PCB PDF（亦可能返回 `.zip`）。
4. **SDK 去耦合**：将 EDA 领域类型（`PartIdentity`、`SupplierRef`、`AdapterOperation`、`AdapterFailure`、`AdapterError`）迁回 `plugins/eda-jlceda/src/types.rs`，保持 `crates/plugin-sdk` 仅承接通用插件清单、权限、签名与六级证据契约。

### 关键实现

- **Layer 2 标准 MCP 二进制（`nexteda-eda-jlceda`：`src/mcp.rs` + `src/main.rs`）**：提供 `jlceda_probe`、`jlceda_inspect_api_drift`、`jlceda_read_board`、`jlceda_check_design`、`jlceda_apply_changes`、`jlceda_export_manufacturing`、`jlceda_render_visuals`、`jlceda_diff_snapshots` 共 8 项工具，全部标注 `EvidenceSource::Tool` 与 `ToolAnnotations`（写入输出文件的 `jlceda_render_visuals` 与 `jlceda_export_manufacturing` 均为 `readOnlyHint: false`），校验参数白名单并串行化 CLI 调用；`jlceda_read_board` 复用单次 `observe()` 读取、`jlceda_apply_changes` 复用写后强制重开回读结果，错误统一以 `structured_error` 返回（`OutcomeUnknown` 保留 `status: "unknown_outcome"`、`doNotReplay: true` 与附带 `Observation` 摘要）。
- **接入宿主工作副本并去除重复锁/账本**：新增 `Adapter::connect_ephemeral`（使用临时运行态目录，不再向用户项目写第二份 `adapter.lock` / `transactions.jsonl`）与 `Adapter::open_workcopy`（直接打开 Rust 宿主创建的隔离单清单 `.eprj3` 工作副本，严格拒绝相对路径、`..` 穿越、符号链接/重解析点祖先目录及多 `.eprj3` 混杂目录，不再向用户 `hardware/` 旁复制 `nexteda-*` 目录）。
- **无破坏小版本兼容放宽（`src/process.rs` + `src/drift.rs` + `src/session.rs` + `templates/v1/target.js`）**：精确匹配 `4.1.123.e61f456f` 直接放行（`ExactMatch`）；遇到 `>= 4.1.123` 且主版本仍为 4 的新版时自动执行全量 41 项静态 `doc api` 签名比对（主版本变化，如 `5.x`，直接拒绝：签名相同不代表行为和文件格式不变，要重新审基线，2026-12-15 定）——仅当 `changed_signatures`、`unavailable` 与已审查类方法 `unlisted` 均为空时以 `CompatibleWithWarning` 放行，并在 `session.rs` 与 `target.js` 中按点边界精确核对已验证版本（拒绝 `4.1.12` 截断前缀误匹配；写后仍强制重开回读守底线），否则阻断。
- **双层改动对照（`src/diff.rs` + `src/export.rs` + `templates/v1/render.js`）**：`compute_semantic_diff` 输出器件（料号 `supplier_part`、`supplier`、`subPart` 与原理图坐标；回读快照不含值与封装字段，换值或换封装体现为料号变化）、放置、原理图与 PCB 网络、过孔（含 `viasModified`）的确定性语义 Diff，并对 `1e-9` 浮点抖动与非对象/非字符串异常载荷做边界保护；`Adapter::render_visuals` 通过 `openDoc` 轻量切换页签导出渲染图，建目录前先校验输出路径不落入工程树且非符号链接/重解析点，核验单页 SVG/PNG/PDF 魔数与多页 ZIP 成员后原子落盘。

### 验证范围与未验证边界

- **已验证（离线 + 跨进程 stdio MCP + 本机只读 `doc api`）**：`cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked`（含 `diff::tests`、`process::tests`、`drift::tests`、`export::tests`、`project::tests`、`api_drift.rs` 与 `mcp_server.rs` 真实 `nexteda-eda-jlceda mcp` 子进程全链路）、`nexteda-host plugins target/plugins` 清单 SHA-256 校验、`node --test plugins/eda-jlceda/tests/single_units.cjs`（6 项模板单测），以及本机 `4.1.123.e61f456f` 实机只读 `current_api_matches_the_reviewed_surface`（41 项签名零漂移，73.35 s）。
- **未验证**：国际版、macOS/Linux 真机；多图页原理图（`getSvgFile` / `getPngFile` 返回 ZIP）只经 mock CLI 覆盖；未来主版本 `5.x` 只验证了被拒绝（mock CLI），重新审基线的流程未做。

### 审查实测（PR #231，2026-12-15，本机已自动升级到 `4.1.128.eafc08c8`）

- **新版兼容放行（真机）**：`jlceda_probe` 返回 `compatible_with_warning`：41 项已审签名零变化，新增 7 项（`SCH_SourcePrimitiveComponent.addCbbCircuitFromFile` 等），19 个顶层类型不再列出（全为 `IPCB_3DPreview*` 等未使用类型）。新版首次连接要跑完整静态比对，实测 **64.8 s**；同一 MCP 服务进程内第二次只需 **3.3 s**（复用比对结果，按 CLI 路径与 `--help` 首行作键）。常见 MCP 客户端默认 60 s 请求超时，首个调用仍可能超时，见 PR #231 审查评论。
- **宿主式工作副本全流程（真机）**：`live_mcp_runs_every_tool_on_a_host_style_workcopy` 把临时工程复制到 `%TEMP%\…\.nexteda\workcopy\run-1\hardware\<name>\`（不在编辑器项目根下），经 `nexteda-eda-jlceda mcp` 子进程依次跑 probe、read、check、render、apply（两只 C25804 电阻 + `M0_LINK` 网络，带改前/改后渲染）、再读、diff、export：语义 Diff 为 `partsAdded`/`placementsAdded` = `R1,R2`、原理图与 PCB 网络各新增 `M0_LINK`，与再读后 `jlceda_diff_snapshots` 结果一致；改后原理图 PNG 2048×701、SVG 6.7 KB、PCB PDF 266 KB；空板 PNG 只有 20×20（`getPngFile` 按内容裁切）；制造导出 4 份文件且网表含 `R1.2 R2.1`；源工程逐字节未变。全程 507 s（含 fixture 的两次完整 API 比对）。
- **渲染输出**：每次渲染写进 `outputDir` 下新建的 `nexteda-render-*` 目录，不覆盖已有文件，任一产物校验失败整个目录丢弃；PCB PDF 失败时返回编辑器给出的原因 `pcbPdfError`，不再吞掉。

## #232 解除 M0 限制与按能力域抗改版（2026-12-16）

用户 2026-12-16 原话：「提吧，我们这边也做好」「然后我们这边要全力推进开发了」。本机嘉立创已自动升级到 `4.1.128.eafc08c8`（半离线），下文以本机实测为准；issue 里 `4.1.123` 的数字只作参照。

### 调研：issue 说法逐条核对

| issue 说法 | 本机核对（Windows，`4.1.128.eafc08c8`） | 处理 |
| --- | --- | --- |
| `--mcp stdio` 首行多吐一个空行，跳过后可正常通信 | 属实。stdout 第一行是 `\r\n`；`initialize` 返回 `serverInfo {name:"JLCEDA Pro", version:"4.1.128.eafc08c8"}`；工具 3 个：`lceda-pro.help`、`lceda-pro.discover`、`lceda-pro.call`。本文 #228 一节「在 Windows 管道返回空」的旧结论已更正。 | 更正文档 |
| 单进程 `--mcp stdio` 做静态 `doc api` 探测，比逐次起 CLI 快 6.5–10.3× | 同一份 66 次查询（目录 1 + 类 24 + 方法签名 41，即 `api.json` 的全部基线）：逐次 CLI 65.17 s，单进程 MCP 11.84 s（含初始化 0.7 s），快 5.5×。MCP 回的是 `content[0].text` 里的 `{"ok","path","data"}`，不是 CLI 的 `value`；65 项 `data` 与 CLI 的 `value` 序列化后逐字相同，目录那 1 项只差某条类型注释的 2 个字符，714 个类型名完全相同。 | 采纳，PR 1 |
| 单个非核心域签名变更只降级对应工具，不全盘拒连 | 现状：`ApiDrift::is_breaking` 只要已审类里有方法不再列出（包括模板根本没调用的）、或任一签名变化，就整个拒连。 | 采纳，PR 1 |
| 主版本跃升（如 `5.x`）默认只读保护并提示用户确认 | 与 2026-12-15 的决定不一致：主版本变化直接拒绝，等人重新审基线（#244，用户原话见 #228）。 | 不采纳，维持拒绝 |
| Linux 启动 `lceda-pro` 要 `env_remove("ELECTRON_FORCE_IS_PACKAGED")` | Windows 上设 `ELECTRON_FORCE_IS_PACKAGED=true`（另试 `ELECTRON_RUN_AS_NODE=1`）跑 `--help`、`doc api` 均正常；没找到 issue 说的社区出处。 | 暂不加，等 Linux 复现或出处 |
| 引入 `mode query` 识别 `OFFLINE`/`HALF_OFFLINE`/`ONLINE`，不在 `target.js` 硬要求半离线 | 本机返回 `{"mode":"HALF_OFFLINE"}`，帮助写 offline / half_offline / online。硬要求半离线的不止 `target.js`：`process.rs::checked_endpoint` 和 `create.js` 也要求。 | PR 3 一起改 |
| `invoke --args` 受 Windows 约 32 KB 命令行上限限制 | `invoke --help` 原文写明此上限，超限在起进程时报 `ENAMETOOLONG`、没有 JSON 包络；`--args` 只能走命令行，`--code-file` 可读文件。 | PR 3：参数写进代码文件 |
| 热会话复用把 294 器件板的读取从 14.3 s 降到 1.07 s | 不符（2026-12-17 复测，官方 4 层参考板 294 器件的临时副本）：同一会话里本适配器的读模板第一次 17–19 s、之后 6–8 s（脚本本身 5.8–6.4 s），不是 1.07 s；开会话加等工程树约 12–16 s。经 MCP 的 `jlceda_read_board` 原来每次 50–52 s，见下方 PR 2 实现记录。 | PR 2 按实测做，见实现记录 |
| 选型、`SCH_Source*`、PCB 命令组等新接口的耗时与行为 | 未复测。 | PR 4 动手前逐项复测 |

### 方案：拆成四个 PR

1. **PR 1 · 按能力域门控 + 单进程静态探测**（本节下方「实现记录」）
   - 范围：`plugins/eda-jlceda/src` 与测试；不改 JS 模板，不改 MCP `tools/list`（工具名、描述、参数不变，宿主钉住的摘要不变），工具输出只增字段。
   - 能力域从模板文件推出，每域的方法集合是这些源码里 `eda.<字段>.<方法>(` 的直接调用，运行时从随二进制编译的模板源码解析，不另外手写清单：
     `core_session`（`target.js` + `common.js`，所有打开工程的工具都要）、`project_create`（`create.js` + 编辑器环境查询）、`check_design`（`check.js`）、`schematic_write`（`edit.js`）、`export_mfg`（`export.js`）、`render_visuals`（`render.js`）。测试保证每个基线签名至少属于一个域、每个模板的直接调用都在基线里。
   - 某域降级（`degraded`）的条件：它调用的方法签名变了、方法不再列出，或方法所在的类不在目录里。新增的方法、模板没调用的方法不再列出，不降级，报告里照列。
   - `core_session` 降级：和现在一样拒连。其它域降级：照常连接，`compatibility` 带能力矩阵，用到该域的工具在开会话、写盘之前返回 `unsupported`（`doNotReplay:false`）并列出原因，其它工具照常用。精确匹配基线构建时全部可用，不跑比对。
   - 静态比对先走单进程 `lceda-pro --mcp stdio`，只发 `doc.api` 查询；跳过空行，`serverInfo.version` 必须等于 `--help` 首行的构建。任何一步失败（起不来、超时、版本不符、`isError`、`ok:false`、解析不了）就整轮改回逐次起 CLI，不把两种来源的结果混在一次报告里。单次请求预算沿用 30 s；整轮预算 MCP 60 s（实现时定，见实现记录）、逐次 CLI 沿用 180 s。
   - 验收：fmt、clippy、全量测试全绿；mock CLI 覆盖非核心域漂移只拒对应工具且不派发编辑、核心域漂移拒连、矩阵输出、MCP 路径不再起 `doc` 子进程、首行空行、版本不符或中途退出回退逐次 CLI、请求超时杀进程；每条新检查做变异对照；本机 4.1.128 实测首个 `jlceda_probe` 低于常见 MCP 客户端的 60 s 请求超时。
2. **PR 2 · 热会话租约**：同一工作副本的只读调用复用一个无头会话，空闲超时回收、进程退出时关闭、崩溃后按文件锁识别孤儿租约再关。复用前核对会话仍在（`origin:"cli"`、会话 ID、renderId、路径一致）、没有别的窗口开着这个副本、副本文件清单哈希没变，任一不符就关掉重开。写入照旧关窗重开回读，不拿写入用的会话交付。先在官方 4 层参考板的临时副本上复测冷热读耗时再定是否值得。
   - 实测后的调整（2026-12-17）：会话开着时宿主删工作副本，编辑器约 2 s 后在原路径写出一个自己占着的 SQLite 文件，所以**默认只在一次调用内共用会话、调用结束就关**；跨调用保留改为显式打开（`NEXTEDA_EDA_WARM_IDLE_SECS`），要等宿主在删副本前先通知插件关会话（需要宿主配合，另提）。
3. **PR 3 · 解除 M0 限制**：多图页按 `pageName` / `pageUuid` 寻址、不指定时列出图页；`mode query` 三态，离线模式禁用要联网的能力并说明；工程身份改用 `projectId` + 副本路径；取消 3 项 / 472 字节上限，动作参数写进代码文件绕开 32 KB；工程树水合分阶段有界等待。按「单 PR 一件事」拆小：3a 只开宿主工作副本里的工程（#228 缺口 1，PR #279）；3b 参数改走代码文件、取消 3 项 / 472 字节上限（本节下方）；其余几项排在 PR 4 用得到的工具之后。
   - 新增候选（PR 2 实测得出）：会话、`invoke` 等编辑器命令也改走常驻的官方 `--mcp stdio`（`lceda-pro.call`，路径如 `session.list`）。每次起 `lceda-pro` 子进程要 0.9–1.4 s，经 MCP 的 `session.list` 只要 0.06–0.07 s；参数走 JSON-RPC 也就没有 32 KB 命令行上限。要先逐个核对 `invoke`、`open`、`session.close` 的输入字段与错误信封。
4. **PR 4 · 新工具**：`jlceda_search_parts`、`jlceda_apply_schematic`、`jlceda_apply_pcb`（命令组回滚）、`jlceda_read_ratlines`。每个接口先在本机复测签名与行为再进基线；改 MCP 工具面，挂 `contract`。一个工具一个 PR，按垂直切片用到的先后排：4a 选型搜索（本节下方），然后原理图、PCB 与飞线。

插入一项：**运行目录接入**（`contract`，小 PR，先于 PR 2 做）。依据是主会话 2026-12-16 的决定：「运行目录接入单独提一个小的 contract PR，并且先做」。约定见 [插件规范第六节](插件规范.md#六运行目录permissionsoutput--run-dir)（#248），实现记录在本节下方。排期：milestone「v2-M1 全栈接通」12-20，「v2-M2 垂直切片 1」12-25（用户要求 12-31 前做完开发）。PR 4 是垂直切片 1 画真实原理图和 PCB 的前提；时间不够时，先做切片用得到的工具。

跨平台 CLI 探测（Windows 注册表、macOS `.app`、Linux AppImage）本机只能测 Windows，排在 PR 3 之后。能力状态与 #235 的多 EDA 规范同名：本期只用 `available`、`degraded`；`unsupported`（这个版本或模式根本不提供，比如离线模式下的在线查库）随 PR 3、PR 4 引入。

### 实现记录：PR 1 按能力域门控与单进程静态比对（#247）

**代码**

- `src/capability.rs`：6 个能力域，模板源码常量也集中在这里，调用点改用这些常量，所以比对用的源码就是实际发给编辑器的源码。`direct_calls` 提取 `eda.<字段>.<方法>` 直接调用并映射成 `CLASS.method`（`sch_Drc` → `SCH_Drc`），前面紧挨标识符或 `.` 的（`jlceda.pcb_X`、`x.eda.pcb_Y`）不算。`project_create` 除了 `create.js` 还包括 `project_roots` 的编辑器环境查询（`session.rs::ENVIRONMENT`）。`virtual_open.rs` 只在测试里编译、从不发给用户工程，不归任何域。
- `src/drift.rs`：`ApiDrift::state_of` / `capabilities` 按域判定；`is_breaking` 改成「任一域降级」，旧调用方语义不变。报告新增 `via`（`mcp_stdio` / `cli`），改走 CLI 时另有 `mcpFallback`（完整错误链，含查询参数和官方错误码，不含本地路径）。
- `src/doc_server.rs`：起一个 `lceda-pro --mcp stdio` 子进程，读线程把输出逐行送进通道，每次请求都有超时。只发 `lceda-pro.call` 的 `doc.api`，服务对象不交给任何调用方，所以碰不到 `invoke` 和编辑器会话。跳过空行和服务端通知；`serverInfo.version` 必须等于 `--help` 首行的构建；`isError`、`ok:false`、`path` 不是 `doc.api`、内容不是恰好一个文本项，都算失败，并保留官方错误码（如 `DOC_QUERY_FAILED`）。析构时关 stdin，等 2 s，还没退就杀掉。
- `src/process.rs`：`core_session` 降级仍然拒连，错误里仍有 `breaking API drift`，后面接 `in core_session: <原因>`；其它域降级照常连接，`compatWarning` 日志带 `degraded`。新增 `capabilities()`（精确匹配基线时全部 `available`），以及 `require()`：返回 `AdapterError::Unsupported`，`operation` 取该域对应的操作。
- 门控分两层，都在开会话、写日志之前：MCP 工具在 `open_workcopy` 之前检查（`jlceda_apply_changes` 带 `renderDir` 时还要求 `render_visuals`）；适配器的公开入口 `project_roots` / `create`、`check_design`、`apply`、`export`、`render_visuals` 再查一遍。检查放在 `read_failure`、`Failed` 包装的外面：anyhow 的 `downcast_ref` 取最外层的 `AdapterError`，放在里面会被改成 `failed`。
- `src/mcp.rs`：`jlceda_probe`、`jlceda_inspect_api_drift` 的输出加 `capabilities`；其它工具的 `compatibility` 摘要在 `compatible_with_warning` 时加 `degraded` 列表（没有降级为空列表）。工具名、描述、参数 schema 都没变，宿主 `mcp-pins.json` 钉的摘要不受影响，所以不挂 `contract`。
- 工作副本流程没变：拒绝发生在打开副本之前；能力可用时，读、核、改、导出、渲染走的是原来的代码。

**取舍**

- MCP 整轮预算 60 s，是本机实测 11.84 s 的 5 倍，也低于常见 MCP 客户端的 60 s 请求超时。超时或出任何错，都把 66 次查询改用逐次 CLI 全部重跑（整轮 180 s），不在 MCP 已经答过的部分上补查，一份报告只有一种来源。
- 目录里不再列出的类型名，以及模板没有调用的方法，报告里照列，但不降级任何域。本机 4.1.128 比基线少了 19 个 `IPCB_3DPreview*` 类型名，属于这种情况。
- 能力状态这次只有 `available` 和 `degraded`；`unsupported`（这个版本或模式根本不提供）留到 PR 3、PR 4。

**测试**（`tests/fixtures/mock_lceda.rs` 是同一个 mock CLI，既按进程回答 `doc api`，也作为 `--mcp stdio` 服务回答；模式文件模拟各种故障）

- `drift::tests::only_capabilities_that_call_a_drifted_method_degrade`：没人调用的方法不再列出 → 不降级；`catalog_only` → 全部降级；`importChanges` 签名变 → 只有 `schematic_write`；`getStackup` 不再列出 → 只有 `check_design`；`DMT_EditorControl` 类不在目录 → `core_session` 降级，`project_create` 不受影响。
- `drift::tests::baseline_and_capabilities_cover_each_other`：每个域的直接调用都在基线里，每条基线签名至少被一个域用到。`capability::tests`：映射规则和每个域都有调用。`doc_server::tests::a_silent_server_times_out_and_is_killed`：100 ms 超时，总耗时低于 2.9 s（不杀进程时要等 3 s）。
- `api_drift`：`newer_build_is_compared_over_one_mcp_server`（只起 1 个 `--mcp` 进程、0 个 `doc` 进程）；`a_misbehaving_mcp_server_falls_back_to_one_process_per_query`（起不来、版本不符、答 3 次后退出、`DOC_QUERY_FAILED` 四种，各自回退并记下原因，逐次 CLI 查询数等于基线总数）；后来在 Ubuntu CI 上间歇失败（#276，run 50042805551）：服务一起来就退出时，写 `initialize` 报 `Broken pipe` 和读到输出结束谁先发生要看调度，测试只认后一种。已从根上改：写失败、读失败、读到输出结束这三种情况，都先等子进程退出（最多 2 s），退出了就统一报「MCP doc server exited before answering <方法> (<退出状态>)」，没退出才报原来的错误。单测 `a_server_that_exits_is_reported_the_same_whichever_pipe_breaks_first` 分别固定两种顺序（先等子进程退出再写；子进程读一行再退出），再让一起来就退出的服务连起 50 次；去掉写路径或读路径的这项处理，这个测试都会失败。`drift_outside_the_core_degrades_only_that_capability`；`degraded_entry_points_refuse_before_any_editor_call`（5 个公开入口各被拒为 `Unsupported`，`operation` 正确，mock 没有收到任何进程调用）。
- `mcp_server`：`newer_build_api_scan_runs_once_per_server_not_per_tool_call`（两次 probe 只起一次 `--mcp`）；`a_degraded_capability_refuses_its_tools_before_opening_the_project`（`probe` 的能力矩阵和原因；`apply_changes`、`check_design`、带 `renderDir` 的 `apply_changes`、`export_manufacturing`、`render_visuals` 都返回 `unsupported`、`doNotReplay:false`，mock 没有 `open`；同一构建上 `read_board` 照常可用，`compatibility.degraded` 正确）。

**变异对照**（临时去掉一处检查，重新编译，跑对应测试，再改回；23 处全部被测试抓到）

| 去掉的检查 | 失败的测试 |
| --- | --- |
| MCP 跳过首行空行 | `newer_build_is_compared_over_one_mcp_server` |
| `serverInfo.version` 必须等于 CLI 构建 | `a_misbehaving_mcp_server_falls_back_to_one_process_per_query` |
| `isError` / `ok` / `path` 检查 | 同上（原因里没有 `DOC_QUERY_FAILED`） |
| 析构时杀进程 | `doc_server::tests::a_silent_server_times_out_and_is_killed` |
| 请求超时（改成无限等待） | 同上 |
| MCP 失败回退逐次 CLI | `a_misbehaving_mcp_server_falls_back_to_one_process_per_query` |
| 4 类降级原因（只比了目录 / 类不在目录 / 方法不再列出 / 签名变化），逐条去掉 | `drift::tests::only_capabilities_that_call_a_drifted_method_degrade`（4 次都失败） |
| `core_session` 降级拒连 | `drift_outside_the_core_degrades_only_that_capability` |
| `project_create` 漏算环境查询 | `drift::tests::baseline_and_capabilities_cover_each_other` |
| `direct_calls` 跳过 `x.eda.` 前缀 | `capability::tests::direct_calls_map_fields_to_classes_and_skip_lookalikes` |
| MCP 层 5 处门控（改图、改图带渲染、检查、导出、渲染），逐处去掉 | `a_degraded_capability_refuses_its_tools_before_opening_the_project`（5 次都失败：适配器层仍会拒，但已经打开了副本） |
| 适配器层 5 处门控（`check_design`、`apply`、`export`、`render_visuals`、`project_roots`），逐处去掉 | `degraded_entry_points_refuse_before_any_editor_call`（5 次都失败） |

**真机**（Windows 11，`4.1.128.eafc08c8` 半离线；前两条只查 `doc api`，不打开工程；第三条只动夹具新建的临时工程）

- 调试版 `nexteda-eda-jlceda mcp --cli D:/lceda-pro/lceda-pro.exe` 跑 `jlceda_probe`：第一次 15.71 s（含 MCP 比对与启动编辑器服务），同一服务进程第二次 2.92 s（复用比对结果）。`via:"mcp_stdio"`，没有回退；签名变化 0、类缺失 0，新增 7 个名字，目录少了 19 个 `IPCB_3DPreview*` 类型名；6 个域全部 `available`。改动前同一轮比对走逐次 CLI 要 65.17 s（见上文调研）。
- 只跑 MCP 文档查询（初始化 0.68 s，一次签名查询 0.37 s）后关 stdin，服务 0.24 s 内退出码 0，没有残留进程。`jlceda_probe` 之后留下的 4 个 `lceda-pro.exe`（`--owner` 及其 GPU、网络、崩溃上报子进程）是连接检查里的 `mode query` 拉起的编辑器服务，`main` 上原来就这样；单独跑 `doctor` 不会拉起（`connected:false`）。测完 `session list` 里没有打开的会话，用官方 `lceda-pro stop` 停掉，恢复到测试前没有进程的状态。
- `NEXTEDA_EDA_CLI=D:/lceda-pro/lceda-pro.exe cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp -- --ignored --nocapture`：夹具新建唯一命名的临时工程，复制到临时目录里的宿主式 `.nexteda/workcopy/run-1/`，经 MCP 跑全部 8 个工具（probe、读、检查、渲染、改图带前后渲染、导出等），全部通过，用时 364.90 s（PR #231 审查时 507 s，差额主要是比对改走 MCP）。各工具的 `compatibility.degraded` 都是空列表，改图语义 Diff 为新增 R1、R2 和网络 `M0_LINK`。夹具工程测后已删除，源工程字节不变，会话全部关闭。

### 实现记录：运行目录接入（#232，PR #266）

**调研**

- rmcp 3.13 在调用 `call_tool` 之前，就把请求的 `_meta` 移进 `RequestContext.meta`（`service.rs` 里 `std::mem::swap(&mut meta, request.get_meta_mut())`）。所以要从 `context.meta` 取，`CallToolRequestParams.meta` 这时已经是空的。
- 宿主那一侧的约定（`crates/host/src/runs.rs`，#248）：每次调用新建一个空目录，用 `/` 分隔，不带 `\\?\` 前缀；客户端自己带的同名键由宿主丢掉后重写。

**做法**（`src/output.rs`，`src/mcp.rs`）

- 清单 `permissions` 加 `"output": "run-dir"`。清单不在 `contentSha256` 范围内，内容哈希不变。
- 运行目录必须是绝对路径，必须是已存在的普通目录（`symlink_metadata` 下，链接和联接点都不算目录），并且必须是空的；任何一条不满足就拒绝，什么都不写。要求是空目录，是为了防止被错指到用户目录后在里面写文件。
- 宿主给了运行目录时：
  - `jlceda_export_manufacturing`、`jlceda_render_visuals` 写进运行目录。
  - `jlceda_apply_changes` 用新参数 `render: true` 请求前后渲染，分别写进 `before/`、`after/` 子目录。
  - 调用方同时给 `outputDir` 或 `renderDir` 就拒绝，不再另写一份。参数检查在起 CLI 之前完成。
  - 返回的路径相对运行目录，并带 `pathsRelativeToRunDir: true`。改图已经验证落盘之后，路径换算即使出错，也只在 `visuals` 里报错，不让调用方误以为没写成功而重放。
- 没收到这个键时和以前一样：`outputDir` 必填，`renderDir` 给了才渲染，返回绝对路径。`render: true` 不带 `renderDir`，以及 `render: false` 同时带 `renderDir`，都会被拒绝。
- 工具面的变化（所以挂 `contract`）：
  - `jlceda_export_manufacturing`、`jlceda_render_visuals` 的 `outputDir` 不再必填，描述里写明在宿主下省略。
  - `jlceda_apply_changes` 新增 `render`。
- 不写文件的工具忽略这个键。`jlceda_check_design` 的结果仍内联返回，没有改成写报告文件：规范第六节没有要求，结果的体量也还没测。
- 顺带更正 `mcp.rs` 模块注释里的「never uses `--mcp`」：#247 起只用官方 `--mcp` 查静态 `doc.api`。

**测试**

- `output::tests`（3 项）：
  - 有运行目录时用它，返回的路径变成相对路径；不在运行目录下的路径会报错，包括前缀相同的兄弟目录。
  - 不是空目录、不是目录、不存在、相对路径、不是字符串，都拒绝。
  - 改图渲染的 7 种参数组合。
- `mcp_server::the_host_run_dir_takes_the_place_of_caller_output_dirs`（mock CLI 新增渲染应答）：
  - 带 `_meta` 渲染：文件只写进运行目录，返回相对路径。
  - 运行目录用过一次后再用、与 `outputDir` 或 `renderDir` 同时给：都被拒绝，并且没有起任何 CLI 进程。
  - 不带 `_meta` 时缺 `outputDir`、`render: true` 不带 `renderDir`：都被拒绝；独立渲染照常返回绝对路径。
- 真机 `live_mcp_runs_every_tool_on_a_host_style_workcopy` 改为：改图（`render: true`）和导出都按宿主布局 `.nexteda/runs/eda-jlceda/<runId>/` 交运行目录；渲染工具仍用 `outputDir`，覆盖两种方式。

**变异对照**：临时去掉一处检查，重新编译，跑对应测试，再改回；10 处全部被测试抓到。

| 去掉的检查 | 失败的测试 |
| --- | --- |
| 运行目录必须为空 | `output::tests::only_a_fresh_absolute_directory_is_a_run_dir`；MCP 层另做一次，`the_host_run_dir_takes_the_place_of_caller_output_dirs` |
| 运行目录必须是绝对路径 | `only_a_fresh_absolute_directory_is_a_run_dir` |
| 运行目录必须是普通目录 | 同上 |
| 同时给运行目录和 `outputDir` 时拒绝（改成调用方的目录优先） | `the_host_run_dir_takes_the_place_of_caller_output_dirs` |
| 返回路径改成相对路径 | 同上 |
| 相对路径换算要求 `/` 分界（改成能接受前缀相同的兄弟目录） | `the_run_dir_replaces_the_callers_directory_and_paths_become_relative` |
| 从请求上下文取 `_meta`（改成忽略） | `the_host_run_dir_takes_the_place_of_caller_output_dirs` |
| 独立运行时 `render: true` 必须带 `renderDir` | 同上 |
| 渲染工具返回前换算路径 | 同上 |

**真机**（Windows 11，`4.1.128.eafc08c8` 半离线）：`live_mcp_runs_every_tool_on_a_host_style_workcopy` 通过，用时 371.71 s。
- 改图带 `render: true`：前后渲染的 SVG 落在 `<运行目录>/before|after/nexteda-render-*/` 下，返回相对路径。
- 导出：4 个文件落在 `<运行目录>/nexteda-export-*/` 下，网表里有 `R1.2 R2.1`。
- 夹具工程唯一命名，测后已删除；`D:\LCEDA\projects` 下原有的目录没有动。
- 测完 `session list` 共 20 个会话，都是 CLI 自己开的，状态都是已关闭，没有用户窗口；这才用 `lceda-pro stop` 停掉这次拉起的服务。

### 实现记录：只开宿主工作副本里的工程（#228 缺口 1，#232 PR 3a）

#228 逐条核实（[评论](https://github.com/Gred666/NextEDA/issues/228#issuecomment-7803933389)）时发现：插件只查 `workcopyManifest` 是绝对路径、不经链接、目录里只有一个 `.eprj3`，不查它是不是宿主的工作副本；宿主转发时也不查。Agent 直接把 `hardware/<板>/<板>.eprj3` 交过来，读、检查、导出、渲染会在用户的真实工程上开会话，改图工具会直接改它。[插件规范](插件规范.md) 第四节写的是「EDA 插件仅操作宿主传入的已隔离工作副本路径」，这里是把已有约定落到代码上，工具名、描述、参数都不变（宿主钉住的 `tools/list` 摘要不变），不挂 `contract`。

- **只读也不安全（本机实测，4.1.128.eafc08c8）**：官方 4 层参考板的临时副本原样（LF）无头打开、跑只读脚本、关闭，5 个文件逐字节不变；同一副本先转成 CRLF 再做一遍，`.eprj3` 被改写（2,633 B → 2,538 B，换回 LF），其它 4 个文件不变。所以只读工具也不能碰用户的工程。做法：把参考板复制到临时目录，`open --headless true --path` → `invoke` 一段只读脚本 → `session close --destroy`，比较前后每个文件的大小和 SHA-256。
- **做法**：`validate_workcopy_manifest` 在规范化路径之后加一道布局检查 `in_host_workcopy`：清单必须在某个 `.nexteda/workcopy/<runId>/` 之下，`runId` 按宿主 `validate_run_id` 的规则（1–64 个 ASCII 字母数字、`-`、`_`），所以宿主还在复制的 `.staging-*` 也不收。名字比较不分大小写（Windows、macOS 的文件系统如此）。不合格时在起任何会话之前报错，提示向宿主要工作副本。MCP 的五个开工程的工具和库接口 `open_workcopy` 都走这里。
- **取舍**：这是布局检查，证明不了副本确实是宿主建的；要做到这一步，得由宿主经 `_meta` 交副本根目录（像运行目录那样），属于宿主接口，交主会话定。也不查宿主的 `<runId>.meta.json`：那是宿主内部的文件格式，改名就会让插件静默失效。只读模式（运行态在应用缓存、没有工作副本）下这几个工具因此用不了，要用得由宿主给只读快照，同样交主会话定。
- **测试**：单测 `only_paths_below_a_host_workcopy_run_are_workcopies`（合格与各种不合格的布局、超长 `runId`）；跨进程 `a_project_outside_a_host_workcopy_is_never_opened`：五个工具拿用户目录里的 CRLF 工程都报错，mock CLI 一次 `open` 都没收到，文件逐字节不变、输出目录没建；同一工程放进工作副本则照常打开（证明计数看得到 `open`）。原来直接在临时目录里放 `board_wc/` 的 mock 测试改用 `fixtures::workcopy` 按宿主布局建。
- **变异对照**（每处改完重编译再跑对应测试，跑完改回）：

| 去掉的检查 | 失败的测试 |
| --- | --- |
| 整道布局检查 | `a_project_outside_a_host_workcopy_is_never_opened` |
| 上级必须叫 `workcopy` | `only_paths_below_a_host_workcopy_run_are_workcopies` |
| 再上级必须叫 `.nexteda` | 同上 |
| `runId` 字符规则 | 同上 |
| `runId` 长度上限 64 | 同上 |

### 实现记录：动作参数改走代码文件，取消 M0 批量上限（#232 PR 3b）

- **原因**：模板参数原来走 `invoke --args`，在命令行上。官方 `invoke --help` 写明 Windows 命令行约 32 KB 的上限在 CLI 启动前就生效，超限时起进程报 `ENAMETOOLONG`，没有 JSON 包络。另外 M0 的「每批 1–3 项、`--args` 最多 472 字节」只是 4.1.123 夹具的测量值，不是协议上限（见上文 #43 的说明）。垂直切片一张小板就有几十个放件和连线，要拆成十几批，每批都要重开回读一次。
- **调研（本机 4.1.128.eafc08c8，无头会话、不开工程）**：
  - `--code-file` 读文件，不受命令行长度限制。参数放在文件第一行 `const __NEXTEDA_ARGS__ = JSON.parse("<JSON 文本>");`，1 KB、40 KB、400 KB 都能原样读到。
  - 代码文件超过 1,048,576 字节时 CLI 返回 `CODE_TOO_LARGE`（`code exceeds 1048576 bytes`）。
  - 用 `JSON.parse` 解析字符串字面量，而不是直接写对象字面量：`__proto__` 键实测仍是自有属性，没有污染原型；U+2028/2029、`"`、`\`、`</script>`、中文都原样读到。
  - 不传 `--args` 时 `__CLI__.args` 是 `undefined`，模板不再读它。
- **做法**：
  - `session::code_file` 拼出完整代码文件（参数行 + 模板），超过 1 MiB 就报错。四个模板和 `virtual_open` 改读 `__NEXTEDA_ARGS__`，`invoke` 不再传 `--args`。日志里照旧记原始参数。
  - 改图的 `prepare` 在写 `beginEdit` 之前用同一函数核对整个编辑文件的大小。否则超限要等 CLI 拒绝，而那时已经记了 `beginEdit`，会被当成「结果未知」。
  - 每批上限改为 100 项；编辑预算改为 30 s 加每项 2 s。
- **实测定上限**（`live_mcp_applies_a_batch_past_the_old_m0_limits`，`NEXTEDA_EDA_BATCH=3,12,24`，同一个临时工程的三份宿主式副本，每份一次 `jlceda_apply_changes`，经 MCP，不带渲染）：

| 改动项数 | 参数字节 | 整个调用耗时 |
| --- | --- | --- |
| 5 | 501 | 107.3 s |
| 23 | 2,320 | 115.9 s |
| 47 | 4,780 | 109.1 s |

  三次都是 `verified`，放件、PCB 摆放、网络数都对。整个测试用了 404.90 s；夹具工程测完已删除，`D:\LCEDA\projects` 的目录列表前后相同，`session list` 里 20 个会话都是 CLI 自己开的，没有打开的。耗时几乎不随项数变：每项明显少于 0.5 s，时间主要花在开会话、读、重开回读这些固定步骤上。所以每项预算取 2 s（约为测得上界的 4 倍），上限 100 项：编辑预算 230 s，加上周围约 110 s，仍在宿主单次调用的 10 分钟超时之内。
- **测试**：
  - 单测 `the_code_file_cap_counts_utf8_bytes_of_the_whole_file`（恰好 1 MiB 通过，多 1 字节拒绝）、`arguments_ride_in_the_code_file_as_json_text`、`a_larger_edit_gets_more_time`。
  - `invalid_and_unsupported_batches_are_rejected_before_dispatch` 改为：100 项（远超原 472 字节）一批通过；101 项和超过 1 MiB 的批在派发前返回 `Unsupported`。
  - 两个 mock CLI 遇到命令行带 `--args`、或代码文件不以参数行开头时，都返回 `INVALID_ARGS`，所以所有 mock 测试都会检查新的传参方式。
  - mock 记录编辑的 `--timeout`：一项改动是 30,000 ms（32 s 减去留给 CLI 的 2 s）。
- **变异对照**（每处改完重编译再跑，跑完改回）：

| 去掉的检查 | 失败的测试 |
| --- | --- |
| 参数改回命令行 `--args` | `mcp_read_apply_render_export_enforce_single_read_magic_and_outcome_unknown` 等 3 个 mock 跨进程测试 |
| 代码文件 1 MiB 上限 | `the_code_file_cap_counts_utf8_bytes_of_the_whole_file`、`invalid_and_unsupported_batches_are_rejected_before_dispatch` |
| `beginEdit` 之前的大小核对 | `invalid_and_unsupported_batches_are_rejected_before_dispatch` |
| 每批 100 项上限 | 同上 |
| 编辑预算随项数增长 | `mcp_read_apply_render_export_enforce_single_read_magic_and_outcome_unknown` |

- **没做的**：这一批还是 M0 的编辑模板：放件排成一行，连线只建两端的新命名网络。多端网络、网络标签、指定坐标留给 PR 4 的 `jlceda_apply_schematic`，它会沿用这里的传参方式。

### 实现记录：PR 2 会话共用与租约（#232，PR #271）

**调研与实测**（2026-12-17，Windows 11，`4.1.128.eafc08c8` 半离线；只在临时目录里复制的官方 4 层参考板上测，294 器件、74 网络，源目录 `rev3-4layer` 字节未动）

- 直接用 CLI 测一个会话里的各步：`open` 1.3–3.5 s；等工程树就绪 7–16 s；`target.js` 在已就绪的会话里约 2.0 s（其中脚本 0.1 s，其余是起 `lceda-pro` 子进程）；读模板第一次 17–19 s，之后 6–8 s（脚本 5.8–6.4 s）。issue 里「1.07 s」对不上，见上方调研表。
- 起一次 `lceda-pro` 子进程本身要 0.9–1.4 s（`--help` 0.93、`doctor` 0.87、`mode query` 0.90、`session list` 1.22–1.39 s）。同样的 `session.list`、`mode.query` 经常驻的官方 `--mcp stdio`（`lceda-pro.call`）只要 0.06–0.07 s。
- 官方 `help` 写明：`open` 打开的文件夹工程与编辑器双向同步，磁盘改动自动重载，编辑器保存自动落盘。实测会话开着时删掉工程目录，删除本身成功，约 2 s 后原路径出现一个 389,120 B 的 SQLite 文件，`session close` 或 `session abort` 都一样，编辑器服务一直占着它（`WinError 32`）。宿主 `promote_workcopy`、`discard_workcopy` 都会删工作副本，所以会话跨调用开着是有代价的。
- 会话开着时工程目录不能重命名，里面的文件可以；关掉会话后这个限制还会持续一阵。

**取舍**

- 默认只在一次调用内共用会话：`open_workcopy` 的目标探测、读、检查、导出、渲染用同一个会话，调用结束时关掉，和原来一样不留到调用之外，所以宿主在调用之间删副本不受影响。
- 跨调用保留改为显式打开：`NEXTEDA_EDA_WARM_IDLE_SECS=<秒>`（不设或 `0` 为关）。打开后空闲超过这个时间由后台检查关掉（检查周期为它的一半，0.2–10 s），服务退出时也关。只有宿主保证删副本之前先让插件关会话时才该打开；这需要宿主配合（例如删副本前调一个释放会话的工具），本 PR 不改宿主，留给主会话定。经宿主拉起时（#273），插件进程的环境变量只有 MCP 官方 SDK 的白名单，这个变量传不进来，所以宿主下总是默认行为；单独运行 `nexteda-eda-jlceda mcp` 时才能打开。租约目录用系统临时目录，Windows 上白名单里有 `TEMP`，其他平台没有 `TMPDIR` 时落在 `/tmp`。
- 每次复用之前核对：是同一个工作副本；副本文件清单和会话打开时一样（编辑器打开时会按自己的格式重写文件，这种会话第一次用完就换掉）；`session list` 里它仍是 `origin:"cli"`、同一 ID、renderId 和路径。任一不符就关掉重开。`ensure_closed` 只放过这一个会话，别的会话（包括用户窗口）开着这个副本照旧拒绝。没有打开工程的会话不挡，见「别处开着没有工程的会话」。
- 改图前先关掉共用的会话，并在这次调用里停用共用：改图、写后重开回读各用一个新会话，和原来一样。调用里出错的会话不再复用，当场关掉。
- 适配器开的每个会话（共用的、改图和回读用的、读元件库那种不开工程的）都有一个租约文件，放在系统临时目录 `nexteda-eda-jlceda/leases/<CLI 路径摘要>/` 下，先写临时名再改名，持有期间加文件锁。服务崩溃后锁自动释放；下一个服务连接时清理能加上锁的租约：编辑器仍把这个会话列为我们开的就关掉，列成别人的（如 `origin:"user"`）或读不懂的租约就留下并报出来，不动。没有租约的会话一律不碰，可能是用户自己开的。
- 没采用：每次复用前比较空闲时间（空闲只关乎占用资源，不关乎会话里的内容，由后台检查负责）；调用结束时再查一次文件清单（打开时的清单一直保留，下次复用时一比就知道）。

**代码**：`src/warm.rs`（会话共用、租约、孤儿清理）；`src/mcp.rs`（每次调用借出、交回或关闭会话，后台空闲检查，退出时关闭）；`src/project.rs`（`on_project` 按需走共用会话，`ensure_closed` 只放过自己的会话，`open_workcopy` 先清孤儿租约）；`src/actions.rs`（改图前停用共用）；`src/session.rs` 的租约结构移到 `warm.rs`。

**测试**（mock CLI 现在记录会话的开、关和每次 `invoke` 所在的会话，可以模拟用户窗口、会话被外部关掉、打开时改写文件、打开成可见窗口、某个动作失败）

- `by_default_a_call_shares_one_session_and_closes_it`：不设和设成 `0` 时，一次 `read_board` 只开一个会话，目标探测和读都在里面，调用结束就关，没有留下租约。
- `read_only_calls_share_one_session_and_edits_get_their_own`：保留时，两次读和一次渲染共用一个会话；改图的顺序是旧会话里做改前读 → 关掉 → 新会话改图 → 关掉 → 又一个新会话回读 → 关掉；之后的读再开新会话；服务退出时关掉，租约清空。
- `a_kept_session_is_replaced_when_it_may_not_show_the_workcopy`：换了工作副本（文件名和内容都相同，只有路径不同）、副本文件变了、会话被外部关掉，都换新会话；用户窗口开着同一副本时拒绝，两个窗口都不动，用户关掉后接着复用；调用失败后会话不留；打开时被编辑器改写文件的会话用完就换，第二次起稳定复用；打开成可见窗口时当场关掉并报错。
- `an_idle_kept_session_is_closed_without_another_call`：空闲 2 s 后，不再有调用也会被关掉，租约清空。
- `the_next_server_closes_sessions_left_by_a_dead_one_and_only_those`：杀掉服务（不走退出清理）后，下一个服务第一次读同一副本前就把遗留会话关了；活着的服务的会话不动；遗留会话被列成用户的时，会话和租约都留下。
- 单测：`warm::tests` 3 项（租约字段核对、持有期间别人锁不上、设置的解析与拒绝非法值），`project::tests::only_the_kept_session_may_stay_open_on_the_workcopy`。
- `by_default_a_call_shares_one_session_and_closes_it` 另测：调用结束时关不掉会话，这次调用报 `session cleanup failed`，租约留下；下一次调用先把它关掉再继续。

**变异对照**：临时去掉一处检查，重新编译，跑对应测试，再改回；18 处里 17 处被测试抓到。

| 去掉的检查 | 失败的测试 |
| --- | --- |
| `ensure_closed` 放过自己的会话 | `project::tests::only_the_kept_session_may_stay_open_on_the_workcopy` |
| 只放过和租约完全一致的那一行（改成有租约就全放过） | 同上 |
| 复用要求同一工作副本 | `a_kept_session_is_replaced_when_it_may_not_show_the_workcopy`、`the_next_server_closes_sessions_left_by_a_dead_one_and_only_those` |
| 复用要求文件清单没变 | `a_kept_session_is_replaced_when_it_may_not_show_the_workcopy` |
| 复用要求 `session list` 里仍列着它 | 同上 |
| 改图前停用共用 | `read_only_calls_share_one_session_and_edits_get_their_own` |
| 调用失败时关掉会话 | `a_kept_session_is_replaced_when_it_may_not_show_the_workcopy` |
| 打开的会话必须是无头的、路径一致 | 同上 |
| 关会话前核对它仍是我们开的 | `the_next_server_closes_sessions_left_by_a_dead_one_and_only_those` |
| 打开工作副本前清孤儿租约 | 同上，以及 `by_default_a_call_shares_one_session_and_closes_it` |
| 后台按空闲关会话 | `an_idle_kept_session_is_closed_without_another_call` |
| 服务退出时关会话 | `read_only_calls_share_one_session_and_edits_get_their_own`、`the_next_server_closes_sessions_left_by_a_dead_one_and_only_those` |
| 调用结束交回会话 | 4 个保留会话的测试 |
| 不保留时调用结束就关 | `by_default_a_call_shares_one_session_and_closes_it` |
| 关不掉时让调用失败 | 同上 |
| `0` 表示不保留 | `warm::tests::idle_setting_defaults_turns_off_and_rejects_junk` |
| 租约文件加锁 | `warm::tests::a_lease_stays_locked_until_its_owner_lets_go` |
| 清孤儿时跳过锁不上的租约（活着的服务的） | **没抓到**：Windows 的文件锁是强制的，不检查也读不了别人锁着的租约，只会报「unreadable lease」并留下，结果一样。Linux 的文件锁是建议性的，这一处在那里才起作用；本机没法跑 Linux，未验证 |

**真机**（Windows 11，`4.1.128.eafc08c8` 半离线）

- 大板读取（手动，见 `docs/VERIFICATION.md`）：同一个 MCP 服务连续 3 次 `jlceda_read_board`，改动前 50.7 / 54.4 / 56.1 s；默认（一次调用共用一个会话）44.1 / 44.5 / 51.6 s；`NEXTEDA_EDA_WARM_IDLE_SECS=120` 时 44.0 / 22.2 / 23.7 s，服务退出用了 3.4 s（关会话）。三种方式读到的都是 294 器件、74 网络；跑完 `session list` 里没有打开的会话。这块板上 `jlceda_check_design` 报 `insufficient DRC position or identity`（改动前后一样），已修，见下面「整板级违规」一节。
- `live_mcp_runs_every_tool_on_a_host_style_workcopy`（默认设置）通过，用时 309.00 s（PR #266 时 371.71 s）。夹具工程唯一命名，测后已删除，`D:\LCEDA\projects` 下其它目录前后一致；测完 `session list` 共 42 个会话，都是 CLI 开的、都已关闭，没有用户窗口，这才用 `lceda-pro stop` 停掉这次拉起的服务。

### 实现记录：别处开着没有工程的会话（#446，2026-12-25）

- **问题**：打开工作副本之前要确认没有别的会话开着它。会话列表里只要有一个会话没带路径，就报 `cannot identify project in another open editor session`，读板、画图、导出全部拒绝。查料、按编号读料、自检开的都是没有工程的会话，用户的编辑器停在首页也是；查料还没完时去读板，或者有一路异常退出留下一个空会话，之后每次调用都失败。真机撞到两次，一次等了 54.3 s，一次 78.4 s 才报错。
- **真机查清的**（4.1.128.eafc08c8）：带工程打开的会话，从出现在列表里的那一刻起就有 `path`，还在加载时也有；加载完，标题里是「<工程路径去掉扩展名> | 嘉立创EDA(专业版) - V4.1.128」。没有工程的会话 `path` 是 `null`，标题只有软件名。
- **做法**：看 `path` 和标题里有没有我们的目录。`path` 能解析成真实路径的按真实路径比，另外不分大小写、不分斜杠方向再按文字比一遍，文件已经不在了也认得出。两样都没有的会话认不出来，照旧拒绝；有标题、没有我们目录的放行。
- **测试**：两个目录各 8 种写法都要拒绝，3 种认不出的拒绝，4 种不相干的放行。变异 13 处，首轮漏 2 处（大小写、报错里的路径），补上后全部抓到。
- **真机**：先开一个没有工程的隐藏会话，再经真宿主读四层板（50.6 s）、导出（39.8 s），都通过，那个会话全程没被动过。
- **未验证**：没有在用户看得见的窗口停在首页时试过（测试不上屏）。先停在首页、再手动打开工程的会话，列表会不会补上 `path` 也没测，靠标题兜底。

### 实现记录：选型搜索 `jlceda_search_parts`（#232 PR 4a）

> 2026-12-25 起查法和返回格式已换，见下面「先按编号和完整型号查料」。本节的调研仍然有效。

垂直切片 1（`testcases/01-mcu-sht40-board`）第 2 步要按立创料号选型。这个工具让 Agent 不开任何工程就能查系统器件库，拿到候选清单，再去核对手册。

- **调研（本机 4.1.128.eafc08c8，半离线，无头会话、不开工程）**：
  - 官方推荐给 CLI 自动选型的 `LIB_Device.batchSearchDevices`（beta，v4.1.103 起）在本机无论怎么传参（默认、`uid:'lcsc'`、单个词）都报 `INTERNAL_ERROR`：`unexpected batch-search response shape: "result.lists" is not an array`，不可用。
  - 改用 `LIB_Device.search`，一个词查一次。官方说明里写它是模糊搜索，可能返回社区伪编号（如 `C99xxxxxxx`）或近似型号。
  - 实测每个词 0.27–0.47 s（编辑器内计时），7 个词一次 `invoke` 约 3.7–3.9 s。每条结果自带 `supplierId`、`manufacturer`、`manufacturerId` 和 `otherProperty`（`Supplier Footprint`、`JLCPCB Part Class`、`Datasheet` 等），不用再按料号取详情。
  - 实际结果：`ESP32-C3-WROOM-02-N4` 的第二条是 `C9900000362`；`AMS1117-3.3` 的前三条里有 `C9900003397`；`10k 0402` 前三条全是不相干的器件；查 `C6186` 会带出 `C618634` 等前缀相近的料号。结果里没有库存和价格。
  - 官方说明还提到冷启动后约 2 s 内库列表仍在初始化，会抛 `DOCUMENT_NOT_READY`。本机这次没碰到，但模板照样处理。
- **做法**：
  - 新模板 `search.js`，对应新能力域 `part_search`。它只调 `LIB_Device.search`，在不带工程的无头会话里跑，不经过 `common.js`。遇到 `DOCUMENT_NOT_READY` 返回 `pending`，Rust 侧每秒重试一次，最多 10 次。
  - Rust 侧 `search.rs` 核对每个词都按顺序答了，并给每个候选标上三个字段：
    - `exactLcsc`、`exactMpn`：料号或型号与查询词相同（不分大小写）；
    - `communityNumber`：`C99` 开头、至少 9 位数字。这条规则来自官方说明加本机所见，现行立创料号最多 8 位。
  - 不替 Agent 挑选。工具描述写明：结果是模糊排序，没有库存和价格，选定前要核对手册。
  - 限额：一次最多 20 个词，每词 1–10 条（默认 5），每个词去掉首尾空白后 1–128 个字符。
  - 工具标 `readOnlyHint: true`、`openWorldHint: true`：插件自己不联网，但编辑器会去问在线器件库。
- **基线**：`templates/v1/api.json` 加了 `LIB_Device.search` 的签名（`LIB_Device` 的方法清单里本来就有 `search`）。签名取自本机 4.1.128 的 `doc api`，因为本机已经没有 4.1.123。4.1.123 走精确匹配，不做比对，那个版本上的这个签名「未验证」。插件清单 `files` 加了 `search.js`，`contentSha256` 也随之更新。
- **契约**：新增 MCP 工具会改变 `tools/list`，宿主钉住的摘要会变，挂 `contract`，由用户合并。
- **测试**：
  - 单测 `community_numbers_are_marked_and_real_ones_are_not`、`answers_must_match_the_queries_in_order`。
  - 跨进程 `parts_are_searched_without_opening_a_project`，覆盖：
    - 标记字段正确、查询词会去空白；
    - 只起一个会话，不跑工程脚本；
    - 库列表加载中时重试；
    - 答非所问（顺序换了）时报错；
    - 十种不合格参数都在开会话之前就拒绝。
  - `a_drifted_search_signature_turns_off_only_part_search`：`LIB_Device.search` 的签名变了时，只有 `part_search` 降级，工具返回 `unsupported`，也不开会话。
  - 工具列表测试核对了两个注解。
  - `single_units.cjs` 的 `search.js reads its keywords from the code file and keeps the editor order` 直接在 Node 里跑模板：参数从 `__NEXTEDA_ARGS__` 读、每词截到 `limit` 条、`DOCUMENT_NOT_READY` 返回 `pending`、不是数组就报错。mock CLI 不执行模板，这几处只有它能抓到（审查时补，见下）。
- **真机**（`live_mcp_searches_the_part_library`，不开工程）：查 `SHT40-AD1B-R2`、`C6186`、`ESP32-C3-WROOM-02-N4`、`TPD4E05U06`，每词 5 条，整个调用 28.5 s，其中约 15 s 是新版 CLI 首次连接时做的静态 API 比对。
  - `C2909890` 标为 `exactMpn`，`C6186` 标为 `exactLcsc`，`C2934560` 标为 `exactMpn`；`C9900000362` 标为 `communityNumber`。
  - `TPD4E05U06` 带出 `C125795`、`C5337182` 等 5 个封装或厂家不同的候选。
  - 跑完没有打开的会话。
- **变异对照**（每处改完重编译再跑，跑完改回）：

| 去掉的检查 | 失败的测试 |
| --- | --- |
| `exactLcsc` / `exactMpn` 标记 | `parts_are_searched_without_opening_a_project` |
| 社区伪编号标记 | `community_numbers_are_marked_and_real_ones_are_not` |
| 答案与查询词逐个对上 | `parts_are_searched_without_opening_a_project` |
| 库列表加载中重试 | 同上 |
| 查询词长度上限 | 同上 |
| 每词条数范围 | 同上 |
| `part_search` 能力门控 | `a_drifted_search_signature_turns_off_only_part_search` |
| `openWorldHint` | `jlceda_mcp_stdio_lists_tools_and_computes_semantic_diff` |
| 模板改回读 `__CLI__.args` | `search.js reads its keywords from the code file and keeps the editor order` |
| 伪编号规则去掉 `99` 开头 | `community_numbers_are_marked_and_real_ones_are_not`（审查时加了反例 `C100000000`） |

- **没做的**：
  - 不查库存、价格和换料费：`search` 的结果里没有这些。用例 1 要的「库存及换料费信息」需要另找来源，留待后续。
  - 全离线模式下 `search` 会不会报 `UNSUPPORTED` 未验证：本机是半离线，`mode query` 三态排在后面。
- **审查时改的**（2026-12-17，变基到 #288 之后的 `main`）：#281 合入后参数改走代码文件，`search.js` 原来读的 `__CLI__.args` 在真机上会是 `undefined`，改为读 `__NEXTEDA_ARGS__`；#271 合入后工具都经 `lend` 借会话，搜索也改用它（保留的会话照样交回，不被搜索关掉）。这两处改动之后没有在真机上重跑 `live_mcp_searches_the_part_library`，「真机」一条是改动之前的结果。

### 实现记录：`jlceda_check_design` 的整板级违规（#232，2026-12-22）

- **原因**：原理图和 PCB 的网表不一致时，官方 DRC 给一条 `Import Changes` / `Netlist Error`，说的是整块板：`obj1` 是空串，位置填 (0,0)。`check.js` 要求每条违规都有对象名，遇到它就让整次检查失败，报 `insufficient DRC position or identity`，其余违规和叠层也一起丢了。刚画完原理图、还没更新 PCB 的工程必然碰到；官方 4 层参考板（294 器件）也是这一条。
- **改法**：整板级违规照原样返回，`position` 改成 `null`，免得有人去 (0,0) 找问题。带对象的违规仍然必须有坐标。
- **顺带收紧**：官方类型里 `state` 还可能是 `notChecked`、`checking`、`incomplete`，`failedItems` 大于 0 表示有规则没查成。这些以前会当成正常结果返回，现在报 `incomplete DRC`。官方说明里写着这种情况会抛 `INCOMPLETE_RESULT`，真机上没有遇到过，未验证。
- **工具描述**写明：有违规不算调用失败；`checks.erc` 为空且 `checks.drc.state` 是 `passed` 才算通过；坐标单位 mil；默认 ERC 规则查不出悬空脚。描述变了，挂 `contract`。
- **真机**（4.1.128.eafc08c8，临时副本，经 MCP 子进程）：4 层参考板 50.2 s（含首次静态 API 比对）、画好用例 1 原理图的工程 30.9 s，都返回 1 条整板级违规、ERC 0 条；改之前两个都失败。
- **测试**：`single_units.cjs` 的 `check.js returns board-wide violations…`，违规样例取自真机输出。变异对照 7 处全部被抓到。

### 实现记录：导出时按整圈比较器件角度（#232）

- **问题**：板上只要有转了 270° 的器件，`jlceda_export_manufacturing` 就报 `orientation mismatch <位号>`，什么都导不出来。画布把 270° 读成 `-90`，官方坐标文件写 `270`，原来的核对直接比两个数。2026-12-22 在用例 1 的临时板上发现（`4.1.128.eafc08c8`，半离线），D1、J1、U1 三个器件都是这样。
- **做法**：`export.rs` 的 `same_angle` 判断两边相差是否为整圈，容差 0.001°。面别照旧要一致。差半圈、差 0.1° 或角度不是数，仍然拒绝。
- **测试**：单测 `a_part_angle_matches_whole_turns_apart_and_nothing_else`，13 组角度和面别。变异 7 处全部被它抓到；首轮「不折算整圈」没被抓到，补了 `-180` 对 `270` 等两组后抓到。
- **真机**：同一块板（25 个器件，3 个转 270°）改前报错，改后导出 `design.asc`、`bom.csv`、`positions.csv`、`gerber.zip`，47.2 s。另一份副本把 D2 换到底面并转 30°、C7 换到底面并转 270°，也导出成功（35.1 s），坐标文件里两个器件的角度和面别与画布一致。
- 官方 4 层参考板 `rev3-4layer` 当时仍导不出：`U6` 只在 PCB 上，原理图里没有。后来查明 `U6` 是印在板上的二维码，不该拦，见下一节。

### 实现记录：板上印的二维码不再挡住导出（#446，2026-12-25）

- **问题**：导出要求 PCB 和原理图的器件一一对应。官方四层板的 `U6`（封装 `JLC-QRCODE-5x5`，底面）是一个没有焊盘的器件，只印图案，原理图里本来就没有，整块板因此什么都导不出来。
- **做法**：PCB 上有、原理图没有的器件，一个焊盘都没有才放行，并在返回里用 `printed` 列出位号；有焊盘的照旧拒绝。原理图有、PCB 没有的照旧拒绝。
- **怎么认定没有焊盘**：要两处都这么说。画布接口 `PCB_PrimitiveComponent.getAllPinsByPrimitiveId` 对没有焊盘的器件返回 `undefined`（实测 294 个有焊盘，只有 `U6` 是 `undefined`），接口读失败也可能是这个样子，所以再看官方坐标文件里这一行的 `Pins` 是不是 `0`。
- **坐标文件照原样**：官方文件里有 `U6` 这一行，BOM 里没有。它不用贴装，交给打样厂前要知道这一点，所以返回里列出来，工具描述也写明。
- **测试**：`export.rs` 两项（只放行列出来的、坐标文件说有焊盘就拒绝），`export_template.cjs` 一项，跨进程 `mcp_server.rs` 的导出加了一个 `U6`。变异 14 处全部抓到。
- **真机**（4.1.128.eafc08c8，四层板临时副本，经真宿主）：读板 50.6 s，导出 39.8 s，5 个文件齐全，`printed` 是 `["U6"]`；随后 `mfg_cross_check` 4.3 s，719 个焊盘、388 个金属化孔，0 条发现。
- **对账跟着改**：`U6` 按位号看像有极性的芯片，原来会多出两条「方向没核实」。现在只有板上有（原理图器件清单给了、里面没有它）、坐标文件的 `Pins` 是 `0`、快照里也没有焊盘时，才不再要求核实方向；角度和坐标照样比对。同一份真机文件上，跳过的检查从 264 条变成 262 条，其余不变。反过来，原理图里有引脚、板上却一个焊盘都没有的器件（封装丢了焊盘），原来对账没有明确的报错，新增 `MFG-030`（P0）；四层板和用例 1、5 上都是 0 条。

### 实现记录：导出 `.enet`，过孔孔径留出接口的舍入（#365、#234，2026-12-23）

- **`.enet`**：`jlceda_export_manufacturing` 多写一个 `board.enet`，审图 `schreview_run` 直接读它。以前导出里没有这个文件，Agent 审图要靠人从编辑器里另存。
  - 来源是官方 `getNetlistFile("board","JLCEDA")`，字节原样写出。这个接口在 PCB 页面激活时返回 `undefined`，要先切到原理图页，所以在模板里排在读 PCB 之前。
  - 写出后用 `serde_json` 解析，和同一次读到的原理图逐项比：器件、立创编号、每个网络的引脚。多一个、少一个、重复一个都拒绝导出。没有立创编号的器件，文件里写空还是缺字段都接受（真机没有这样的样例，未验证）。
  - `projectId` 每个工程不同，其余内容和 2026-12-22 单独导出的那份逐字段相同。
- **过孔孔径**：官方布线引擎打的过孔是 0.305 mm（12.008 mil），PCB 接口把孔径舍入到 0.1 mil，读出来是 12；钻孔文件里写的是真实值。原来按 0.00005 mm 比孔径，于是只要引擎打过一个过孔，就报 `missing via drill`，什么都导不出来。现在孔径允许差 0.05 mil（0.00127 mm），坐标不放宽。
- **测试**：单测 `the_editor_netlist_must_match_the_schematic`（1 份正确、10 种改坏、缺器件、不是 JSON）和 `a_via_hole_may_differ_by_the_rounding_of_the_pcb_api_and_no_more`（7 种孔径、1 种偏位）；跨进程 mock 里核对返回的每个文件都在，网表不符时拒绝且不留文件夹。变异对照 11 处，全部抓到；首轮「导出时不核对 `.enet`」没被抓到，补了跨进程用例。
- **真机**（4.1.128.eafc08c8，临时工程）：
  - 引擎布过线的板（48 个过孔，其中 4 个 0.305 mm）：改前报 `missing via drill`，改后导出 5 个文件，61.2 s（含首次静态 API 比对）。
  - 用例 1 的成品板（25 个器件、62 个过孔）：45.6 s 导出。再经真实宿主跑一遍：建工作副本、导出，把返回的 `board.enet` 直接交给 `schreview_run`，读出 25 个器件、14 个网络，P0 / P1 为 0。
  - 只有一个引脚的网络（给 U3 第 5 脚加标签 `LONELY`）：PADS 网表和 `.enet` 都列出它，整张表一致，新的比对不会误拒。
- **没做的**：引脚坐标、原理图页的 SVG、DRC 结果没有放进这个导出，改由下一节的 `jlceda_export_schematic` 写出。

### 实现记录：给审图导出整张原理图 `jlceda_export_schematic`（#365，2026-12-23）

审图只拿到网表时看不到三样东西：引脚有没有打「不连接」标记、官方检查报了什么、器件画在图上哪里。所以 R005 跳过，每条发现都没有截图，还会把故意不接的脚报成悬空。这个工具把审图要读的东西一次写进一个文件夹。

#### 调研（`4.1.128.eafc08c8`，半离线，无头会话，临时工程）

| 要什么 | 用哪个官方接口 | 实测 |
|---|---|---|
| 每页图纸 | `sch_ManufactureData.getSvgFile` | 一页给一个 SVG；多页给一个 ZIP，成员名是 `SCH_<原理图>_<序号>-<页名>_<日期>.svg`。12 页的工程里序号、成员顺序都和页顺序一致，每页的内容也对得上。`getExportDocumentFile` 能单独导一页，但官方标了 4.1 起废弃，没有用 |
| 器件、引脚、不连接标记 | `sch_PrimitiveComponent.getAll()`、`getAllPins()` | 不带参数只给当前页，所以逐页打开再读 |
| 器件在图上的位置 | `sch_Primitive.getPrimitivesBBox([id])` | 一次一个约 40 ms；16 个一批并行，294 个器件连同图纸 3.6 s |
| 连线、标签、电源符号、端口 | `sch_PrimitiveWire.getAll()`、`getAll()` 里的 `netflag`、`netport`、`short_symbol` | 编辑器把碰在一起的线存成一个图元，所以一个图元就是一片连着的线。标签放到线上就成了线的名字；放在空处的标签没有接口能列出来 |
| 官方检查 | `sch_Drc.check(true,false,true)` | 一次查整张原理图，每条带页的 ID |
| 网表、BOM | `getNetlistFile("board","JLCEDA")`、`getBomFile("design","csv")` | 包含所有页 |

`sch_SourceNet.getConnections` 和 `sch_SourceDrc.check` 在这个版本里还没有实现，调用就报错。上游审图工具自带的采集器会直接打开用户的原工程，早先已经从插件里删掉，不用它（见[补丁说明](../plugins/review-schematic/PATCHES.md) 0001）。

另外查到两件事，都会让结果出错：

- **写网表会改工程。** 图上有 `R?` 这类没编号的器件、或者没有唯一 ID 的器件时，`getNetlistFile("board","JLCEDA")` 会替它们编号、补 ID 并存盘。`ANT`、`R1?` 不动。
- **一个器件可以画成几个符号。** 双运放 LM358 的两半位号和唯一 ID 都相同，子部件名不同。

#### 做法

- 一次会话：先读整张原理图（检查、网表、BOM、图纸），再逐页读器件和连线。从第一页开始，多页图不用指定页名。不读 PCB，所以还没布板、或者 PCB 和原理图对不上的工程也能审。
- 写出的文件：`board.enet`、`bom.csv`、`drc.json`（官方结果原样）、`pins.json`、`geometry.json`（格式是审图引擎本来就读的那种）、`wiring.json`（哪片线叫什么名字、接到哪些引脚）、每页一个 `page-N.svg`。
- 有没编号的器件就不导出，返回 `unsupported` 并写明有几个、怎么处理。读之前先查，所以工程不会被改。
- 图上有错不拒绝，找错正是审图要做的事。网表和图页对不上的器件列进 `incomplete`：没有出现在图上、位号不同、两个器件用了同一个 ID。
- 几个符号组成的器件合成一条：引脚合并，位置取能框住这一页上所有符号的框。

#### 实测（临时工程的宿主式工作副本，经 MCP 子进程）

`4.1.128.eafc08c8`，全程无头窗口。真机测试 `live_mcp_exports_a_schematic_for_review` 在 6 份工程副本上通过，每份都核对了三件事：网表里的器件都在图上、位号一致；除 `.eprj3` 以外副本的文件一个字节没变；原工程没变。

| 工程 | 页 | 器件 | 官方检查 | 用时 |
|---|---|---|---|---|
| 官方 4 层参考板 | 1 | 294 | 0 条 | 53.2 s |
| 用例 1 的成品板 | 1 | 25 | 0 条 | 47.0 s |
| 两页的图 | 2 | 25 + 2 | 1 条 | 50.8 s |
| 十二页的图 | 12 | 25 | 19 条 | 65.7 s |
| 带短接符、总线和悬空标签的图 | 1 | 32 | 1 条 | 48.4 s |
| 带双运放 LM358 的图 | 1 | 26 | 0 条 | 49.0 s |

用时含每个进程第一次的静态接口比对；同一进程里第二次起，25 个器件的图约 30 s。第七份副本留了两个 `U?`，返回 `unsupported`，没有写文件。

渲染看过两张截图：4 层板 U1 的红框正好框住符号；LM358 的红框把两半都框进去。

把导出的文件夹直接交给审图引擎（`--mode standard --no-ai`），和只给网表比：

| 工程 | 只给网表 | 给整个文件夹 |
|---|---|---|
| 官方 4 层参考板 | 跳过 R005、R026；30 条发现都没有截图 | 没有跳过的规则，30 条都有截图；多报出 19 条 P2「引脚悬空」（R002） |
| 用例 1 的成品板 | 13 条「引脚悬空」，都是打了不连接标记的脚；23 条都没有截图 | 这 13 条没了；剩下 10 条都有截图 |

#### 测试与变异对照

- 单测 5 项（`src/review.rs`）、模板测试 5 项（`tests/review_template.cjs`）、跨进程 mock 1 项，另外扩了能力门控和图页选择的测试。
- 变异对照 31 处。首轮 27 处被抓到；漏网 4 处里，3 处补了测试后抓到，1 处是多余的判断，删掉了。

#### 没做的

- 放在空处、没碰到任何线的标签查不出来：编辑器不提供读取接口。
- 层次图的块符号没有真机样例，只把它们列在 `wiring.json` 的 `other` 里。
- 审图插件还不能直接收这个文件夹，跨图页的悬空名字也还没有规则，都在 #365 的下一个 PR。
- 4 层板的审图运行目录约 34 MB，因为引擎给每条截图都带上整页图纸。没有改。

### 决定：写入走官方编辑器接口，不手写 `.eprj3`（2026-12-22）

实测对比后继续走官方编辑器接口：同一块用例 1 的板，接口写入 18.6 s，25/25 个器件带立创料号，回读网表一致；直接生成 `.eprj3` 只要 0.46 s，但 25 个器件都没有料号，改已有工程时把编辑器里加的走线和过孔静默丢掉。数据和做法见 [#232 的评论](https://github.com/Gred666/NextEDA/issues/232#issuecomment-7947879007)。

### 实现记录：读板子几何 `jlceda_read_board` 的 `geometry`（#232、#228）

制造校对（`mfg_cross_check`）和阻抗检查（`imp_check_board`）要板框、层数、焊盘、走线、铺铜和禁布区，原来的读板只有六张表。

#### 做法

- 传 `geometry: true`，写两个文件，回包只有路径、摘要和 `incomplete`。不传时输出和原来一样；单传 `outputDir` 会报错，不会悄悄忽略。
  - `board-snapshot.json` 给 `mfg_cross_check` 的 `boardSnapshot`：原来的六张表（mil），加 `layerCount`、`boardOutline`、`holes`（过孔、钻孔焊盘、画出来的圆孔、槽）、`cutouts`，每个器件多 `footprint` 和 `pads`。2026-12-24（#446）再加 `layers`（工程在用的图层和颜色）和每个器件的 `box`（编辑器选中器件时的框，毫米，含丝印、不含位号文字，读不到时是 `null`），给 `mfg_draw_board` 画图用；用例 1 的 25 个器件多花约 0.4 s，四层板 295 个约 0.7 s。
  - `pcb-geometry.json` 给 `imp_check_board` 的 `pcbGeometry`：`traces`、`planes`（铺好的铜，挖空放在 `voids`）、`vias`、`pads`、`keepouts`，毫米。
- 文件写进宿主运行目录的新文件夹；独立运行要给 `outputDir`。它不改工程，和其它写运行目录的检查工具一样标 `readOnlyHint: true`。
- `incomplete` 列出文件里缺什么：`planeLayer`（负片层，接口不给铜）、`unpouredCopper`（铺铜没有重建过）、`boardOutline`（没有板框或不闭合）。依赖这几项的检查结论不能当证据。
- 没有网络的铜写成 `N/C`，不留空，免得被阻抗检查当成地。
- 读不懂就报错，不猜：未知图层、未知轮廓指令、贝塞尔曲线、铺好的铜跑到铺铜框外、器件焊盘和封装对不上。
- 新能力域 `board_geometry`。它降级时只停 `geometry: true`，普通读板照常。

#### 编辑器的单位和方向（4.1.128.eafc08c8，都用导出的 Gerber、钻孔文件对过）

- 轮廓坐标和画布一样 Y 向上（官方说明写的是 Y 向下）；`ARC`、`CARC` 正角度都是逆时针；`R` 从左上角往下画，并绕这个角旋转。
- 铺好的铜，坐标和线宽都以 10 mil 为单位，其它图元是 1 mil。
- 底面器件先左右镜像、再旋转。焊盘坐标舍入到 0.1 mil。
- 贴片焊盘也可能带一个孔径，实际不钻孔；只有多层焊盘才钻。
- 封装里画的定位孔（USB-C 座的两个）不在 PCB 图元列表里，只能从封装源里读，再按器件位姿变换。变换对不对，用同一封装的焊盘坐标逐个核对。

#### 实测

经 MCP 子进程读临时副本，再与同一块板导出的 Gerber、钻孔文件比：

| 板子 | 用时 | 两个文件 | 孔（一一对应，差 < 0.003 mm） | 每层 2000–3000 个随机点，有铜没铜不一致的 |
| --- | --- | --- | --- | --- |
| 用例 1，双层 | 66.4 s（含首次静态 API 比对） | 41 KB、75 KB | 9/9 | 0 |
| 同一块板加两种圆弧 | 42.1 s | 41 KB、77 KB | 9/9 | 0 |
| 四层变体：负片层、槽、斜孔、底面 USB-C | 34.2 s | 42 KB、100 KB | 13/13 | 负片层标 `planeLayer`；其余只有 1 点，在散热连接的线头上 |
| 官方四层参考板，294 个器件 | 47.5 s | 411 KB、1.03 MB | 390/390 | 0 |

用例 1 和官方四层板的文件都交给两个检查插件真跑过（MCP 子进程），两边都接受。检查结果里有 3 处误报出在检查插件，已记到 #345：过孔在两个钻孔文件里各出现一次、被数了两遍；C2286 的封装名对不上基线；走线经过自己过孔的隔离环被当成跨分割。

#### 测试与变异对照

- 单测 6 项（`src/geometry.rs`），期望值取自导出的 Gerber 和钻孔文件；模板测试 2 项（`tests/geometry_template.cjs`）；mock 跨进程 `board_geometry_goes_into_files…` 1 项，另在能力域降级测试里加了一条。
- 变异对照 40 处。第一轮有 5 处没抓到（圆弧弯向、无网络铜的写法、铺铜越界的另外三边、器件焊盘的空网络、封装源最后一行），各补了断言后抓到。能力域检查在工具入口和读取函数里各有一道，只去掉里面那道不会失败，去掉入口那道才失败。

#### 没做的

- 负片层的铜读不出来，只会标出来。
- 盲埋孔只在数据里标 `blind`，没有拿真板验证过。

### 实现记录：画 PCB `jlceda_apply_pcb` 和飞线 `jlceda_read_ratlines`（#234）

原理图画出来以后，PCB 只能改位号和属性，不能摆件、布线、铺铜。这一步让 Agent 能把用例 1 的板子画到「剩飞线」为止；自动布线另开 PR。

#### 调研：写坏了怎么退回去（4.1.128.eafc08c8，半离线，无头会话，临时工程）

没有第三方库能改 `.eprj3`，写入走哪条路上面已经定了（官方编辑器接口）。这里只比怎么撤：

| 做法 | 实测 | 结论 |
| --- | --- | --- |
| 官方撤销 `rollbackCommandGroup` | 返回 `true`，但网络类只撤了一半（`PWR` 还在，只剩 `+3V3`），改过的规则没回来，铺好的铜也没了 | 不用 |
| 不存盘直接关窗 | 编辑会话开久一点（约 35 s），没调 `save` 的改动也会落盘 | 不能指望 |
| 写前备份副本里的文件，关掉会话后逐个放回，重开回读比对 | 每个文件的 SHA-256 和写前相同，回读也相同 | 采用 |

实测到的编辑器行为，检查都是按这些定的：

- 走线和过孔的网络名写什么都收，所以网络在不在要自己查。
- 同一网络的走线相交、相接时会被切开，宽线会把压着的窄线吃掉，圆头盖住的那截也算；0.1 mil 及以下的碎段重开后会丢。所以走线按「铜盖住了哪里」比，不按根数比。
- 同一位置能悄悄叠两个过孔；删一个不存在的 ID 也返回 `true`；零长度的走线会抛异常。
- 从原理图更新只动器件和网表，已有的走线和过孔原样留着，连网络名都不改。原理图里删掉的器件、标了「不转到 PCB」的器件会从 PCB 上去掉。
- 移动器件时，走线留在原地。
- 轮廓里有贝塞尔曲线会卡死编辑器，见 [PITFALLS](PITFALLS/eda.md#用贝塞尔曲线建图元会卡死编辑器2026-12-22)。

#### 做法

- **一次调用一组改动，全有或全无**。参数和执行顺序：`updateFromSchematic`、`layerCount`、`remove`、`netClasses`、`outline`、`parts`（坐标、旋转、换面）、`keepouts`、`tracks`、`vias`、`pours`，最后重新铺铜、存盘。单位都是 mil，Y 向上，和读板的坐标一样。
- **写之前全部查完**（`src/layout.rs`），一次列出所有问题，工程没动过：没有的网络、器件、图层、ID，同一位置的过孔，重复列出的器件，圈不出面积的区域，放不下的圆角，网络同时属于两个网络类，占用已有规则名的网络类等。路径只收直线；收到 `"C"` 会说明这是贝塞尔曲线、会卡死编辑器，没有发给它。
- **写后**：关掉会话，重开，读整块板，和「原来的板加上请求」逐项比：层数、器件的位置角度面、网表、板框、走线、过孔、铺铜、禁布区、网络类和它的规则。多出来的也算不一致。
- **撤回**：写入报错、回复丢了、回读不一致，或者设了 `rollbackOnDrcRegression` 而 DRC 出了新违规，都把备份放回去，再开一次读整块板，和写前逐项相同（连图元 ID）才算撤成。
  - 撤成了：新违规引起的返回 `rolled_back`，带每条新违规的规则、坐标、两边是谁、差多少；其它原因返回 `failed`，写明没有改动。都是 `doNotReplay:false`，改了参数可以再来。
  - 撤没撤成说不准：返回 `unknown_outcome`、`doNotReplay:true`，这个副本不要再用。
- **什么算新违规**：同一条规则、同一层、同两样东西、位置相差不到 20 mil，就是原来那条；两个焊盘之间的，器件搬走了也还算原来那条。没布完的连接（`No Connection`）不算违规，在 `unrouted` 里单独数。
- **`jlceda_read_ratlines`**：只读，返回还差多少条连接、每个网络几条，前 200 条带两端坐标和引脚（`U1.3`）。
- 两个新能力域 `pcb_layout`、`ratlines`。`jlceda_apply_pcb` 标 `destructiveHint`，桌面端按这个标注弹「删除或覆盖文件」的决策卡（`packages/agent-runtime/src/policy.ts`）。

#### 实测（临时工程的宿主式工作副本，经 MCP 子进程，2026-12-22 至 23）

`live_mcp_lays_out_testcase_1` 通过，全程 441.0 s（含先画原理图）。请求在 `tests/fixtures/case1-layout.json`：

| 步骤 | 用时 | 结果 |
| --- | --- | --- |
| 更新到 PCB、电源网络类、圆角板框、天线禁布区、25 个器件、两面铺地 | 83.5 s | `verified`，新违规 0 条、警告 0 条 |
| `jlceda_read_ratlines` | 29.5 s | 与上一步的 `unrouted` 一致，还差 42 条，GND 只差 1 条 |
| 故意短路：一条横穿的 GND 走线，同时改网络类、搬器件换面、加过孔和禁布区，开着 `rollbackOnDrcRegression` | 123.0 s | `rolled_back`，列出间距为 0 的违规；副本里每个文件和这次调用前逐字节相同 |

另外手动跑过：

- 故意摆成器件重叠的板：`verified`，如实报出 8 条违规和坐标；改位置、R9 换到底面、加重叠走线后降到 2 条；按网络删 VBUS 走线，5 段剩 3 段。
- 带前后渲染的一次改动（4 个过孔、1 条走线）138.1 s，图上位置都对。
- 改网络类前后把整套规则读出来比：别的规则都在，数值差不到 0.000001 mm；规则集的名字从「JLCPCB Capability(Two Layers Board)」变成「自定义配置」，差分对间距的上限从 `0` 变成空。从原理图更新、改成 4 层都不动规则。

#### 测试与变异对照

- 单测 11 项（`src/layout.rs`）和放回文件 1 项（`src/project.rs`），模板测试 5 项（`tests/layout_templates.cjs`），mock 跨进程 4 项（`tests/mcp_server.rs`）。
- 变异对照 83 处。第一轮有 8 处没抓到：7 处补了断言后抓到（旁边平行的走线、别的网络的走线、过孔外径、撤回后 DRC 条数、路径里多报一次、和默认规则重名的网络类、空的铺铜）；另 1 处说明「弧线单独比」这段代码是多余的，删了。

#### 没做的

- 走线、铺铜、板框只收直线（板框另有圆角矩形），不能画弧线；已有的弧线照样核对、可以删。
- 不能动丝印文字，器件挪近后位号可能压在一起。
- 只在 PCB 上有、原理图里没有的器件，更新时会不会被去掉没测到：编辑器接口建不出这种器件。两种结果都接受，会列在 `semanticDiff` 里。
- 一次最多 3000 项，没有拿这么大的改动在真机上跑过。
- 自动布线、扇出：另开 PR。

### 实现记录：画原理图 `jlceda_plan_schematic` / `jlceda_apply_schematic`（#232 PR 4b）

`jlceda_apply_changes` 还是 M0 的编辑模板：放件排成一行，连线只建两端的新网络，画不出能看的图。这一步让 Agent 能把用例 1 的原理图真正画出来。

#### 调研：写入走哪条官方接口（本机 4.1.128.eafc08c8，半离线，无头会话，临时工程，2026-12-22）

只比官方编辑器接口，不直接写 `.eprj3`。

| | `SCH_Primitive*`（画布） | `SCH_Source*`（源数据） |
| --- | --- | --- |
| 放 10 个电阻 | 4146 ms | 157 ms |
| 画 20 根线 | 368 ms | 237 ms |
| 位号 | 只得到 `R?`，要再改一次 | 放件时直接给 |
| 要先打开图页 | 要 | 不要，参数里写明工程、原理图、图页 |
| 失败怎么报 | 抛异常或返回空 | `{ok:false, error.code}` |
| 官方标注 | beta，写着「写盘场景请改用 Source」 | `public`，写着「推荐给 CLI」 |

定用 `SCH_Source*`。标不连接（`SCH_SourcePin.setNoConnect`）是 beta，其余写入接口都是 `public`。用例 1 要的操作官方接口都做得到，没有需要交回的缺口。

实测到的行为，方案都是按这些定的：

- **坐标**：单位 10 mil，Y 向上。姿态先逆时针旋转、再左右镜像，8 种组合逐一对过引脚坐标。A4 图框是 x 0–1170、y 0–825，标题栏在右下角。
- **连通只看几何和名字**：
  - 电源、地符号直接压在引脚上不连通，官方 ERC 还会报 `OVERLAPPIN`；中间隔一段线才连通。
  - 线从引脚上穿过不连通，引脚必须是线段的端点。
  - 两个导线对象只共用一个端点也不连通，同一个对象里的几段才连通；分开的对象靠网络名相连。第一版把相接的线写成几个不带名字的对象，J1 的 3 个外壳脚因此掉进 `$1N75`，是写后回读抓出来的。
  - 不同网络的线搭在一起会被静默合并，接口照样返回 `ok:true`。
- **网络名**：导线上的名字会被转成大写，符号上的不会，所以带小写的名字会裂成两个网络。`+3V3`、`USB_D+`、`~RST`、`A.B`、中文等 18 种名字都能原样回读。
- **改属性**：`update` 会整张覆盖属性表，而且只要带了编辑器自己维护的键（`Symbol`、`Footprint`、`Unique ID` 等 9 个）就整个拒绝，所以要先读、合并、去掉这些键再写。
- **官方 ERC 查不出悬空脚**：新工程的默认规则下，悬空引脚、10 个没编号的 `R?` 都报 0 条。ERC 为空不能说明没有漏接，工具要自己列。

#### 做法

- **两个工具**，参数相同（改图的多 `render` / `renderDir`）：
  - `jlceda_plan_schematic` 只读：返回能不能画、全部问题、每个新器件的外框和各引脚坐标。Agent 靠它知道符号多大、引脚在哪，反复调版面不用用户逐次批准。
  - `jlceda_apply_schematic` 写入：标 `destructiveHint`，桌面端按这个标注弹「删除或覆盖文件」的决策卡（`packages/agent-runtime/src/policy.ts`）；转正卡也把它的语义 Diff 和渲染图带上（`apps/desktop/src/worker/diff-card.ts`）。
- **参数**：`parts`（位号、立创料号、坐标、旋转、镜像）、`nets`（网络名加引脚列表，画成网络标签或电源/地/模拟地/保护地符号）、`wires`（经过引脚或坐标点的线，不在一条线上时自动加拐角）、`noConnect`、`properties`，以及 `board`、`page`。引脚写 `U1.3` 或 `U1.VDD`：先按编号找，找不到再按名称，同名引脚全部连上。
- **写之前全部算完**（`src/schematic.rs`）。`resolve.js` 查器件和符号几何，规划器算出每个引脚的位置和每段线，一次列全所有问题。有问题就返回 `failed`，工程没有动过：
  - 位号重复（含别的图页和 PCB 上已有的）、料号查不到或对应多个器件、坐标不在 5 的格点上；
  - 引脚不存在、已经在别的网络上、又要连又标不连接；
  - 器件重叠、引脚重合、线穿过器件；
  - 线会碰到别的网络的线或引脚；
  - 网络名带空格、小写字母，或以 `$` 开头。
  - 只影响美观的列成 `warnings`：符号压住器件或另一个符号、器件出了图框。
- **写入**（`draw.js`）：放件后立刻核对位号和引脚坐标与计划一致，再画线、放符号、标不连接、改属性，最后存盘。
- **写后**：关掉会话，重开回读（`inspect.js`）。整张网表必须等于「原有的加上请求的」，新器件的料号、坐标、旋转、镜像、不连接标记、属性要对得上，原有器件和 PCB 不能变。有一处不同就返回 `unknown_outcome`，`detail` 里逐条写明差在哪，`doNotReplay:true`。写入时丢了回复，即使回读完全一致也按 `unknown_outcome` 报，不重放。
- **结果**：`semanticDiff`、前后渲染图、`warnings`，以及 `openEnds`：没接也没标不连接的引脚、只有一个引脚的网络。
- **限额**：一次最多 100 个器件，引脚加线最多 1000 条。
- **不更新 PCB**：从原理图导入 PCB 归 `jlceda_apply_pcb`。
- **指定图页**：`target.js` 现在接受图页名；只有一页时可以不写，有多页又没写时报错并列出所有页名。其它工具还没有 `page` 参数，遇到多页的板子仍然报错。
- 新能力域 `schematic_draw`，`api.json` 加 `SCH_Primitive` 类和 4 个签名（取自本机 4.1.128）。新增工具会改变 `tools/list`，挂 `contract`。

#### 夹具

`testcases/01-mcu-sht40-board/schematic.json`：`request` 是整张图的参数（25 个器件、15 组网络、2 条线、16 条不连接、1 条属性），`netlist` 是按引脚编号手写的目标网表（14 个网络、79 个引脚）。后面的 PCB 步骤和用例接着用它。它是工具的测试输入，不是评审过的设计：阻容值没有逐条对手册页码，不能拿来放行用例 1。

#### 实测

`live_mcp_draws_testcase_1`（临时工程的宿主式工作副本，经 MCP 子进程）通过，全程 351.68 s：

| 步骤 | 用时 | 结果 |
| --- | --- | --- |
| `jlceda_plan_schematic` 整张图 | 58.0 s | 可画，没有问题和警告（含新版 CLI 首次连接的静态 API 比对，约 12–15 s） |
| `jlceda_apply_schematic` 整张图，带前后渲染 | 110.3 s | `verified`，`openEnds` 两项都为空 |
| `jlceda_read_board` 另开会话再读 | 31.7 s | 网表与 `netlist` 完全一致 |
| 在画好的图上再加一个电容、改一条属性 | 80.5 s | `verified`，只多 1 个器件、改了 2 个网络 |

渲染图逐块看过：没有器件、符号、标签互相压住。夹具工程唯一命名，测完已删除。

官方 ERC（`SCH_Drc.check`，对画好的同一张图单独跑）：0 条。`jlceda_check_design` 这时会失败，报 `insufficient DRC position or identity`：PCB 还没有从原理图导入，官方 DRC 给出一条整板级的 `Import Changes` 违规，它没有对象名，被现有模板当成数据不全。另开 PR 修。

#### 测试与变异对照

- 单测 12 项（`src/schematic/tests.rs`）。`testcase_1_is_drawn_as_its_netlist_says` 用真机录下的器件几何规划整张图，再按上面实测的连通规则算出网表，与手写的目标网表比对。
- 模板测试 4 项（`tests/schematic_templates.cjs`，在 Node 里直接跑模板）、跨进程 mock 测试 3 项。
- 变异对照 49 处，全部被测试抓到。第一轮有两处没抓到（引脚重合、符号让开相邻标签），各补了测试。「有问题就不写」在两个地方都有检查，单独去掉一处不会失败，两处一起去掉才失败。

#### 没做的

- 不能删除、移动、断开已有的东西；画错了要从新的工作副本重来。
- 多部件符号（一个器件分几个单元）还不能放；图上已有的可以读、连线、标不连接、改属性，见下面「画成几个单元的器件」。
- 有多个图页时，官方渲染导出的是 ZIP，带渲染改图未验证。
- 文字标注、总线、网络端口没有做。

### 实现记录：在没有器件的图页上画，不再误报（#375，2026-12-25）

多页工程里往一页空白页画东西，每次都返回 `unknown_outcome`，把原有页上的每一条网络都列成「unexpected」，副本因此报废。真机复现：两页工程（第 1 页 25 个器件，第 2 页空白）的临时副本，`jlceda_plan_schematic` 在 `P2` 放一颗 C14663，结果 `drawable:true`；接着 `jlceda_apply_schematic`，116.6 s 后得到 `unknown_outcome`，`detail` 写 `net +3V3: missing [], unexpected [C2.1 C3.1 …]`，共 14 条网络。

- **根因**：`common.js` 的 `schematic()` 在当前页没有器件时不取网表，直接当没有网络。但网表是整张原理图的，别的页有网络（见 [`PITFALLS/eda.md`](PITFALLS/eda.md)「原理图接口默认只看当前页」）。写前读空白页得到「没有网络」，写后这页有了器件、取到整张网表，比对就把别页的网络都算成这次多出来的。
- **改法**：不管当前页有没有器件都取网表，取不到就报 `missing netlist`。官方接口在空工程上也给网表文件（实测 183 字节，只有文件头，解析为没有网络），所以单页空工程不受影响。
- **测试**：模板测试 `a page without parts has the nets of the other pages`（`tests/single_units.cjs`）；真机测试 `live_mcp_edits_one_page_of_several`（`NEXTEDA_EDA_PROJECT` 指向多页工程，`NEXTEDA_EDA_PAGE` 指定页）。
- **真机**（4.1.128.eafc08c8，隐藏运行，上面那份两页工程的临时副本，经 MCP 子进程）：在 `P2` 放 C99，两脚各接一个新网络，`verified`（127.7 s），语义差异只有 `partsAdded:[C99]` 和两个新网络，`openEnds` 列出这两个单脚网络；源工程逐字节不变。同一工程在 `P1` 上加电容也是 `verified`（120.6 s）。
- **没做**：`jlceda_read_board`、`jlceda_check_design`、`jlceda_export_manufacturing`、`jlceda_render_visuals`、`jlceda_read_ratlines`、`jlceda_apply_pcb` 没有 `page` 参数，多页工程上直接拒绝（`select one schematic page: P1, P2`），不是误报，但用户带来的多页工程还读不了。

### 实现记录：按编号读元件库 `jlceda_read_parts`（#372、#369）

选型检查的料号、引脚两关要对照元件库读回，之前这份 JSON 靠模型从别处抄，插件核不出真假。现在由这个工具读回并写成文件。

- **做法**：新模板 `parts.js`，能力域 `part_read`（和 `part_search` 分开，一边签名变了不连累另一边）。`lib_Device.getByLcscIds` 取厂家、型号、封装和手册链接，只认 `Supplier Part` 和编号一致的那一条；`lib_Symbol.get` 加 `getGeometry` 取引脚。和查料一样跑无头会话、不开工程。一次最多 20 个编号。
- **输出**：返回每颗的读回结果，并把 `{<编号>:{manufacturer,mpn,package,pins}}` 写成运行目录里的 `library.json`。库里没给的字段不写；查不到的编号记 `error`、不进文件；多单元符号和没有符号的记 `pinsError`。文件不覆盖。
- **实测**（4.1.128.eafc08c8，半离线，冷启动）：用例 1 的 5 个编号加 1 个不存在的 `C7`，一次调用 54.6 s（含起编辑器和等库加载）。`C125795` 的库条目没有厂家和手册链接；`C165948` 读出 16 个引脚（`A1B12` 这类合并脚号和 4 个同号类的 `EH`）。结果存成 `testcases/01-mcu-sht40-board/fixtures/library-readback.json`。
- **没做**：按完整型号读回仍是先 `jlceda_search_parts` 找到编号再读；多单元符号的引脚读不出。

### 实现记录：先按编号和完整型号查料（#369，2026-12-25）

原来只有模糊搜索，每个词最多 10 条，AMS1117-3.3、SS34、AO3400A 这三种最常用的料排不进去，模型只能从不相干的结果里挑。

**调研**（4.1.128.eafc08c8，无头会话，不开工程）

| 接口 | 实测 |
| --- | --- |
| `LIB_Device.getByLcscIds` 按编号 | 准。但返回条数不超过问的编号个数，而一个编号可能有几条记录：问 `C15127`、`C20917`，回来两条都是 `C15127`，`C20917` 悄悄没了 |
| 同上，只问 `C15127` | 只回一条没有型号的旧记录 `AO3401A_P`，正在用的 `AO3401A` 回不来 |
| `LIB_Device.search` 用完整型号 | 能找到，但位置靠后：C6186 在第 21 条，C20917 在第 22 条，C8678 在第 48 条 |
| 同上，型号后面加封装或厂家 | 更差：`SS34 SMA`、`AMS1117-3.3 SOT-223` 前 20 条都没有型号一致的 |
| `searchByProperties`、`batchSearchDevices` | 仍然不能用：前者按型号返回 0 条或不相干的，后者报错 |

**做法**

- `library.js`：按编号查时多带一批不存在的编号，回来的条数少于问的个数，才算全部回来了。同一编号有几条记录时取有型号的那条。`jlceda_read_parts`、放器件（`resolve.js`、`edit.js`）、查料共用这一份，原来都会漏。
- 官方说明里，请求失败也返回空列表。所以每次多问一个一定有的 `C25744`，连它都没有就报错，不当成「库里没有」。
- `search.js`：查询是编号就按编号查（立创编号不以 0 开头，`C0402` 按关键词查）；其余整页搜索，每页 100 条，最多 3 页，找到型号一致的就停。含空格的不会是型号，只看第一页。
- `search.rs` 判断结果属于哪一种，写在 `match` 里：

| `match` | 意思 |
| --- | --- |
| `lcsc` | 就是这个编号的料 |
| `exact` | 型号完全一致（不分大小写），各厂家的都列 |
| `similar` | 没有一致的，这些只是相近，不能顶替 |
| `none` | 库里没有符合的 |

- 查询可以写成 `{ "query": "SS34", "package": "SMA" }`。封装按名字的字母段和数字段比：`SOT23` 能对上 `SOT-23-3L`，`SMA` 对不上 `SMAF`。库里没写封装的保留。
- 去掉的不悄悄丢，`dropped` 写明各去掉几条：社区伪编号、没有立创编号的、封装不符的（列出最多 5 种封装名）。没列完的写在 `notListed`，库里没翻完的写 `moreInLibrary`。
- 嘉立创基础库的排前面；相近的里面，型号以查询词开头的排前面；其余按编辑器的顺序。
- 每条只留编号、型号、厂家、封装、是否基础库、一句说明（最多 100 字）。引脚、手册链接、封装按编号用 `jlceda_read_parts` 取。

**前后对照**（4.1.128.eafc08c8，同一台机器，经 MCP 子进程；10 个常见需求，目标料事先选定、编号和型号都先用 `jlceda_read_parts` 读回核对；`limit` 为 10，改前是 `main`（`946b90ef`）的查料代码；样本小，只说明方向）

| 目标（编号） | 查询 | 改前名次 | 改前字符 | 改后名次 | `match` | 改后字符 |
| --- | --- | --- | --- | --- | --- | --- |
| AMS1117-3.3（C6186） | 3.3V LDO SOT-223 | 无 | 5448 | 无 | similar | 2248 |
|  | AMS1117-3.3 | 无 | 5291 | 1 | exact | 2221 |
| SS34（C8678） | 40V 3A 肖特基二极管 SMA | 无 | 5497 | 无 | similar | 1937 |
|  | SS34 | 无 | 5640 | 1 | exact | 2089 |
| AO3400A（C20917） | N沟道MOS管 30V SOT-23 | 无 | 796 | 无 | similar | 413 |
|  | AO3400A | 无 | 5717 | 1 | exact | 2401 |
| AO3401A（C15127） | P沟道MOS管 30V SOT-23 | 无 | 796 | 无 | similar | 413 |
|  | AO3401A | 3 | 5840 | 1 | exact | 2529 |
| ESP32-C3-WROOM-02-N4（C2934560） | ESP32-C3 模组 4MB | 1 | 1372 | 1 | similar | 578 |
|  | ESP32-C3-WROOM-02-N4 | 1 | 1341 | 1 | exact | 504 |
| SHT40-AD1B-R2（C2909890） | 温湿度传感器 I2C DFN | 无 | 5226 | 无 | similar | 1890 |
|  | SHT40-AD1B-R2 | 1 | 792 | 1 | exact | 455 |
| TYPE-C-31-M-12（C165948） | Type-C 母座 16P | 无 | 4500 | 无 | similar | 2434 |
|  | TYPE-C-31-M-12 | 1 | 2991 | 1 | exact | 452 |
| TPD4E05U06DQAR（C125795） | USB ESD 保护阵列 4路 | 无 | 234 | 无 | none | 249 |
|  | TPD4E05U06DQAR | 2 | 6263 | 2 | exact | 1739 |
| 0402WGF1002TCE（C25744） | 10k 0402 电阻 1% | 无 | 5962 | 无 | similar | 2254 |
|  | 0402WGF1002TCE | 1 | 754 | 1 | exact | 440 |
| CL05B104KO5NNNC（C1525） | 100nF 0402 电容 | 无 | 5472 | 1 | similar | 2018 |
|  | CL05B104KO5NNNC | 1 | 737 | 1 | exact | 415 |

| 10 个需求合计 | 改前 | 改后 |
| --- | --- | --- |
| 关键词：目标料在前 10 条 / 排第一 | 1 / 1 | 2 / 2 |
| 完整型号：目标料在前 10 条 / 排第一 | 7 / 5 | 10 / 9 |
| 关键词返回字符数 | 35303 | 14434 |
| 完整型号返回字符数 | 35366 | 13245 |
| 按立创编号查（改前不能按编号直查） | — | 10 / 10，每条 332–458 字符 |
| 一次调用 1 个词（含起、关编辑器会话） | 15–26 s | 19–29 s |
| 一次调用 10 个词 | 20 s | 22–25 s |

耗时两边差别主要是机器当时的负载：时间几乎全花在起编辑器会话上，改后的脚本要多读几页（每页 100 条），10 个词一批时慢 1–5 s。

- 按完整型号查，10 个目标料都列出来了，9 个在第 1 条（`TPD4E05U06DQAR` 有别家的同型号排在前面）。按关键词查仍然很差，所以工具说明写明先编号、再完整型号、最后才用关键词，并且编号不能凭记忆报。
- 另外按编号读回 20 种常用料，全部对上型号，包括原来会漏的 `C15127`、`C20917`、`C8678`、`C6186`，一次 2.7 s。
- 2026-12-26 审查实测（`4.1.128.eafc08c8`，无头会话）：`getByLcscIds` 内部按 100 个编号分块、每块各自截断。单次问 100 个真实编号加 111 个占位（共 211 个）时，因 `C15127` 有 2 条记录，首块 100 个编号被截成 100 条悄悄漏掉 `C125795`（100 < 211 未察觉）；100 个占位后跟 5 个真实编号也只回 5 条漏掉 `C20917`。改由 `library.js` 分批（每批最多 40 个编号、单次请求总长 ≤ 100、满额折半、每批只取本批编号防 `C25744` 重复）后，同一组 100 个真实编号分 3 批（40+40+20，ask 长度 90/91/51）共 306 ms，回 101/101 条、100/100 颗全部唯一解析。

**测试**：`search.rs` 8 项，模板 2 项，跨进程 1 项，真机 1 项（`live_mcp_searches_the_part_library`：9 个查询，加上表 10 个需求的完整型号）。变异 39 处，首轮漏 3 处，补了测试后全部抓到。

**没做**：没有库存和价格；封装只比名字，不认识 `SOP-8` 和 `SOIC-8` 这类同封装的不同叫法，去掉的名字会列出来。

### 实现记录：画成几个单元的器件（2026-12-24）

双运放 LM358 的两半各画一个符号，位号都是 `U4`。原来的读板按位号判重，碰到就报 `missing or duplicate designator`，读板、改图、导出全部用不了。真机复现过。

编辑器接口的行为见 [`PITFALLS/eda.md`](PITFALLS/eda.md)「多单元符号的引脚接口给的是整个符号的脚」。做法：

- `schematic()` 把同位号、同符号、子部件名各不相同的几个符号合成一个器件：`id`、位置、料号取编号最小的那一半，`pins` 是全部引脚，坐标取它所在那一半的，`units` 列出每一半的 `id`、位置、子部件名、料号和引脚号。只画一个符号的器件没有 `units`，其余和以前一样。
- 同位号但符号不同，或两个符号是同一个子部件，仍然拒绝，错误里写明位号。
- 只放了一半的器件，只列放了的那一半的脚。以前会把没放的那几个脚也列出来，坐标还和别的脚重合。
- 画图时每一半的外框都要避开；不连接标到引脚所在的那一半；属性每一半都写，回读也逐一核对。
- 语义差异里第二半的变化写成 `LM358AWPT.2 x` 这样的字段。

真机（`4.1.128.eafc08c8`，隐藏运行，用例 1 的临时副本里加了一颗 LM358，经真宿主）：读板通过，8 个脚的坐标和画布一致；更新到 PCB 后 `U4` 进板，导出五份文件通过，BOM 里 `U4` 只占一行。一次 `jlceda_apply_schematic` 里把第二半的 6、7 脚连成 `BUF`，把第一半的 1 脚标成不连接，再写一条属性，结果 `verified`（172.2 s），再读板 `BUF` 正好是 `U4.6`、`U4.7`。

顺带改了一处说法：静态接口比对没做完（例如机器太忙超时）时，原来的错误开头是「has breaking API drift」，桌面端按这句判成版本不兼容。现在写 `could not compare the API of CLI …, so nothing was run; try again`。

没做：放置多单元的新器件；同一个引脚号画在几个单元上（例如每个单元都画电源脚）按一个引脚算，这种符号没有真机样例，未验证。

## 自检与跨平台探测（#376，2026-12-25）

```bash
nexteda-eda-jlceda self-test [--cli <可执行文件>] [--seed <工程.eprj3>] [--fresh]
```

按顺序查：客户端版本与接口比对、按料号读元件库、读板、DRC、导出原理图、改图并关闭重开回读。每项一出结果就在 stderr 打印一行，全部跑完 stdout 给一份 JSON（`pass` / `fail` / `unverified`，带秒数）；有 `fail` 时退出码 1。不依赖工程的两项在前。读板、DRC、导出共用一个编辑器会话，改图放最后、另开会话。

没有 `fail` 的结果按（客户端版本、客户端可执行文件 SHA-256、适配器可执行文件 SHA-256）存一份在用户缓存目录（Windows `%LOCALAPPDATA%\nexteda-eda-jlceda\self-test.json`），同一个客户端再问直接答并带 `cached: true`，`--fresh` 重新查。带 `fail` 的不存：失败可能出在机器上（比如残留会话），下次要重查。上次没带种子、这次带了，也重查。

- 后四项只在 `--seed` 工程的**临时副本**上跑，原工程不打开、不写。种子工程要是单图页的文件夹工程（在编辑器里新建一个空工程即可）。没给就记 `unverified`。
- 不让自检自己建工程：CLI 只能建在编辑器配置的工程目录里。
- 导出只验原理图那一路，制造文件导出没验。

**实测**（Windows，4.1.128，真客户端，单图页种子，`--fresh`，debug 构建）。**机器忙时量的，空闲时应更快，未验证。** 三次六项全过，种子逐字节未变，跑完没有残留会话。

| 秒 | 第 1 次 | 第 2 次 | 第 3 次 | 中位数 | 最慢 |
|---|---|---|---|---|---|
| 开跑时 cargo/rustc 个数、CPU | 8、10% | 10、76% | 14、58% | | |
| 结束时 | 13、34% | 15、84% | 6、65% | | |
| **先出结果**：第一项（版本与接口比对） | 40 | 47 | 45 | 45 | 47 |
| **先出结果**：前两项（加读元件库） | 63 | 72 | 74 | 72 | 74 |
| 读板 | 62 | 69 | 64 | 64 | 69 |
| DRC | 33 | 31 | 31 | 31 | 33 |
| 导出原理图 | 33 | 30 | 32 | 32 | 33 |
| 改图并重开回读 | 168 | 168 | 148 | 168 | 168 |
| **全套** | 376 | 390 | 372 | **376** | **390** |

表里各项是该项自己的秒数，不含开头读版本和算哈希；量这三次时 sha2 还没开优化，那一段约 11 秒（已计入全套），现在约 2 秒。

另一次负载较轻时不带种子量的，前两项 51 秒。issue 要的「约 1 分钟」：先出结果达到（第一项 45 秒上下），**全套没达到**。同一个客户端第二次问走缓存，2.0–2.4 秒。

分项（同三次，临时打时间戳量的）：

| 秒 | 第 1 次 | 第 2 次 | 第 3 次 |
|---|---|---|---|
| 接口比对（一个 MCP 进程逐条问） | 30.7 | 34.8 | 34.9 |
| 冷启动加第一次读：开工作副本会话到读完 | 49.3 | 54.4 | 49.8 |
| 其中读板脚本一次 | 12.9 | 17.4 | 13.1 |
| 改图脚本 | 20.5 | 18.2 | 17.7 |
| 改后关闭、重开到读回 | 28.8 | 26.8 | 27.0 |

接口比对的代码这次没改；开发中量到过 24–26 秒，随负载浮动。此前记的约 70 秒是负载下整个第一项的耗时，当时没记走的是哪条路，不能算作这次改出来的提速。全套从 9 分 28 秒降到约 6 分 16 秒，改动是读板、DRC、导出共用会话，两次负载不同，没有同条件对照。

剩下的时间：每次工具调用重新连接约 8 秒（版本、doctor、mode 各一个进程），每次 `session list` 1–3 秒，编辑器首次打开会按自己的格式重写工程文件，共用的会话第一次复用时要换掉。

**探测**（`src/detect.rs`）：Windows 查 `PATH`、`ProgramFiles`、`%LOCALAPPDATA%\Programs`；macOS 查 `/Applications`、`~/Applications` 里每个 `.app` 的 `Contents/MacOS`（按可执行文件名认，大陆版的应用名是中文）和 `/usr/local/bin`、`/opt/homebrew/bin`；Linux 查 `/opt`、`/usr/lib`、`/usr/bin`、`/usr/local/bin`、`~/.local/bin`、`/opt` 与 `~/Applications` 里的 AppImage。位置依据官方技能仓库的[探测脚本](https://github.com/easyeda/easyeda-cli-skill)。**macOS、Linux 没有实机，未验证**；Linux 的 `.desktop` 文件没读；离线测试 `detect::tests`。

## 每次工具调用重新连接花在哪（#363 附带项，2026-12-25）

每次工具调用都重新连一遍，原来依次起四个 CLI 进程：`--help`（认版本）、`doctor`、`mode query`、再一次 `doctor`。每个进程冷启动约 2 秒，跟它做什么关系不大。找可执行文件、读工程这些本机动作可忽略；缓存哈希只在 `self-test` 里做，工具调用不算。

**为什么热会话没省下这段**：`warm.rs` 复用的是编辑器会话，不是连接，每次调用仍要核对一遍。而且经宿主时调用结束就关会话（见上文，宿主删副本时会话开着，编辑器会把文件写回来）。

**改法**：`--help`、`doctor`、`mode query` 三个只读进程同时起，重复的那次 `doctor` 去掉；回答照旧逐项核对（版本头、`HALF_OFFLINE`、`connected`、`versionMatch`、`bridgeVersion`）。`mode query` 会顺带拉起没在跑的本地服务，旁边那个 `doctor` 可能看得太早：它说没连上时，按原来的顺序再问一遍。这次调用里要做接口比对时，比对完也重新问。没有缓存任何核对结果。插件进程第一次遇到某个可执行文件（按路径、大小、修改时间认）时先单独问版本：低于基线或新主版本的客户端直接拒绝，不再问它别的；认过之后三个才一起起。所以每个进程的第一次连接仍是两轮。

真机实测（Windows，4.1.128；一个插件进程连续调用 `probe`、`probe`、`read_board`、`read_board`，改前改后各三轮，机器忙：cargo/rustc 5–14 个，CPU 18–70%，空闲时应更快，未验证）：

| 秒 | 改前 | 改后 |
|---|---|---|
| 连接（各 12 次）中位数（最小–最大） | 8.8（6.7–14.3） | 4.4（2.6–12.1） |
| 第二次 `probe` 整个调用（三轮） | 7.6 / 13.3 / 8.6 | 5.1 / 4.4 / 2.9 |
| 第一次 `read_board`（三轮） | 63.7 / 80.6 / 91.5 | 103.8 / 80.8 / 73.2 |
| 第二次 `read_board`（三轮） | 49.6 / 62.7 / 72.9 | 63.5 / 55.7 / 53.9 |

整次读板的波动比省下的几秒大，连接那一行才是这次改动的量。

**没做、下一步最值得的**：读一次板还有很多次 `session list`（改前 12 次调用里 42 次，每次中位 2.4 秒）以及 `open`、`session close`，每次都是一个新进程。改走常驻的官方 `--mcp stdio`（`lceda-pro.call`）单次约 0.06 秒（2026-12-17 实测），要先逐个核对输入字段和错误信封，另开一件。

### 实现记录：官方 CLI 改坏大段文字（2026-12-25）

一次查 10 个关键词时报「没有回答 "肖特基二极管 SMA"」，单独查又正常。原因是回答很大时，官方 CLI 会改掉个别字，不报错。

**最小复现**（4.1.128.eafc08c8，无头会话，不开工程）

```js
// lceda-pro invoke --session <ID> --code-file big.js > out.json
return Array.from({length: 4000}, (_, i) => i + "阻".repeat(17));
```

- 回答应为 230940 字节。实际少了两个「阻」：第 2278 行那个在第 131065 字节，另一个在第 196602 字节。
- 坏处的原始字节：`e9 98 bb ef bf bd ef bf bd e9 98 bb`，应为 `e9 98 bb e9 98 bb e9 98 bb`（只截了坏字前后）。退出码 0，标准错误为空，跑 3 次坏的位置相同。

**是谁改坏的**

- 是官方程序。让 CLI 把标准输出直接写进文件，不经过我们的读取代码，文件里已经是 `ef bf bd`。我们读的时候是整份读完再按 UTF-8 严格解码，拆断的字符会报错，不会变成 U+FFFD。
- 坏的位置每隔 65536 字节一处，和「每 64 KB 一块、各块单独解码，落在分界上的字被拆成两半」一致。按这个规律预先算出位置再实测，换 3 种字符（2、3、4 字节）、4 种偏移，12 组全部对上。落在 CLI 里还是编辑器那一端没有分清，两端都是官方程序。

**两个方向都坏**

| 方向 | 大小 | 坏掉的 |
| --- | --- | --- |
| 回答 | 51–71 KB | 没坏（分界上正好没有字） |
| 回答 | 231 KB | 2 个字 |
| 回答 | 463 KB | 4 个字 |
| 代码文件（含参数） | 54 KB | 没坏 |
| 代码文件（含参数） | 219 KB | 收到 3–8 个 U+FFFD |
| 代码文件（含参数） | 661 KB | 收到 12–17 个 U+FFFD |

代码文件那边更严重：一次画很多器件、带中文属性时，坏字会直接写进图里。

**做法**

- 参数写进代码文件时，ASCII 以外的字都写成 `\uXXXX`；模板本身只准用 ASCII，有测试拦着。
- 脚本的回答由 `answer.js` 转成只含 ASCII 的 JSON 文本，`invoke` 再解析一次。
- 回答里还出现 ASCII 以外的字，说明路上被改过，整份不用，报 `the official CLI damaged it at byte …`。写操作遇到这种情况按「结果未知」处理，重开核对。
- 代码文件的上限仍是 1 MiB，但一个中文字现在占 6 字节，原来占 3 字节，全是中文的参数能放的字数减半。

**修后实测**：同一份 4000 行，发进去再原样要回来，5 组（「阻」3 种偏移，「😀」「é」各 1 种，每组 163–299 KB）一字不差（`live_large_texts_arrive_whole_in_both_directions`）。每次调用 2–3 s，改前改后没有可见差别。

**没做**：没有向官方报告这个问题，要用户同意。`doc api` 等其他命令的输出没有处理：`doc api` 有 75 KB，这次没看到坏字；比对接口签名只用英文名字。

### 实现记录：回答超过 8 MiB 时分段取（#446，2026-12-25）

官方四层参考板（294 个器件）的 `jlceda_render_visuals` 在 `main` 上报 `RESULT_TOO_LARGE`：原理图 SVG、PNG 和 PCB PDF 共 6,487,675 字节，base64 后 8,650,236 字节，编辑器要一次交回。

**上限实测**（4.1.128.eafc08c8，无头会话，不开工程）：

| 回答 | 结果 |
| --- | --- |
| 8,388,000 个 `a` | 收到，8,388,053 字节 |
| 8,388,700 个 `a` | `RESULT_TOO_LARGE: result exceeds 8388608 bytes`，退出码 1 |
| 4,194,304 个 `a` 加 2,200,000 个 `"`（共 639 万字） | 同上：引号转义后占 2 字节，按 JSON 文本算超了 |

**做法**

- `answer.js` 转成 ASCII 后的回答不超过 400 万字就照旧直接交回；更长的存进编辑器的 `globalThis.__NEXTEDA_LEFT__[key]`，只交回 `{key, length}`。400 万字最坏全是引号，转义后 800 万字节，加两端引号仍在 8 MiB 以内；编译期断言守着这条关系，单测守着 `answer.js` 和 `session.rs` 用同一个数。
- `session.rs` 的 `fetch_left` 每次 `invoke` 取 400 万字，核对每段的长度，最后一段的脚本顺带删掉存着的回答。拼好后和普通回答一样整份查有没有被改过的字再解析。
- 取到一半失败，存着的回答留到这个会话关掉；经宿主时每次调用结束就关会话。

**实测**

- `live_mcp_renders_a_project`（四层板的宿主式临时副本，经 MCP 子进程）：通过，91.5 s，三个文件都写进运行目录，源工程逐字节未变。
- `live_long_answers_come_whole_in_pieces`：1400 万字的回答分 4 段取回，一字不差；有两段的分界正好切在转义的引号和转义的汉字中间。

**测试**：`parts_read_by_number_leave_the_library_file_the_selection_check_takes`（mock：按 `0..4000000`、`4000000..末尾` 两段取回，只在最后一段删，少一个字整份拒绝）、`answer.js` 的阈值两侧（`single_units.cjs`）、`the_editor_keeps_an_answer_one_piece_cannot_carry`。变异对照 8 处（不取、从不删、每段都删、不核长度、每段少取一字、改 `PIECE`、改 `answer.js` 的阈值、存错地方），全部有测试失败。

## 残留的无头会话（#363 附带项，2026-12-25）

读元件库、搜料开的是不带工程的会话，原来只在本次进程的临时状态目录里记了一笔，进程一被杀就没人认得。现在和别的会话一样进共享租约目录。

真机（Windows，4.1.128）：先手工开一个无租约的无头会话；起一个进程顶替宿主拉起适配器读元件库，会话开出、租约落盘后 `taskkill /T /F` 连根杀掉；再起一次适配器做 `probe`。结果：带租约的残留会话被关掉，手工开的那个还在。宿主本体没有参与这次测试。离线：`a_server_killed_without_a_project_open_is_cleaned_up_by_the_next`。

**盖不住的一段**：`open` 命令还没返回（约 2–3 秒）时进程就死了，会话号还没拿到，没有租约可写；这种会话下次不会被清，要手工 `session close`。

租约目录在系统临时目录（Windows 是 `%TEMP%`）。打包应用（桌面版 Claude）拉起时，`%LOCALAPPDATA%` 下新建目录会被重定向到包目录，在里面改名报跨设备（错误 17 / `EXDEV`，本机复现）；`%TEMP%` 不受影响，改名正常，所以租约不用改。

## 去掉库里的第二套状态（#363，2026-12-25）

删掉 `fork`、`deliver` 和状态目录模式的 `Adapter::connect`（连同它的 `adapter.lock`、`transactions.jsonl`）：工作副本和审计账本只归宿主。上文里提到它们的记录保留作当时的实测。测试改成宿主式工作副本；要看适配器跑了什么，用只给测试的 `connect_journaled`。

经宿主的真机测试 `crates/host/tests/mcp_stdio.rs` 的 `live_an_edit_is_read_back_and_promoted_through_the_host`（要 `NEXTEDA_EDA_PROJECT` 指一个单图页工程）：拿工作副本、读、放一个电阻（插件关闭重开回读，`verified`）、再读、确认原工程没动、`promote_workcopy` 转正、再拿一份副本读到 `RST1`、`hardware/` 旁没有多出东西。2026-12-25 Windows 4.1.128 通过，共 311 秒（首次读板 91、改图 130、再读 40、转正后读 49）。

```bash
cargo build -p nexteda-eda-jlceda
NEXTEDA_EDA_PROJECT=<工程目录> cargo test -p nexteda-host --test mcp_stdio live_an_edit_is_read_back -- --ignored --nocapture
```

插件自己的 `--ignored` 用例（`client`、`partial`、`round_trip`、`live_mcp_…`）改完**只编译过，没在真机跑**：它们用 `create()` 在编辑器配置的工程目录里建工程，这次不在用户的工程目录下建东西。

## 编辑器脚本能不能关起来（#358，2026-12-25 调研）

`jlceda_run_script` 仍不开放。结论：**关编辑器不可行，要关的是脚本**。

问题不变：脚本在编辑器里能读写工程以外的文件、能联网，在脚本里屏蔽接口可以绕过（#358 的实测表）。项目里已有两套系统级隔离，逐个看能不能用：插件用的 AppContainer（#447），命令护栏用的受限令牌（[命令护栏](命令护栏.md)）。

### 编辑器是怎么跑的（4.1.128.eafc08c8，读 `resources/app/app.js` 加看进程）

- CLI 只是客户端。真正跑脚本的是一个后台主进程 `lceda-pro.exe --no-sandbox --owner`，全用户共用一个，用户自己打开的编辑器窗口也在里面。
- 主进程由 CLI 经 WMI（`Win32_Process.Create`）拉起，父进程是 `WmiPrvSE.exe`。所以**给 CLI 套容器、受限令牌或作业对象，都管不到它**。
- 它启动时关掉了 Chromium 自己的沙箱（`--no-sandbox`）。
- 数据位置写死：`文档\LCEDA-Pro`（工程、元件库、设置）和 `%LOCALAPPDATA%\LCEDA-Pro`。命令行上的 `--userData` 只在过滤参数时出现，主进程不读它的值，**开不出第二个独立的编辑器**。

### 绕过 CLI，直接在 AppContainer 里起主进程（实测）

把安装目录复制到 `D:\` 下的临时目录，只给容器读这个副本，没有碰用户的数据和正在运行的编辑器：

| 试了什么 | 容器外 | 容器里 |
|---|---|---|
| 读副本里的程序文件 | 可以 | 可以 |
| 解析真实路径（`fs.realpathSync`） | 可以 | 拒绝：读不了盘符根目录 `D:\` 的属性，`C:\`、`E:\` 也一样 |
| 建命名管道（CLI 靠它和主进程通信） | 可以 | 失败（`EADDRINUSE`） |
| 起主进程 `--owner` | 没有试，会动用户的数据 | 约 2 秒后退出，`Unable to find a valid app` |

退出的原因推断是真实路径解析被拒，没有改盘符根目录的权限去证实。就算这一关过了，还有两关：管道建不了，用户的 `文档\LCEDA-Pro` 必须整个放开给它，那正是要保护的东西。

### 几种做法

| 做法 | 结论 |
|---|---|
| 给 CLI 套 AppContainer 或受限令牌 | 没用，脚本不在它的进程里跑 |
| 编辑器主进程进 AppContainer | 不可行，见上表 |
| 编辑器主进程用受限令牌 | 不合适（没有实测）。它的思路是「大多能碰，少数几处不能」，而脚本要的是「默认什么都不能碰」；它也不管联网。而且要先关掉用户正开着的编辑器 |
| 另建一个 Windows 账户跑编辑器 | 能隔开数据目录。但建账户、按账户限制联网都要管理员，`D:\` 这类盘默认所有登录用户都能读写，还要另外登录和激活嘉立创。没有实测 |
| 虚拟机、Windows Sandbox | 家庭版没有 Hyper-V 和 Sandbox，不能当默认方案 |
| **脚本不进编辑器**：在插件用的容器里跑，`eda.*` 每次调用由宿主核对后代为执行 | **建议**，见下 |

### 建议的做法（方案，没有动手）

1. 模型写的脚本在一次性的 AppContainer 里用 Node 跑：读不到文件、联不了网、起不了程序，这些 #447 已经实测过。
2. 脚本里的 `eda` 是个代理对象，每次调用变成一条消息（类名、方法名、参数）发给宿主。
3. 宿主按名单放行：画图、布线、查询、DRC 这些类可以；`sys_FileSystem`、`sys_ClientUrl` 和其他能碰文件、网络、别的工程的一律不给。名单只写允许的，新出的接口默认不给。参数只能是数据，不能是函数或代码。
4. 放行的调用由我们自己的固定代码在编辑器里执行，绑定当前工作副本。

动手前要先弄清三件事：

- **速度**。现在每次 `invoke` 大约 1 秒，一次一条不能用。要在编辑器里留一段常驻的固定代码收发消息，或者攒一批一起发；两种都没有实测。
- **返回的对象**。`eda` 返回的图元带方法，跨进程只能传编号，要核对常用的类能不能这样用。
- **名单里的接口有没有参数能间接碰文件**，例如导出路径，要逐个核对。

在这之前，批量修改继续用已有的、逐项核对过的工具。#358 的四条验收都还没有做到。

## 3D OBJ+MTL 导出（#448，2026-12-27）

- 新增 MCP 工具 `jlceda_export_3d`（能力域 `export_3d` 独立门控，调用官方 BETA 接口 `PCB_ManufactureData.get3DFile("board", "obj", ["Component Model", "Via", "Silkscreen", "Wire In Signal Layer"], "Outfit", true)`）；仅支持 `format: "obj"`（STEP 等格式在开会话前即拒绝），超 4 MB 载荷走现有 `answer.js` 分段回传，落盘前校验 ZIP 防穿越、64 MiB 解压上限与 OBJ/MTL 结构，输出 `board.obj` 与可选 `board.mtl` 到宿主 `runDir` 下的 `nexteda-3d-*` 目录。OBJ 里的 `mtllib` 行统一写成 `mtllib board.mtl`（没有材质文件时去掉），其余字节不动，这样用别的软件打开也找得到材质。
- Windows 国内版 `4.1.128.eafc08c8`（半离线）无头实测（隔离临时工作副本，跑后 `OPEN_SESSIONS=0`）：
  - 双电阻夹具 `nexteda-6Cao3R6GWP3hr1Zy`：耗时 11.6 s，`board.obj` 321,233 B（3,207 面）、`board.mtl` 585 B（7 种材质）。
  - 25 器件用例 1 完整板（空白种子副本套用 `schematic.json` + `case1-layout.json`）：耗时 20.1 s，`board.obj` 3,479,857 B（36,191 面）、`board.mtl` 2,527 B（31 种材质）；坐标系为 mm（X 0.01..51.96、Y 0.01..30.47、Z -1.75..3.25，`+Z` 为顶面高度），含 `mtllib board.mtl`。
  - 实板在 `plugins/view-3d`（#563 沙箱 CSP iframe，Intel UHD Graphics 集显 ANGLE D3D11）首帧渲染 114.2 ms、60 帧轨道均帧 5.96 ms（167.7 FPS）、外网请求 0，点击准确拾取 `U1`、`J1`。BETA 接口行为随编辑器版本变化风险以独立 `export_3d` 能力域隔离。
