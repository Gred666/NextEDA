# 嘉立创 CLI 适配器

## 调研

2026-12-05 在 Windows x64 上实测国内专业版 `D:/lceda-pro/lceda-pro.exe`，CLI 和运行服务均为 `4.1.123.e61f456f`，编辑器运行时报告 `4.1.123`，模式为 `HALF_OFFLINE`。使用官方 CLI 和本机 `doc api` 查询签名。本文的操作限定在新建的临时工程 `Resonance-M0-327c282c5b`。八个隐藏会话均由本次实验创建并销毁。对应 #2、D15、D19、D34。

### 复用复核（#165）

[复跑和样本](REVIEWS/2026-12-12-backend-recheck.md)。以下都是合成对照，不是新一轮实板验收。

- **启动、会话和工程副本**：沿用 `std::process::Command`、文件锁、`tempfile` 3.27.0 和 [wait-timeout](https://docs.rs/wait-timeout/0.2.1/) 0.2.1（MIT 或 Apache-2.0；前两者随 Rust 维护，后者 2025-02 发布）。3 s 休眠子进程给 50 ms：`process::tests::timeout_is_recorded_as_unknown` 和 Python 3.12 `subprocess.run`（PSF，标准库）都超时，只有适配器还须记录结果未知。直接子进程被收回不等于编辑器撤销；`session.rs` 按租约恢复，`project.rs` 验证源文件清单，`actions.rs` 重开回读，不能用重试代替。`adapter.lock` 不是 #134 的工程单写锁。未测进程树回收或输出峰值。
- **版本**：数值前三段用于最低版本，模板还锁完整构建。`semver` 1.0.28 实测拒绝 `4.1.123.e61f456f`，不把厂商后缀剥掉冒充已核模板。本机 `doc api --search` 对 `beginCommandGroup`、`cancelAutoJob`、`getSimulationNetlistFile` 各命中 1 个类，`virtualOpenProject` 为 0；声明不是行为，⑤ 仍需隔离工程探针。
- **表格和容器**：已有 `csv` 1.4.0（MIT 或 Unlicense）、`zip` 4.6.1（MIT，锁定旧主版本，上游已有 9.x）；Python `zipfile` 仅作对读。保留解压总预算、实读长度和位号、数量、料号、位置核对，角度仍精确比较（#60）。**不能据此断言可下单**：PADS 同源复读；ZIP 铜层只查末个 `.GTL` 的两个标记，孔只对指定通孔文件，不查内层、底层、板框和跨层连通。
- **解析与电测**：同 `export.rs` 通过夹具，现有代码接受空顶铜；[Gerbonara](https://pypi.org/project/gerbonara/1.6.3/) 1.6.3（Apache-2.0，2026-04 发布）读出 **0** 个图形和 **1** 个钻孔，中心 (2.54, −5.08) mm、孔径 0.3048 mm。另造两条 IPC-D-356 记录，R1.2、R2.1 同网及后者改网均可辨认；该版读取用 `pin`，两条 `pin_num` 都是 `None`。电测点是独立参照，不是从铜和钻孔提网的替代品。建议先用库做差分基准（#171），不把 Python 引入信任核心。真实 IPC-D-356 导出、层跨度、整板连通未验证。

### 启动和会话

| 检查 | 实测结果 |
| --- | --- |
| 版本和服务 | `--help` 首行含完整 CLI 版本，`doctor` 的 `connected` 区分服务在线与离线；离线时它也以 0 退出。在线时还需检查 `versionMatch`。 |
| 冷启动 | 经用户许可，确认会话全已关闭后执行 `stop`。紧接着 `doctor` 报 `connected:false`；单独执行 `open --headless true`，墙钟 8172 ms，随后 `doctor` 报版本相符。首次 `mode query` 后也观察到服务从离线变为在线，因此冷启动测试将它放在单独一轮。 |
| 退出码 | 成功的读写、关闭、导出均为 0。实测 `invoke` 内异常为 1，标准输出仍有错误 JSON，标准错误有诊断。PCB 检出 7 条违规时进程退出码仍为 0。 |
| 销毁 | `session close --session <id> --destroy` 返回 `closed`。同一服务进程内，已销毁的会话仍可能留在 `session list`，可以从 `status` 区分。实验结束后 `doctor` 再次报离线。 |

### 虚拟打开工程的实机反例

#77，2026-12-12，Windows x64、国内版 `4.1.123.e61f456f`、`HALF_OFFLINE`。[官方类型 0.4.33](https://www.npmjs.com/package/@jlceda/pro-api-types/v/0.4.33) 的 `index.d.ts:3481–3536` 在方法上标注 `@alpha` 和 `@recommendedFor cli`，类注释则写「占位实现」，预期返回 `NOT_IMPLEMENTED`。本机 `doc api` 搜索没有命中，精确查询报 `DOC_QUERY_FAILED`，这两项均不证明运行时是否有该方法。

- 在独占的无工程隐藏会话检查，`eda.dmt_SourceProject` 是对象，`virtualOpenProject`、`closeVirtualProject` 和 `getAllVirtualOpenedProjects` 都是函数。直接调用列表方法，CLI exit 1、外层 `EXECUTION_ERROR`，`cause.name=SYS_ApiError`、`cause.code=UNSUPPORTED`，耗时 1062 ms。
- [真机反例测试](../crates/nexteda-eda/src/virtual_open.rs) 新建单独的临时工程，确认关闭后，在空白隐藏会话调用 `virtualOpenProject({cPath})`，参数为该 `.eprj3` 文件的绝对路径。实测**抛出** `SYS_ApiError / UNSUPPORTED`，消息「DMT_SourceProject.virtualOpenProject 尚未实现」，不是返回 `NOT_IMPLEMENTED`。测试脚本捕获此拒绝，故外层退出码是 0；整次 `invoke` 墙钟 3631 ms，CLI 报 2570 ms，脚本内计时 0 ms（毫秒分辨率）。没有拿到工程 ID 和文档树，未测试虚拟关闭成功路径。测试前后临时工程文件清单和哈希一致，自有会话关闭、测试目录删除。全程未停用户服务。
- **继续用已有隐藏会话读取**。拒绝耗时不是读工程耗时，不能拿来和 8172 ms 的冷启动比较。以后若行为改变，反例应失败；先验证工程身份、同一输入的图页和网表、关闭无残留，再在相同冷热条件下计时。不能因 `typeof`、文档推荐或外层成功把本机状态标成已核。

复跑：`NEXTEDA_EDA_CLI=D:/lceda-pro/lceda-pro.exe cargo test --locked -p nexteda-eda --lib virtual_open::virtual_open_is_not_a_read_path -- --ignored --exact --nocapture`。实测 49.17 s。仅测试构建包含此调用；若发生未知异常或行为变化，保留临时工程和日志供检查，不重复打开。

### 建工程、连线、关闭重开

1. 从空会话建临时工程，打开新工程、等待工程树并查询文档。第一次读到空列表，显式 `createBoard()` 后返回 `Board2`，此时还能读到 `Board1`。全程以返回的板名选择原理图与 PCB。
2. 用 `getByLcscIds(["C25804"])` 查到 `0603WAF1002T5E`，核对 `Supplier Part`。本版帮助把形参展示为 `string`，本次用数组调用成功。取符号及引脚几何后放置 R1、R2，使用回读的引脚端点 (20, 0)、(60, 0) 创建一根名为 `M0_LINK` 的正交线。
3. 等 Source 落盘，打开目标图页，等图页就绪和画布一致性后保存，再次等待落盘。关闭会话，从磁盘的 `.eprj3` 清单重开。首次立即读取失败；等工程树就绪、核对 UUID 后，两个器件 ID、料号、坐标、引脚及 PADS 网表的元件与网络段与关闭前一致：`M0_LINK = R1.2 R2.1`。网表注释含导出时间，不能直接比较整文件字节。重开后友好名转成了小写。

### 检查和导出

| 实测项 | 返回值或磁盘证据 |
| --- | --- |
| 原理图检查 | `sch_Drc.check(true,false,true)` 返回 3 条 `OBJECTOUTSIDESHEET` 警告，每条有 `type/rule/primitives`，图元含 ID、图页 UUID 和名称；本例结果没有坐标字段。 |
| PCB DRC | 原理图导入 PCB 后回读到 R1、R2。加入板框和相距 8 mil 的两个异网过孔（孔径 12 mil，外径 24 mil），`checkDetailed` 返回 `state:"failed"`、7 条明细，7 条都有 `position.x/y`。例如过孔间距项位置 (9, −286)，带图层、双方对象及类型、规则和限值。此时 `failedItems` 为 0。 |
| 叠层 | `getStackup()` 返回 9 项，其中铜层 2 项，介质 FR4 1 项。顶层字段为 `layers/totalThickness/unit`；层字段为 `layerId/layerName/layerType/kind/material/thickness/permittivity/lossTangent/isKeepIsland/zIndex`。本板总厚度 62.99311199999999 mil，部分字段为 null。 |
| 网表 | 默认产物是 `.enet`，内容以 JSON 版本 `2.0.0` 开头。显式选 `PADS` 后实际保存 243 字节，首行为 `!PADS-POWERPCB-V9.0-MILS-CP936!` 加生成器版本，含两颗电阻及两端网络。 |
| BOM、坐标 | BOM 340 字节，1 行、数量 2、料号 C25804。坐标文件 1062 字节，有 R1、R2 两行和毫米单位，R1 的中心为 (1.461, −5.737) mm。两份 `csv` 实为带 BOM 的 UTF-16LE、制表符分隔。 |
| Gerber、钻孔 | 默认导出 ZIP 13488 字节、13 个成员，逐成员 CRC 检查通过。有板框 GKO 和两份 PTH 钻孔文件，均有 `M48`、`T01C0.30480` 及两条实际钻孔坐标。过孔坐标按 0.0254 mm/mil 换算后相符。此夹具只含金属化通孔。 |

### 同时改图与回滚

两次实验使用不同渲染器打开同一临时清单。观察方只读，写入方分别走 Source 修改和编辑器画布修改。画布试验直接调用编辑器的修改与保存接口，未做人工鼠标操作。

| 实验 | 观测 |
| --- | --- |
| 另一窗口用 Source 移动 R2 | 写方回读 y=40 且落盘完成，页文件 SHA-256 已改变。观察方随后仍读到 y=0，网表保留 R2.1；下一次采样读到 y=40，网络已失去 R2.1。 |
| 另一窗口在画布移动 R2 | 写方保存并回读 y=20。写命令完成约 1 秒后，独立观察方仍读到 y=0；约 13 秒时采样读到 y=20。这是两个采样时点，不能据此推定同步延迟上限。 |
| 开着画布恢复页文件，未继续改图 | 原子替换为 y=0 检查点后，磁盘哈希立即匹配。画布此时保存返回成功，回读仍是 y=60。后续读到 y=0 和原来的两端网络；本轮未观察到磁盘内容被覆盖。 |
| 开着画布恢复，同时保存另一项改动 | 写方先读到 R2.y=60，等磁盘已替换成 y=0 的检查点，再仅把 **R1.x** 改为 10 并保存。磁盘哈希再次改变。销毁窗口、从磁盘重开后为 **R1.x=10、R2.y=60**，原来的两端网络消失。恢复内容确实被覆盖。 |
| 关闭工程再恢复 | 关闭所有打开该临时工程的会话，恢复同一个页文件，重新打开。两个器件、引脚及网表均与基线一致。该结果覆盖单页检查点。多文件事务和断电恢复尚未验证。 |

检查点和故障注入只处理该临时工程自己生成的图页，未构造设计文件。恢复时先验证绝对路径、当前文件哈希与检查点，再将原始字节写到同目录新文件并用 `os.replace` 替换。并发复现使用两个独占标记文件协调顺序：画布读取旧值写出 `race-ready`，磁盘替换并核对哈希后发出 `race-go`，然后才允许画布修改 R1。禁止将实验命令原样指向已有工程。

### 验证边界

本次已验证 Windows 国内版 4.1.123 的 M0 操作。国际版、macOS/Linux、最低版本 4.1.118、非金属化钻孔、与工厂标准叠层的匹配、各类违规是否都有坐标，以及 Rust 转 SPICE 的正确性均未验证。实验中的故障板仅用于验证检查和导出。

## 单单元符号的工程库证据

#145、#95，2026-12-12。问题：`Pin.unit` 需要的是符号单元号，不能把 `subPartName` 末尾数字当作答案，更不能把多单元器件的共享脚都编成 1。对照 [0.4.33 官方声明](https://www.npmjs.com/package/@jlceda/pro-api-types/v/0.4.33) 中的 `ILIB_SymbolItem`、`ILIB_DeviceItem`、`ISCH_PrimitiveComponent.getState_SubPartName`、`LIB_Symbol.get` / `getGeometry`，在国内版 `4.1.123.e61f456f` 半离线临时工程实测：

| 读取路径 | C25804 实测 | 用途 |
| --- | --- | --- |
| Source `subPartName` 与画布 `getState_SubPartName()` | 都是字符串 `0603WAF1002T5E.1`，不是示例里的 `undefined` | 核对当前实例的子部件名，不能仅凭名字判单元 |
| `lib_Device.getByLcscIds` 唯一命中后 `lib_Device.get` | 32 位库 ID；`subPartNames` 是含上述名字的单项数组，不是注释写的空数组 | 对照，不是工程内版本的证据 |
| 画布 `getState_Component()` 的 16 位 ID | 与返回的来源库 UUID 联用，`lib_Device.get` 没拿到器件；改查 `project` 实测抛错 | 不走该路径，不回退到在线目录 |
| `getState_Symbol().uuid` + `project` | `getProjectLibraryUuid()` 返回 `project`。`lib_Symbol.get` 的 UUID 与画布一致，返回单项 `subPartNames`；`getGeometry` 的 UUID 一致，脚号与脚名分别为 `2/2`、`1/1` | 直接使用本工程的符号和几何，不用来源库 UUID |

实现见 [`common.js`](../crates/nexteda-eda/templates/v1/common.js)。每次 `schematic()` 单独建缓存，同一个工程符号至多查一次属性和一次几何。对每个实例分别核对画布与 Source 位号、子部件名、工程符号 ID 和**唯一**子部件、全量无重复的脚号与脚名（不依赖返回顺序）。只在全部匹配时记 `singleUnits[位号] = {symbolId, subPart, unit:1}`。缺名、缺几何、多单元、引脚不一致均无此项；API 抛错不当作空结果。不是所有引脚都已知时，IR 不应撤销单元字段缺口。#189 只提供原始证据。#209 在已有 `read_ir` 入口消费证据，不增加 CLI 查询，不要求原生诊断也先生成 IR，不赋予任何宿主能力状态。

离线 `node --test crates/nexteda-eda/tests/single_units.cjs` 直接执行随产品安装的模板，覆盖重排、冲突、缺数据、跨实例与跨读缓存边界、异常。真机分别跑 [#43 两条命令](VERIFICATION.md#嘉立创eda-写入与重开回读43)。初测部分写入 98.14 s，第二次放 R1 失败，重开只读回第一颗及其单元，不重放、未交付。正常 230.04 s，重开后 R1、R2 共用同一个工程符号，两者均有单元 1 的依据；两张网表、两条 DRC 和四份导出通过原有断言。随后修正首实例不匹配可能污染缓存的边界，并补不同实例共用符号的反例。Node 24.10.0 四项通过。修正后再跑部分写入 92.19 s 通过，正常双件路径在下面的隔离集成树中复测。耗时为整条测试，不是单元查询的开销。

与 #182 的基准生成器组合时需要重新采集 CLI 签名。独立目录重生对照，37 → 38，仅新增 `LIB_Symbol.get(symbolUuid: string, libraryUuid?: string)`；其余条目不变。静态签名不是行为证明。

**D61 早期隔离集成实验（不是正式端口）**。在临时目录组合 #180、#182–#185、#187、#188 与本节模板；仅在该实验里让 `read_ir` 消费 `singleUnits`：要求单元值为 1、工程符号 ID 非空、子部件名与该位号的 Source 一致，对应引脚才有单元；只要还有任一引脚未知就保留字段缺口。四块未核能力不变。用真机 `round_trip` 的空白副本读出基线，在发编辑前按下列步骤构造预期：

1. 两次 `AddComponent` 用夹具指定的料号和 R1、R2；`Connect(R1.2, M0_LINK, None)` 建网。再用 `None` 加 R2.1 实测被 `expect` 拒为 `Stale`。改用前三条 `expect` 生成的单脚网指纹，再计算四条 op 的完整预期。没有从写后结果反推预期。
2. 仍由旧 `Change` 执行两件一线，关闭重开，对实际 IR 调 `reconcile`。四脚均为 `Some(1)`，`mismatches`、`insufficient`、`invalid` 均为空。再独立读取同一工作副本，全部块和快照哈希一致（`9da8f84d…974c926b`）。
3. 在读回 IR 的内存副本里复制一颗器件，改为 R3、清空原生句柄，重跑同一份预期。只报 `Component(R3) / Unexpected`，未把 R3 写入真实工程。隔离集成树两包常规测试 35 项通过、7 项忽略；上述真机用例连同 DRC 和四份制造文件核对共 322.15 s，临时工程已清理。该实验不表示真实 `EdaPort::apply` 已接通，也不表示跨适配器哈希已验收。

## ⑤ 能力、差异和事务等级（#77，2026-12-12 调研与方案）

> 后续进展：本节方案中的只读能力契约（#181）、本机能力探针（#180）、CLI 静态帮助差异（#182）、错误分类与副作用恢复（#184）及 `virtualOpenProject` 实机反例（#185）均已合入主干；下文保留 2026-12-12 调研原始记录与设计依据。

### 调研

2026-12-12，`6dc30a8`、Windows、Node 24.10.0、国内版 `4.1.123.e61f456f`。`probe` v1 已有适配器、客户端、声明清单，没有事务等级；`AdapterSnapshot` 拒绝自报在场和已核。现有 `Adapter::connect` 还要求完整构建精确匹配，不能用本节的调研结果绕过它。D52、D59 定义的已核只能来自本机宿主的独立一致性探针。

- [官方类型](https://www.npmjs.com/package/@jlceda/pro-api-types/v/0.4.33) 0.4.33（Apache-2.0，npm 元数据 2026-12-08 更新）和随编辑器发布的 `doc api`（厂商 CLI，仅外部调用）是两个独立的声明来源。用 [TypeScript Compiler API](https://github.com/microsoft/TypeScript/wiki/Using-the-Compiler-API) 5.9.3（Apache-2.0，固定测试版）而非正则识别类、字段、重载与直接调用。它只用于生成期，不给 Rust 应用增加 Node 运行时。
- 裸 `doc api` 返回 728 个不同的类型名，不是方法表。`templates/v1/*.js` 中直接写作 `eda.字段.方法(...)` 的方法共 36 个，另加 `virtualOpenProject` 作为对照。37 项都有类型声明，36 项能查到 CLI 方法详情，35 项至少有一个重载的参数名和顺序相同。**这不是 35 项签名兼容或已核**，别名调用、动态分派、返回类型等价性和运行行为不在本轮统计内。一次串行测量 39.160 s（含目录与 AST），不能每次打开工程同步重扫。脚本输出的是含注释等元数据的声明摘要，变化只触发复核，不判定破坏兼容。
- 反例一：`PCB_Document.importChanges` 在类型文件只有 `uuid?: string`，本机帮助还有 `force?: boolean`，`edit.js` 正在用第二参。反例二：`doc api --search virtualOpenProject` 是 0，按类和方法精查则 exit 1、`DOC_QUERY_FAILED`，明确 `@alpha` 不下发帮助。不能从搜索未命中推出能力已删除。`--class-name` 和 `--search` 同传实测 exit 1、`INVALID_ARGS`。
- `lceda-pro --mcp stdio` 按 [MCP tools/list](https://modelcontextprotocol.io/specification/2025-06-18/server/tools) 协商 `2025-06-18`：3 个工具 `lceda-pro.help`、`lceda-pro.discover`、`lceda-pro.call`，无下一页。它们不是 3 个语义能力。未调用工具，未开 HTTP 服务。D15 不变。

复跑（Git Bash，临时依赖、不打开工程）：

```sh
d=$(mktemp -d)
npm install --prefix "$d" --ignore-scripts --no-fund --no-audit @jlceda/pro-api-types@0.4.33 typescript@5.9.3
export NODE_PATH=$(cygpath -m "$d/node_modules")
time node docs/experiments/eda-capabilities.cjs
lceda-pro doc api --class-name PCB_Document --method-name importChanges
lceda-pro doc api --search virtualOpenProject
lceda-pro doc api --class-name DMT_SourceProject --method-name virtualOpenProject
lceda-pro doc api --class-name SCH_ManufactureData --search getNetlistFile
# 后两条预期 exit 1。只列工具，不调用：
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"nexteda-probe","version":"1.0.0"}}}' '{"jsonrpc":"2.0","method":"notifications/initialized"}' '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' | lceda-pro --mcp stdio
```

### 方案与验收

1. **声明**：仅手写语义能力到原生方法的映射，版本化保存两侧来源、完整构建、缺失原因和必要签名。先覆盖 M1 的工程副本、抽取、放件、连线、保存和重开。原生名不进入公共 IR。按同一来源分别报告新增、删除、签名变化、不可查询；来源冲突单列，查询失败不能当空清单。
2. **在场和已核**：宿主核对 CLI、服务和模式后才标在场；有声明和方法详情也不能标已核。版本变化先输出差异，不给新构建写权限。隔离双电阻夹具实测修改、重开、网表成员、附带改动和部分失败。缓存键至少含适配器版本、客户端完整构建、模式、模板与探针摘要；任何一项变化不复用已核。失败保留原因，不能降为仅看版本号。
3. **事务等级**：沿用原生、模拟、无。当前整批仍是模拟：工作副本、检查点、事务日志和回读；PCB 单文档命令组声明不说明跨文档原子性。`OpSupport` 是单条改动支持度，不能拿来代替整批事务等级。`Probe` 严格解码，增加等级与差异查询另走版本化 `contract`，不能给旧 v1 静默添字段。
4. **错误和恢复**：缺能力且未写才是 `unsupported`；写前指纹不符是 `stalePrecondition`；可证明无未决影响的文档查询失败是 `failed`（保留原码）；写后超时、部分落盘或无法核对按 `outcomeUnknown`，禁止重放。用进程超时、部分写入、回读自报已核三个反例守住。`REQUEST_TIMEOUT`、`VALIDATION_ERROR` 的 CLI 原始载荷本轮未验证。
5. **免开前端读工程未验证**：仅在独占临时工程比较 `virtualOpenProject` 与已有隐藏会话路线，同输入、同服务冷热条件，各 3–5 次交替，核对同一工程身份、网络成员、关闭后无残留才比较中位数。旧的 8172 ms 是冷启加打开，不是同任务基线。未获许可不停止用户服务，不在真实工程试探。⑤ 不以此接口可用为前提。

## #59 原生走线、通孔与线宽 DRC

2026-12-09 在 Windows x64 嘉立创EDA 国内版 `4.1.123.e61f456f`、`HALF_OFFLINE` 模式下实测。CLI `doctor` 返回 `connected:true`、`versionMatch:true`，编辑器报告 `4.1.123`。以 #43 的 C25804 双电阻合成工程为种子，只在 `D:/LCEDA/projects` 内与种子同级新建的 `nexteda-pcb-routing-` 副本执行。等待 `dmt_Project.waitForReady`、`dmt_EditorControl.waitForDocumentReady`；导出原理图网表前还等待 `sch_Document.waitForAllDocsConsistent`。

| 阶段 | 实际参数与返回 |
| --- | --- |
| 走线 | `pcb_PrimitiveLine.create(net, layer, startX, startY, endX, endY, width, locked)` 用 `M0_LINK`、顶层 `1`、10 mil、`true`。两段为 `(87.2, −225.9) → (124.9, −225.9) → (162.6, −225.9)` mil。两端取自 R1.2、R2.1 焊盘回读，中点取整至 0.1 mil。返回 `8e51b80fb6e09ff3`、`24a446a75c0db800`。 |
| 通孔 | `pcb_PrimitiveVia.create("M0_LINK", 124.9, -225.9, 12, 24, 0, null, null, true)` 返回 `6577355b138cb804`。中心、孔径与外径均为 mil，`0` 是本机 `doc api` 的 `VIA`。创建返回的盲埋孔规则名为 `null`，画布回读和重开均为空字符串。 |
| 保存、重开 | `pcb_Document.save()` 返回 `true`，销毁窗口后 `pcb/pcb1.epcb2` 哈希与种子不同。独立会话中 `getAll` 读回同一工程、PCB、图元 ID、网络、几何及 `locked:true`。原理图与 PCB PADS 网表的 `M0_LINK` 均为 `R1.2 R2.1`。 |
| DRC 对照 | 空板布线前的 `checkDetailed({includeGroups:false})` 返回 `failed`、两条 `No Connection`，分别定位到 R1.2、R2.1。正常布线并保存后以及重开后均返回 `passed`、零条明细。 |
| 窄线故障 | `getNetRules()` 给出 `Track:default`，活动规则 `copperThickness1oz` 顶层最小宽度为 `0.127 mm`（5 mil）。第三个会话用 `pcb_PrimitiveLine.modify(id, {lineWidth:2.5})` 缩窄第一段并读回 2.5 mil。DRC 返回 `failed`、一条顶层 `Track Error`，对象 `8e51b80fb6e09ff3`，位置 `(106.05, −225.9)` mil。进程退出 0、外层 `ok:true`、`failedItems:0`。 |

写入、重开只读、窄线对照的成功 `invoke` 墙钟分别为 14,314、10,769、11,390 ms，CLI 的 `durationMs` 为 13,357、9,790、10,392。编辑器内创建通孔和两段线分别为 16.3、19.5、28.7 ms，保存 737.5 ms，窄线修改 16.7 ms。含三次开关会话和就绪探测的夹具阶段为 60,392 ms。`session close --destroy` 三次均返回 `closed`。删除副本后，根目录清单和种子的六个文件 SHA-256 与运行前一致。

圆弧的 `PCB_PrimitiveArc.create` 在本机文档中标为 Beta。`PCB_PrimitiveVia.create` 可接受 `viaType` 与 `designRuleBlindViaName`，后者由规则定义起止层。圆弧写入、走线间距故障、盲孔与埋孔的写入和回读、国际版、macOS、Linux 均未验证。此轮的正反例覆盖直线、通孔、连通性和线宽，供 M5 的原生写入路径取证。

用 [#43 双电阻夹具](VERIFICATION.md#嘉立创eda-写入与重开回读43)生成的已关闭、无铜线和过孔的合成工程复跑。替换下面的种子清单路径。探针会检查夹具、创建独占副本并输出日志位置。

```powershell
python -B docs/experiments/eda-pcb-routing/probe.py --cli D:/lceda-pro/lceda-pro.exe --seed D:/LCEDA/projects/nexteda-6Cao3R6GWP3hr1Zy/nexteda-6cao3r6gwp3hr1zy.eprj3
```

本机原始记录在 `$env:TEMP/nexteda-pcb-routing-capxv50a/commands.jsonl`，断言依据、盘点和哈希在同目录 `report.json`。API 签名查询记录在 `$env:TEMP/nexteda-59-pcb-routing-discovery`。

## #32 图元定位实测

2026-12-08 用嘉立创EDA 国内版 `4.1.123.e61f456f`、Windows 半离线版测试。夹具由 [#43 的 `a18d24a`](https://github.com/Gred666/NextEDA/commit/a18d24a8996f65f41da38546604beb784db91516) 生成，含两个 C25804 电阻和 M0_LINK。探针先读同一副本，再关闭重开独立隐藏会话重复读取。两次的工程、原理图页和 PCB 页 ID、器件 ID、原理图引脚与导线、两端网表逐项相等。工程目录中的文件内容和集合哈希对比无变化。

| 位置字段 | R1 实测值 |
| --- | --- |
| 原理图图元 ID | `fd2c9c87f64ac7c2` |
| 原理图符号体包围盒 | 与两个引脚记录中的 `bodyBBox` 一致，左下角 (210, 196)，右上角 (230, 204)，用编辑器原始单位。 |
| PCB 图元 ID | `18e370121a8d8c97` |
| PCB 定位 | 锚点 (57.531, −225.8584)，图层 1，旋转 0。包围盒仍待核验。 |

两次均按 R1 的 ID 选中正确图元，`zoomToSelectedPrimitives` 返回视口边界。传入不存在的 ID 后，原理图接口仍返回 `true`，PCB 接口返回 `false`，两边实际选中列表均为空。调用方应以回读的选中 ID 核实定位结果。原理图与 PCB 使用各自的图元 ID，推荐将页或层与适配器标识一并保留。隐藏会话覆盖本次 ID 回读和缩放返回值，可见窗口的视觉高亮和多页工程待实测。单页工程的编辑后 ID 实测见下节。

复现时使用 Python 3.12。在含 #43 的工作树将 `NEXTEDA_EDA_CLI` 设为已安装的 CLI 路径。为本次探针设置 `$env:NEXTEDA_KEEP_ROUND_TRIP = "1"`，再运行 `cargo test --locked -p nexteda-eda --test round_trip schematic_round_trip -- --ignored --exact --nocapture`，记录输出的日志路径并运行 `Remove-Item Env:NEXTEDA_KEEP_ROUND_TRIP`。默认自动清理所有工程；显式保留时也只留成功交付的副本，探测完成后由复现者清理该副本。以下命令在本实验分支根目录执行，`$fixture` 指向夹具工作树，`$journal` 指向输出目录内的 `transactions.jsonl`。

```powershell
python -B docs/experiments/eda-object-location/probe.py --cli D:/lceda-pro/lceda-pro.exe --fixture-worktree $fixture --journal $journal
```

输出保留每次探测的快照、选中列表和视口。夹具来自单页双端网络的隔离实机用例，探针只打开这个用例刚交付的工作副本。

## #95 编辑后的图元 ID

2026-12-10，Windows 嘉立创EDA 国内版 `4.1.123.e61f456f`，端点 `JLCEDAProc27b4e86`，`doctor` 确认客户端与桥版本一致，模式 `HALF_OFFLINE`。在新建的双 C25804 工程副本上跑 `schematic_round_trip`，169.41 秒通过。随后分别在六个独立隐藏会话里读基线、改位号、改网名、移动原理图符号、移动 PCB 封装、最终重开回读。

| 编辑 | 重开后的证据 |
| --- | --- |
| 原理图 R1 改为 R17 | 符号 ID 仍为 `9fe9035d29713ce3`，两脚仍为 `9fe9035d29713ce3-e3`、`9fe9035d29713ce3-e7`。网络 `M0_LINK` 的端点从 `R1.2、R2.1` 变为 `R17.2、R2.1`。 |
| 导线改网名为 `RENAMED_LINK` | 导线 ID 仍为 `71d252d24636e6b9`，端点仍为 `R17.2、R2.1`。 |
| 原理图 R17 从 (220, 200) 移到 (210, 210) | 符号、引脚、导线 ID 保留。由网表确认 `RENAMED_LINK` 只剩 `R2.1`，移动符号脱开了原来的引脚。 |
| PCB R1 移动、旋转和翻面 | 封装 ID 仍为 `ff899039fdedd2f1`。锚点从 (57.531, −225.8584) 变为 (67.531, −205.8584)，角度从 0° 变为 37.5°，图层从 1 变为 2。两封装的局部焊盘 ID 都是 `1 → e8`、`2 → e7`。 |

原理图 R2 及两脚、PCB R2、工程和两份文档的 ID 在各阶段保持一致。保存后回读与最终重开的快照逐项相同。磁盘的工程清单、`.esch2` 和 `.epcb2` 文件均有变化。六个探针会话均确认关闭。原理图改动未导入 PCB，PCB 网表仍是 `M0_LINK` 的 `R1.2、R2.1`。

IR 可在同一工程、同一文档内使用这些已实测原地编辑的符号和封装句柄辅助配对。由 `getState_Pads()` 读到的局部焊盘 ID 需结合封装 ID 使用。网络关系按回读的引脚成员独立核验。删建、换料重建、撤销、PCB 导入原理图等会重建对象的路径，以及其他客户端版本，尚未验证。

复现时按 #32 的步骤生成并保留新夹具，向同一个探针传入新夹具的事务日志并加 `--edit-stability`。符号改动使用 `SCH_SourcePrimitiveComponent.update`，导线改名使用 `SCH_PrimitiveWire.modify`，封装使用 `PCB_PrimitiveComponent.modify`。保存前后检查 `waitForPersistReady`，读原理图网表前检查 `waitForAllDocsConsistent`。探针作出真实编辑，须使用专为本次测试新建的夹具。

```powershell
python -B docs/experiments/eda-object-location/probe.py --cli D:/lceda-pro/lceda-pro.exe --fixture-worktree . --journal $journal --edit-stability
```

## #59 PCB 写入实测

### A · Specctra DSN 导出

2026-12-09 使用 Windows 嘉立创EDA 国内版 `D:/lceda-pro/lceda-pro.exe`，版本 `4.1.123.e61f456f`。`doctor` 返回 `connected: true` 和 `versionMatch: true`，本机端点为 `JLCEDAProc27b4e86`。`mode query` 返回 `HALF_OFFLINE`。本机构建的 `doc api --class-name PCB_ManufactureData --method-name getDsnFile` 将该接口标为 beta。将 #45 已保留的双电阻夹具复制到一个新建的 `nexteda-pcb-dsn-*` 工程目录。仅通过官方 CLI 打开副本的隐藏窗口，等待工程树和 PCB 文档就绪。

| 步骤 | 返回值、回读与耗时 |
| --- | --- |
| 原始 PCB 无板框 | `eda.pcb_ManufactureData.getDsnFile("nexteda-route")` 返回 `undefined`，耗时 274.3 ms。 |
| 添加闭合板框 | `pcb_MathPolygon.createPolygon([-43, -326, "L", 293, -326, 293, -125, -43, -125, -43, -326])` 构造矩形，以 `pcb_PrimitivePolyline.create("", 11, polygon, 4)` 创建板框，坐标和线宽用 mil。`pcb_Document.save()` 返回 `true`，随后通过 `getAll(undefined, 11)` 回读到闭合折线 `662ced32a361af38`。从创建到保存和回读耗时 572 ms。 |
| 保存后导出 | `getDsnFile("nexteda-route")` 返回 `File {name: "nexteda-route", size: 1396, type: "text/plain"}`，`sys_FileSystem.saveFileToFileSystem(path, file)` 返回 `true`。磁盘文件与声明大小相符。导出 API 耗时 160.8 ms，包含就绪检查、板框写入和对照导出的 CLI 进程墙钟耗时 7575 ms。 |
| 关闭、重开并再次导出 | 第一次 `session close --destroy` 返回 `closed`。重新按同一清单打开后，工程和 PCB ID、板框 ID 与路径、两端焊盘回读一致。第二次导出同为 1396 字节，DSN SHA-256 均为 `ee6bccb1c91d77035fbc07a37c9550b0066a006c983578505eaa761da0e8d554`。导出 API 耗时 269.9 ms，导出进程墙钟耗时 6846 ms。两轮刚打开时各一次返回 `pending`，在第二次调用就绪。第一次关闭、重开、待就绪调用的进程墙钟分别为 806、1328、2642 ms。 |

两份文件均含 `(PCB "PCB1"`、顶底铜层和原点平移后的 336 × 201 mil 闭合边界。导出用单一的 `u1` image 表示夹具的四个焊盘。文件中 `M0_LINK` 的引脚别名是 `u1-29df5cff6a28ad7e7` 和 `u1-0e80cfdb0086500e8`，界面回读的焊盘图元 ID 分别是 `29df5cfef6a28ad7e7` 和 `e0e80cfdb0086500e8`。用共同原点对齐坐标，按画布回读的 0.1 mil 和 DSN 的 0.01 mil 精度取合计 0.055 mil 容差，分别对应 R1.2 和 R2.1。

| 能力缺口 | 状态 |
| --- | --- |
| A · SES 导入、锁线保留、Freerouting 往返 | 未验证。当前证据覆盖官方 CLI 输出本地 DSN。A 路线的下一项证据是导入 SES、关闭重开并核对网络和已锁铜几何。 |
| B · 写入 `.epcb2` 与回读、C · 客户端自动布线 | 未验证。已有源文件验证器的只读预查。 [#59 预查](https://github.com/Gred666/NextEDA/issues/59#issuecomment-7540253074) |
| PCB 写入与回读 | 本轮只写了四边板框。封装摆放、线段与圆弧、带网过孔、铺铜、禁布区、板框挖槽、叠层写入、批量性能和失败路径未验证。 |
| 国际版、macOS、Linux | 未验证。 |

在仓库根目录使用 Python 3.12 运行以下命令。`--seed` 指向前文 #45 方法保留的双电阻夹具清单。脚本逐文件核对复制结果，在每次打开前检查活动会话，只打开临时副本，结束时销毁新建的两个会话并删除副本。源夹具用于磁盘复制和哈希比对。

```powershell
python -B docs/experiments/eda-pcb-write/probe.py --cli 'D:/lceda-pro/lceda-pro.exe' --projects-root 'D:/LCEDA/projects' --seed 'D:/LCEDA/projects/nexteda-6Cao3R6GWP3hr1Zy/nexteda-6cao3r6gwp3hr1zy.eprj3'
```

脚本打印本次原始 `evidence.json` 的绝对路径。它记录 CLI 的参数、退出码、墙钟和完整返回、板框与焊盘回读、DSN 内容摘要，以及 `D:/LCEDA/projects` 前后清单和种子文件哈希。本次两次销毁均返回 `closed`，副本 `nexteda-pcb-dsn-3wmyt2ra` 已清理，跑前跑后 41 项清单和种子工程 6 个文件的 SHA-256 一致。原始记录在本机 `%TEMP%/nexteda-pcb-dsn-6m0hzb4n/evidence.json`，同目录保留 `first.dsn` 和 `reopened.dsn`。

## CLI 升级时的静态接口差异

### ⑤ 调研与实现（#77、#145）

2026-12-12，Windows，`6dc30a8`，国内版 `4.1.123.e61f456f`。官方 `doc api --help` 将目录、类和方法分三层，`--search` 不能和类、方法同传，且隐藏接口不能从零命中推导为删除。重用 [TypeScript Compiler API](https://github.com/microsoft/TypeScript/wiki/Using-the-Compiler-API) 5.9.3 和 `@jlceda/pro-api-types` 0.4.33（Apache-2.0，生成期），只由类型定义解析字段对应的类。按随编辑器发布的静态帮助比对**同源**签名，不要求 npm 和 CLI 的声明相同。进程复用原有超时、日志、状态锁和解码，集合差使用 Rust 标准库。无产品新依赖。

- [基准生成器](experiments/eda-api-baseline.cjs)提取 `templates/v1/*.js` 的 `eda.字段.方法(...)` 直接调用 37 个（含 #189 新增的 `LIB_Symbol.get`），另含 `session.rs` 单独调用的 `SYS_FileSystem.getProjectsPaths`。生成的 `api.json` 有裸调全目录 728 个类型名、使用的 24 个类中的 339 个方法名、38 个直接入口的顶层签名。不是全部类型的全部方法；别名、实例方法、动态调用、引用类型的内部字段、重载和实际行为不在此报告中。
- `connect` 遇到达到最低版本、但未获验证的不同构建，自动查目录，事务日志 `apiDrift` 标 `catalogOnly:true`，列出新增与不再列出的类型，**仍拒绝连接**。已匹配构建的正常启动不加查询。静态比较不调用 `doctor`、`invoke` 或恢复旧会话，不开放写入。
- 比对没做完（超时、CLI 报错）和接口变了是两回事：前者报「没比完，什么都没运行，可重试」，读到的回答按可执行文件和版本行留在插件进程里，下次接着比；后者才报 drift。时间上限：MCP 路线 120 s，逐条 CLI 路线 360 s（2026-12-25 放宽：冷启动且机器忙时 180 s 不够）。插件进程重启后从头比，没有落盘。
- 深查用 `Adapter::inspect_api`，单独占用状态目录锁，返回 `ApiDrift` 并记同名事件（`catalogOnly:false`）。类不在目录就标 `unavailable`，不推断类下方法全被删除；类还在才比较方法名。签名比参数名、顺序、必填、类型、枚举值、返回类型和异步标记；文案变化不算。查询失败、空目录、重复名、签名解码失败或前后构建不一致返回错误，不发成功报告。静态帮助不替代本机一致性探针。
- 实测首轮串行 62 个帮助调用 61.84 s；Rust 对照含前后两次 `--help` 为 60.82 s，全部相符。故自动路径只查目录；深查 62 个 `doc` 调用总预算 180 s，单调用至多 30 s。夹具子进程换构建后只执行 `--help → doc api → --help`，日志有差异，连接被拒。离线样例覆盖签名变化、新方法、隐藏类和查询失败。未测另一真实构建、国际版或桌面显示。

复测（Git Bash；仅静态帮助，生成器默认比对，传**尚不存在**的输出文件名才写候选基准，不能在升级时自动采信）：

```sh
export NEXTEDA_EDA_CLI=D:/lceda-pro/lceda-pro.exe
d=$(mktemp -d)
npm install --prefix "$d" --ignore-scripts --no-fund --no-audit @jlceda/pro-api-types@0.4.33 typescript@5.9.3
NODE_PATH=$(cygpath -m "$d/node_modules") node docs/experiments/eda-api-baseline.cjs
cargo test --locked -p nexteda-eda --lib drift
cargo test --locked -p nexteda-eda --test api_drift -- --include-ignored
```

## 接入 EdaPort 的步骤（#145，2026-12-12 规划记录）

2026-12-12，依据 D52、D59、D61、`6dc30a8` 的 `actions.rs`、`templates/v1/{common,edit}.js`、`nexteda-ir/src/op.rs` 和两次独立建工程后重开的实测。本节为早期分步规划记录：其中 `read_ir`（#188）、单单元工程符号证据（#189/#209）、`Change::Place` 接 `PartIdentity`（#187）已陆续落地，且 #201 已确认不强迫将完整 IR 作为所有读操作的唯一入口；真机 `Adapter` 接入 `EdaPort` 与 ⑦ 验收仍待后续实施。

**先把读数变成证据。** `read` 的六张表仅在适配器内使用。只对能确认的单板、单原理图、单图页、单单元情形给出平面键。模板当前读到脚号、脚名、引脚图元 ID，但没读单元号；不能据此默认所有器件都是单单元。还需区分自动网名和用户命名，不能凭 PADS 字符串猜。证据不足标明字段或对象缺口，无法安全寻址时拒绝。`AdapterSnapshot::try_from` 只检查能力可信度，不能替代 `Ir::validate()` 和跨块引用检查。

| 原始证据 | 对应 IR 与拒绝条件 |
| --- | --- |
| `parts`、`pins`、`placements` | 位号是器件键的一部分，脚号保留字符串；原理图与 PCB 句柄按视图区分。缺号、重号、歧义和孤立放置不能静默合并。原理图坐标不是 PCB 放置。 |
| `nets`、`pcbNets`、`wires` | 用实际引脚建 PADS 端点索引，拒绝拼接冲突、重复或不存在的成员；两张网表独立核对。导线 ID 不能充当逻辑网络身份。每个成员单独记录出处。 |
| PCB `placements` | mil × 25400，按最近整数 nm，恰好半格远离零；角度按验证过的方向换算到千分之一度再归一化。拒绝非有限值、越界和不认识的层；底面和角度方向没验过不开放写。 |
| `vias` 等未建模块 | 仍为 `absent`，不因返回空表就宣称完整。保留原始记录辅助回读，不能丢掉 JS 自检。 |

本机 `4.1.123.e61f456f`，#180 探针与 #184 正常路径的 `reconcile.read` 都是 C25804 两颗、`M0_LINK` 对应 `R1.2` 和 `R2.1`，两个视图一致。R1 的原理图 ID 分别以 `eba3`、`d249` 开头，PCB ID 分别以 `f6a0`、`096a` 开头；R1 的 PCB 坐标均为 `(57.531, -225.8584)` mil，按上述规则为 `(1461287, -5736803)` nm。两个工程独立创建，不是同工程重读时换号。重复放 R1 失败的副本里有 R1、没有 PCB 放置，不可把原理图位置补作放置。这些是对旧日志的对照，不是真端口验收。

**按职责迁移，不给旧接口换个名字就算完成。**

1. `open` 返回实例内只读句柄，`fork` 独占副本。`snapshot` 在文件清单与目标身份复核后，写入真实文档、修订和定位符，适配器只带声明。`close` 撤销句柄，不关闭外部会话；超时隔离副本，保留重读途径。`check` 和 `export` 只开放已按契约校验的种类、覆盖和目标目录。
2. D52 第 3 项：`Change::Place` 的输入用 `PartIdentity`。只有适配器能把唯一、可核的供应商引用变成模板 `supplier_part`；找不到、冲突或无法核实其他身份字段时，写前拒绝。保留 JS 的库命中及回读校验。它对应 `AddComponent`，**不是**给定 PCB 坐标的 `Op::Place`。
3. `analyze` 按原 op 顺序逐条返回，不执行写。两条 `Connect` 只有在第一脚新建命名网、第二脚按第一步后的指纹加入、几何安全时，才可能合并为一次旧模板连线。`expect=None` 不能连用两次。单脚、已有网扩展、跨件布线和坐标放置需要另测原生方法，未支持前明报 `Unsupported`。472 字节和 3 条只是旧夹具测量值，不是协议上限，不能隐式拆批重放。
4. `apply` 写前重抽快照并对原 op 序列跑 `expect`，指纹不符返回原 op 下标和 `StalePrecondition`，不发编辑。保留 JS 自检、关闭重开和原始比对；核心用实际 IR 对 `reconcile`，不是用编辑模板返回的预测值。写后超时、部分落盘或无法核对均隔离为 `OutcomeUnknown`，不重放、不交付。
5. 两端复用中性一致性测试：源不可写、过期不落笔、关闭失效、两件一网、未触及对象被改、部分写入。内存端独立构造预期，不能照抄真端输出。另见[跨适配器对照反例](工程数据模型IR.md#d61-双电阻跨适配器对照1451342026-12-12)。

## 方案（#4 采用）

**范围。** 在 `crates/` 做内置适配器，通过核心暴露打开、读设计、应用改动、检查、导出五类操作。#4 交付能重跑本文夹具的 Windows 链路。M1 插件宿主通过同一端口接入；模型只提供器件和连接意图，核心提供已校验的几何、目标工程及许可范围。设计依据为 D15、D19、D20、D33、D34。

| 环节 | 实现及失败处理 |
| --- | --- |
| 启动检查 | 探测实际可执行文件、发行版及完整构建号。按数值比较版本并要求 ≥4.1.118；新构建先核对模板所用的本机 `doc api` 签名和所需能力。先 `doctor` 记录原状态，必要时 `open`，再查运行版本、`versionMatch`、`mode query`。M0 写入只使用已验证的半离线模式；版本不匹配、歧义或模式不适用时返回诊断。保持用户的全局模式。 |
| 命令与日志 | 每次启动官方子进程，用独立 argv 传 `--session`、`--code-file`、`--args`、`--timeout`。模板由核心随版本安装，动作参数按类型、允许值及目标范围校验；路径按会话对应的允许根目录解析。记录动作和模板版本、构建、会话、命令、参数、完整返回、标准错误、退出码、墙钟耗时、读前/写后证据。日志留在本地。依次判断进程、外层 JSON、业务值及回读；检查完成且发现违规仍是有效的检查结果。 |
| 会话所有权 | 初期每个进程最多一个活动写会话，同一工程串行。新开前登记任务和基线；打开后登记会话 ID、规范路径、工程 UUID 和服务实例信息。重启后与会话列表交叉核对，区分已关闭、当前存活和归属不明；仅销毁能证明由同一适配器创建且已失去活动任务的会话。用户窗口或其他 CLI 创建的会话交还其所有者。正常退出及失败路径均销毁自有会话。 |
| 版本化动作 | 建工程后以 UUID、板名、图页三者核对归属。按料号精确核对库存检索结果，零或多匹配即停；取符号和已放器件的引脚几何再连线。给所有可重试写入分配操作 ID，记录预期图元身份及前置状态。动作失败后先读现状，部分写入进入对账；避免重新放置相同器件或重复建板。 |
| 回读和导出 | 为工程树、当前文档、画布一致性、Source 落盘分别设等待条件。遇 `notApplicable` 不能宣称文件已持久化。保存完成后销毁写会话、按同一清单重开，比对元件、引脚及规范化网络。导出到新的临时文件，核对网表拓扑、BOM 数量、坐标和单位、ZIP CRC 和预期钻孔记录，再交付产物。DRC 保留 state、violations、对象、图层及可用坐标；字段缺失显式标为数据不足。 |
| 并发与恢复 | **M0 在独占的临时工程副本执行全部写入，输出新的已核对副本供用户打开。** 建基线时记录源清单及设计文件集合和分块哈希，复制前后核对集合与哈希；检测到源工程打开或变动时停止交付为“最新版”，保留结果和差异。每次破坏性恢复前检查该副本的活动会话，先关闭所有自有窗口；存在外来窗口则保留检查点并交还用户。恢复到新的临时目录、校验全套文件及哈希、重新打开做语义核对后才发布。避免在原工程上执行“查完哈希直接覆盖”的竞争窗口。 |
| 超时与重试 | 初值提议：只读/等待最多 3 次、合计 30 秒，连续两次观察无进展即停；冷启动最多一次、30 秒。一次写入最多发出一次，预算 30 秒；导出初值 60 秒。进展按就绪状态、待落盘数或已验证图元集合变化计。超时后标记结果未知，先对账，确认完整则成功、部分写入则报告差异，不能确定时隔离副本交还用户。总预算含子进程启动时间；正式数值待 M6 标定。 |

### #4 验收

- 本机使用全新临时工程至少两次独立运行。通过核心动作放件、连线、保存重开，断言精确的位号、两端引脚与网络；错误料号、陈旧会话和部分写入均不能报成功。
- 对同一故障夹具取得带对象和坐标的真实 PCB 违规、原理图检查明细和叠层。直接读取磁盘上的四种导出产物，检查其内容与工程一致。
- 复现本文的双窗口滞后和保存交错；外部写入应触发冲突，开放工程不能原地恢复，关闭后恢复须回读。让测试故意返回“进程成功但业务失败”、超时和版本不匹配，分别断言日志和停止条件。
- CI 用固定夹具测试版本、输出解析、会话所有权、预算和部分失败。真实编辑器集成测试仅在配有相应客户端的本机运行，保留版本和原始输出。

## ⑤ 本机能力探针（#77、#101）

### 调研与实现边界

沿用 D52、D59 的 `CapabilityState`，用现有 `Adapter::create/apply/read` 操作隔离夹具，宿主另持期望结果。不信任适配器自报的已核，不从旧报告或日志恢复授权。静态来源用 [TypeScript Compiler API](https://github.com/microsoft/TypeScript/wiki/Using-the-Compiler-API) 5.9.3（Apache-2.0）、官方类型 0.4.33（Apache-2.0）和国内版自带的 `doc api`，均只在生成时需要。复查 #178 的双源结论：`importChanges` 的第二参只有帮助列出，不能用一份声明代替行为验证。生产不增加运行时依赖。

- `Capabilities::declared()` 不启动 CLI。[生成器](experiments/eda-m1.cjs)记录 `read.nets` 对应原理图与 PCB 网表、`write.place` 对应放件、`write.connect` 对应连线的四个入口，保留两侧签名；不是模板全部依赖。参数名不符、帮助失败或重载不唯一停止生成，不能据此删除能力。增加声明不会自动扩大本探针的覆盖面。
- `CapabilityHost::inspect` 刷新 CLI 标头、完整构建、半离线模式和 `doctor` 服务端点，不建工程。只适用于已测国内版，不放宽 `connect`。一份宿主内仅保留最近一次结果，按规范路径、完整构建、端点比对；适配器、模板、声明和探针编进同一二进制，换进程即失效。检查失联、身份变化或开始复测就撤销旧成绩。`NotRun` 和 `Failed` 分开；复测失败返回错误，同一运行环境再查可见失败时间、原因，不能继续显示已核。
- `verify` **显式写入**一个新建的独占临时工程，不能在启动、查状态或用户工程上自动跑。写 C25804 两颗和 M0_LINK；`apply` 重开对账后再独立重开，逐项核对两侧网表 `R1.2 R2.1`、料号、对象数与不同 ID、原理图位置、唯一导线的坐标和网络、无多余过孔。整组无误、核对关闭和目录清单并清理、再次确认运行环境后才升为已核。中途失败不重放，查看日志和留存副本。只证明这套单页操作组合，不保证任意工程可写，更不代表设计通过。
- 此处为内置适配器的本机 Rust 入口；未改变 `Probe` v1、自报限制、闸门或桌面 RPC。升级差异、事务等级对外交换、部分落盘专用探针和真实 `EdaPort` 接入另做。

## 实现记录

#2 完成了本机调研、临时工程实验和 #4 方案。默认网表格式、导出文件编码、冷启动耗时和开放工程回滚覆盖均来自下方实测。全程使用本机官方 CLI；磁盘读取、校验和对临时图页注入检查点由测试进程独立执行。此次提交为调研文档。用户授权依据实测决定交付方式，选定独占副本，Rust 适配器及多文件恢复验收归 #4。

#4 的内置 Rust 适配器位于 [`crates/nexteda-eda`](../crates/nexteda-eda)。依赖顺序为 [CLI 与自有会话 #15](https://github.com/Gred666/Resonance/pull/15)、[独占工程与冲突检测 #16](https://github.com/Gred666/Resonance/pull/16)、[设计改动与重开回读 #17](https://github.com/Gred666/Resonance/pull/17)、[制造文件与实机验收 #18](https://github.com/Gred666/Resonance/pull/18)。两个独立新工程分别在 148.06 秒和 151.29 秒完成放件、连线、关闭重开、DRC 和四种文件的导出核验。源目录变化时交付被拦住；一批动作中途失败后，重开读回一个 R1，日志中该批只发出一次。实机用例在测试输出中提供原始事务日志的位置，命令见 #18 的 `docs/VERIFICATION.md`。

实现先启用已实测的国内版 4.1.123.e61f456f，解析最低版本后仍需匹配此模板构建号。其他构建需另行接入和实测。M0 接口限单页板及双端命名网络，每批接受 1–3 项 `Change`，序列化的 `--args` 最多 472 个 UTF-8 字节（见 [#43 验证方法](VERIFICATION.md#嘉立创eda-写入与重开回读43)；#232 PR 3b 起参数改走代码文件，上限改为 100 项、代码文件 1 MiB，见[该节实现记录](#实现记录动作参数改走代码文件取消-m0-批量上限232-pr-3b)）。工程树以有界只读探测就绪，写动作超时或部分完成时保留副本并对账。开放工程回滚的处理沿用上节实验结论，交付采用新副本。

M0 的写后核对比较编辑返回值与重开回读，不是 M1 的 IR 预期差异对账。嘉立创 `Adapter` 尚未实现 [`EdaPort`](工程数据模型IR.md#eda-适配器端口)，不能用 M0 的实机记录或内存端口的离线结果代替 M1 双适配器验收。真实端口接入排在 M1 第 ⑦ 步前，见 [#81 的进度更正](https://github.com/Gred666/NextEDA/issues/81)及 [#145](https://github.com/Gred666/NextEDA/issues/145)。

### 原生位号查询与失败交接（#202）

**调研与选择。** [#204](https://github.com/Gred666/NextEDA/pull/204) 证明原理图与 PCB 独立表可以在投影被拒时定位差异，[#206](https://github.com/Gred666/NextEDA/pull/206) 对照了直接查表和局部类型。这里只查精确位号，复用现有 `Adapter::read()`、`serde_json` 和 `nexteda_ir::object_hash`，不要求构造完整 IR。再次调 CLI 既会重新开会话，也可能读到另一个版本。直接解析本地日志则会把路径、命令和完整工程读数带进诊断路径。改用已有 `anyhow` 的[类型化上下文](https://docs.rs/anyhow/latest/anyhow/trait.Context.html#effect-on-downcasting)：既可取本次证据又保留原始错误。没有新增依赖、事件字段或公共线协议。

- `Adapter::observe(&project)` 对独占工程做一次受检读取。Rust 调用方用 `presence("R1")` 区分 `SchematicOnly`、`PcbOnly`、`Both`、`Neither`。只看所选页与 PCB 上这个精确位号，不做改名推断，也不从两张空表推断未派发。缺表、所查行没有有效图元 ID、读取失败均不能当作空。查询不执行 CLI。
- `apply()` 失败时先保留失败。若重开读取和对账日志成功，且写调用报错或写后读数不符，可用 `error.downcast_ref::<nexteda_eda::Observation>()` 取**这一次**重开的历史读数，`operation()` 对应本机操作号。没有证据时不得推断零写入；有证据也不代表已恢复或可以重放。原读数私有，`Display`、`Debug` 不展开；底层 CLI 错误和日志仍仅限本机。
- 可查工程、页、PCB ID、客户端构建及受检目录修订。内容摘要还包括整个目标、模板标记和原生回读，连空表也绑定来源。内容恢复后摘要可以相同；它不代表当前持球者，也不能替代权限、写入前置或签核。只在本进程保留，不含跨重启恢复、模型访问授权、桌面接口或统一 IR 变更。

**验证（2026-12-13）。** `cargo test --locked -p nexteda-eda --lib observation::` 覆盖两种失配方向、缺表与坏行、构建与目标变化、空板修订及未投影过孔、上下文不展开读数。另用国内版 4.1.123.e61f456f 半离线运行 `cargo test --locked -p nexteda-eda --test client --test partial -- --ignored --nocapture --test-threads=1`：

- `isolated_project` 139.11 s：副本加空文件后新读取被拒，移除后读取的摘要与初态相同；再改源目录也被拒。日志只有两次 `read`，分别是初态与恢复后。测试的 `deliver` 只用于登记空白源。
- `partial_batch_is_reconciled_and_not_replayed` 两轮 109.62、136.52 s。后一轮写前 `read` 8.135 s，重复放 R1 的一次 `edit` 3.713 s、退出 1，独立重开 `read` 6.765 s。按错误取到的操作号与 `reconcile` 一致，回读为 `SchematicOnly`，写前保留的观察仍为 `Neither`。未额外读取、未重放、未交付。两轮均清理了自有工程与会话。之后仅调整错误显示文字并补对应离线断言。

### #16 的文件夹工程边界与失败恢复

`fork` 接受目录名与清单主名相同的工程，例如 `A/A.eprj3`。编辑器改写文件名大小写时，只有文件系统把目录同名的路径解析到这一份清单才接受。目录树应只有一份清单，最多 16,384 个条目（含目录），文件合计至多 512 MiB。两项是 M0 适配器为临时副本设置的预算。源目录盘点通过后才在同级创建目录，复制每个文件时也受剩余字节预算约束。

2026-12-08 的 #43 双电阻夹具保存后，Windows 将混合大小写目录中的清单文件名变为小写。旧实现按字符串直接比对主名，拒绝再次复制。修复前使用 `Fixture.M0/fixture.m0.eprj3` 的离线回归失败，修复后通过。在国内版 `4.1.123.e61f456f` 的半离线模式中，用修复版适配器从实际夹具再次调用 `fork` 和 `deliver`，副本交付成功，源与副本路径不同，本次会话已关闭。

复制、重命名或目标板核对失败时清理本次新建的目录。目标板核对已启动过编辑器时，先检查窗口是否关闭。遇到开放或身份不明的窗口，返回副本位置给用户核对。已经交给调用方的副本遇到源工程变化时保留。交付前对源、副本同时查窗口和磁盘基线。未关闭且缺少路径的会话会阻止交付。

2026-12-08 在 Windows 国内版 4.1.123.e61f456f 运行 `isolated_project`，1 项通过，耗时 66.78 秒。日志中源和正常副本的 projectId 分别以 `3c7e9c5a` 和 `48707461` 开头，均回读到 Board1。请求不存在的板名触发目标选择错误；测试按本次日志确认失败副本已删除。向源目录写入文件后交付被拒，副本保留到用例结束。最终本次源和两个副本目录均已清理。

#33 与 #16 的集成重测在同一版本的半离线模式通过。源目录 `nexteda-06bd7f08689047019093ffd8143e6b36`、失败副本 `nexteda-0H7wF2fETShc15q8` 和正常副本 `nexteda-crqFt27NmI8fOBgh` 均使用 `nexteda-` 前缀，测试结束后确认三处均已清理。建工程时等待 `sch_SourceDocument.waitForPersistReady`，重开时等待 `dmt_Project.waitForReady`。五次隐藏会话关闭均返回 `closed`，会话登记文件已清理。原始事务日志位于本机 `C:\Users\Gred\AppData\Local\Temp\.tmp8e4WFm\transactions.jsonl`。

### #43 的改图与重开回读

2026-12-08 在 #16 的 `96b40fa` 基线上用 Windows 国内版 `4.1.123.e61f456f` 实测。正常批次放置两颗 C25804 并连线，关闭重开后原理图和 PCB 均读回 M0_LINK 的 R1.2 与 R2.1。故障批次在第二次放置 R1 时失败，重开后只读回第一颗器件，且只发出一次写调用。料号在动作参数和回读快照中均记作 `supplier_part`。PCB 按位号返回各自的图元 ID 和层。原理图行式放件用编辑器原始坐标，行左界 160、间距 40、行高坐标 200 取自这份双电阻夹具。两条命令和耗时见 [#43 验证方法](VERIFICATION.md)。

### CLI 错误和副作用

**⑤ 调研（#77、#145）。** `6dc30a8` 上 `process::decode` 仅拼错误字符串，`with_session` 同时失败时还会把原始错误格式化成新错误。优先复用已有 `nexteda_protocol::eda::PortError` 和 [anyhow 的上下文与向下转型](https://docs.rs/anyhow/latest/anyhow/trait.Context.html#effect-on-downcasting)（MIT 或 Apache-2.0），不新建一套错误协议。`lceda-pro invoke --help` 明说超时放弃等待，不中断代码。D52 的能力是否可用和 D59 的一次写入能否确认是两个问题。

2026-12-12，国内版 `4.1.123.e61f456f`，Windows。新建不带工程的隐藏会话，确认没有其他活动会话，以下三项各测一次。只运行空操作、定时器和主动报错。等定时器到期后重新核对自有 `sessionId`、`renderId`、`origin` 和空路径再销毁，返回 `closed`。

| `invoke --session <自有会话>` 参数 | 退出码 / `error.code` | 墙钟 |
| --- | --- | ---: |
| `--timeout 0 --code 'return 1;'` | 1 / `INVALID_ARGS` | 765 ms |
| `--timeout 100 --code 'await new Promise(resolve=>eda.sys_Timer.setTimeoutTimer("nexteda-noop-77",1500,resolve)); return 1;'` | 3 / `REQUEST_TIMEOUT`，`error.cause.executionState=UNKNOWN_OR_STILL_RUNNING` | 1016 ms |
| `--timeout 5000 --code 'throw Error("nexteda-readonly-probe");'` | 1 / `EXECUTION_ERROR` | 1047 ms |

**恢复规则。** 现有 Rust `Adapter` 调用仍返回 `anyhow::Result`，调用侧可用 `downcast_ref::<PortError>()` 取得类型化原因；不根据外层进程码、字符串匹配或错误码本身决定是否重试。结构化 `code` 和 `executionState` 只保留有界的大写标识；原始错误、路径和清理细节在本地错误链和日志里，不拼进端口消息。尚无中性工程句柄，`PortFailure.project` 留空。

| 调用阶段 | 端口结果 |
| --- | --- |
| 静态 `doc api` 查询、独立快照和检查失败 | 分别为 `probe`、`snapshot`、`check` 的 `failed`，保留原码；不能从 `DOC_QUERY_FAILED` 推断缺能力。检查读到了违规是业务结果，不是调用失败。 |
| 编辑前空批次、写前日志失败 | `failed`，没有把编辑交给执行器。 |
| 请求超出 M0 已验证的项数或参数字节范围 | `unsupported`；这是当前模板限制，不是厂商上限。 |
| 已交给编辑执行器，编辑失败、读取失败、对账不一致、恢复记录失败 | 保守按 `outcomeUnknown`，不交付、不重放。即使报 `INVALID_ARGS` 或 `EXECUTION_ERROR` 也不能推断前序操作没有落地。尽量重开对账；读取与日志同时失败仍保留初始错误。 |
| IR 前置指纹不符 | 仅 `Rejection::Stale` 可以构造 `stalePrecondition`，需要原 op 下标、逻辑键和指纹。旧 `Change` 没有这些字段，本次不伪造。 |

`VALIDATION_ERROR` 仅做合成回归；未对真实工程故意触发写超时。此步不是 `EdaPort` 全方法接入，`open/fork/export/close` 的错误边界另验。复现见 [#43 的验证命令](VERIFICATION.md#嘉立创eda-写入与重开回读43)。

### #202 位号不一致时怎么查

**调研。** 不是每次查工程都要先生成 IR。先分清「本次从哪张表读到什么」和「这些读数能不能作为同一个设计来核验」。

| 现成路径 | 能回答什么 | 边界 |
| --- | --- | --- |
| `Adapter::read` → `common.js`，官方 CLI 外部进程 | 同一次受检重开中的 `parts`、`placements`、两份 PADS 引脚成员、`wires` 折线 | 已经是模板选取的读数，不是完整源文件。原理图只查目标页，PCB 查目标板；缺页、缺表、错误不能补成空表。 |
| [#188 的 `project_ir`](https://github.com/Gred666/NextEDA/blob/1dce2fb46db641bc5c6d9f2e60a166a456e34fc7/crates/nexteda-eda/src/snapshot.rs) | 对同一读数检查两端一致性、给出带覆盖的逻辑对象和统一单位，便于做操作前后对账 | 两份网表不一致时必须拒绝，不应为了回答「哪边不同」而合并它们。成功时也不会保留导线折线。 |
| 现有 `ArtifactKind` / [#175 的只读分页](https://github.com/Gred666/NextEDA/pull/175) | 前者指定四种制造导出；后者在报告不变时按摘要取页 | 都不是这次的证据查询接口。可以沿用不可变内容分页的思路，不能把制造导出当目标页读数，或将整份本地日志交给模型。 |

**最小方案。** 保留原生读数，不另开编辑器去凑缺字段。对一次已检查的采集结果，宿主可以按目标页、板和精确位号只读查表；需要跨对象核对时再用同一次采集的内容做严格投影。不要在 `read()` 后接 `read_ir()` 声称两者来自同次读取，后者会重开工程。两端不一致可以展示各端及其差异，不能凭同名认定是同一器件，更不能凭两张空表推断从未派发写入。写前身份、交接轮次、撤权和接手授权仍需 #194、#202 另验。这里不新加通用查询语言、对外接口、依赖或写权限。

**真机结果（2026-12-13，Windows，4.1.123.e61f456f）。** 在独占双电阻工程上只调用一次 `sch_SourcePrimitiveComponent.update` 把原理图的 R1 改成 R3，保存后关闭，不向 PCB 导入。改名前 `M0_LINK` 两端均为 `R1.2、R2.1`，改名后独立重开两次得到完全一致的原生读数：

| 同一次读取 | 原理图 | PCB |
| --- | --- | --- |
| 位号 | R2、R3 | R1、R2 |
| `M0_LINK` | R2.1、R3.2 | R1.2、R2.1 |

此次 R1 与改名后的 R3 在 `parts` 中的条目（含图元 ID）相同，`wires` 的 `line` 仍为 `[240,200,280,200]`，`placements` 未变。严格投影返回 `schematic and PCB nets disagree`，正确拒绝却未指出变化的脚。**改名后没有合法的统一快照，依然能只读定位差异。** 这里知道改了哪边是因为有受控动作和基线，不是从网表猜的。改名前同次读取的紧凑 JSON 为 1,310 B，IR 为 5,339 B（含逐对象证据）；不能由此推算模型 token、性能或优劣。全程 160.27 s，四次 `read` CLI 各 6.975、6.683、6.904、7.262 s；夹具已经删除，未交付。缺表、空返回、空对象行用合成输入另验，不能声称已验证真实断线。

**再看实际部分写入。** 同机 `tests/partial.rs` 另建空板，先读到两张空表（6.881 s）。批内重复放置 R1，`edit` 一次退出 1（4.106 s）。同一操作号的唯一 `reconcile` 有写错误、无读错误；独立重开（7.472 s）原理图只有 R1/C25804，PCB `placements={}`。没有第二次派发、`verified` 或交付；115.48 s 通过，临时工程已清理。这次没有经过 IR。它证明能看到部分落盘，并不证明能自动补写或恢复。两个测试在各自树上串行运行，常规 EDA 套件本分支 22 通过、4 忽略，隔离树 25 通过、5 忽略；两树均通过 fmt 与 Clippy。

[真机对照脚本](experiments/native-readback.rs)只挂在 #188 固定提交的隔离测试树。实际执行的写动作只对自建独占临时工程；不要把测试用的 `refreshed` 作为接纳外部改动的产品入口。要求本机 4.1.123、半离线、可查 C25804，设置 `NEXTEDA_EDA_CLI`，两个测试串行运行：

```bash
set -euo pipefail
cargo test --locked -p nexteda-eda --test partial partial_batch_is_reconciled_and_not_replayed -- --ignored --exact --nocapture
d=$(mktemp -d)
git archive 1dce2fb46db641bc5c6d9f2e60a166a456e34fc7 Cargo.toml Cargo.lock rust-toolchain.toml crates | tar -xf - -C "$d"
t="$d/crates/nexteda-eda/src"
mkdir -p "$t/snapshot"
cp docs/experiments/native-readback.rs "$t/snapshot/native.rs"
printf '\n#[cfg(test)]\nextern crate self as nexteda_eda;\n#[cfg(test)]\n#[path = "../tests/support/mod.rs"]\nmod native_fixture;\n' >> "$t/lib.rs"
printf '\n#[cfg(test)]\nmod native;\n' >> "$t/snapshot.rs"
(cd "$d" && cargo test --locked -p nexteda-eda --lib snapshot::native::native_readback -- --ignored --exact --nocapture --test-threads=1)
```

### #18 的制造文件

#### 导出前的原理图和 PCB 对照（#148）

**调研。** v1 模板 `common.js` 已用官方 `getNetlistFile("design","PADS")` 在原理图与 PCB 分别读取 `nets`、`pcbNets`。`export.js` 还核对了待导出的原理图文件和原理图读数，但二者来自同一侧。`edit.js` 在执行改图时检查过预期网络，不代表导出时仍然相同。不能以先前成功编辑或两次原理图导出一致代替两端核对。

**实现。** 复用此次导出的两张成员表和 Source 引脚读数，不再调 CLI，也不另写 PADS 解析器。Rust `export.rs::verify_connectivity` 在创建暂存目录前核对位号、网络名与成员集合，不依赖成员顺序。用原理图位号和脚号正向组成 PADS 标识，不按点号拆字符串；拼接不唯一、重复成员、跨网复用或找不到引脚均拒绝。使用现有 `serde_json` 和标准库 `BTreeSet`，不引入完整 IR、额外进程或依赖。检查只影响导出，不拒绝对错误工程的只读诊断。

**范围。** 这是 v1 单页、原理图器件和 PCB 放置一一对应时的适配器自检。它不支持擅自忽略不贴器件、测试点、网络别名或共享脚，也不证明真实焊盘与铜箔连通。两侧同时漏读同一网络可能仍然相等；`design.asc` 的 Rust 落盘检查仍是字节一致和文件头。D59/M7 仍需核心独立解析实际交付文件、对照锁定设计并核对生产文件哈希，不能拿 `exportVerified` 代替签核。

**实测（2026-12-13，Windows）。** 独占双电阻夹具将原理图 R1 从 (220,200) 移到 (210,210)，不导入 PCB。关闭重开，导线仍是 `[240,200,280,200]`，原理图 `M0_LINK` 只有 `R2.1`，PCB 仍有 `R1.2、R2.1`。

- 修前 `6dc30a8`：故障测试在 `expect_err` 失败（212.45 s）。导出 CLI 退出 0，落盘的 238 B `design.asc` 确实只有 `R2.1`。四文件与 CLI 返回字节逐一相同，日志有一次 `exportVerified`。文件完好不代表两端一致。
- 修后：同一故障另建工程，导出 CLI 仍退出 0，Rust 返回 `network members differ on "M0_LINK": "R1.2" on PCB only`，没有创建导出目录或记录 `exportVerified`（219.08 s）。两轮均清理自建工程，没有交付。
- 正常对照 `schematic_round_trip` 239.23 s：两端 M0_LINK 皆为 R1.2、R2.1，四份文件分别为 243、340、1,062、5,930 B。原有两条未布线 DRC 仍然存在，导出成功不是可下单的结论。
- `cargo test --locked -p nexteda-eda --lib export::tests` 七项通过。临时将 `pcbNets` 改成再次读取 `nets`，两个新增回归失败。另在隔离树回放 #204、#206、本次修前和 #207 共 16 份本机读数（包含重复读取及一次导出中的设计），10 份两端一致，6 份失配被拒。此项仅验证判定函数，不是 16 块独立样板。

**真机复现。** Git Bash 设置 `NEXTEDA_EDA_CLI`，国内版 4.1.123.e61f456f 半离线、有 C25804 目录访问权。下例只挂[测试模块](experiments/export-detach.rs)，不向产品暴露故障注入操作。固定夹具版本，复制本次改动的 `export.rs`。省去复制 `export.rs` 那行可重现修复前的误放，预期故障测试在 `expect_err` 失败；两次不要并行。

```bash
set -euo pipefail
d=$(mktemp -d); t="$d/crates/nexteda-eda/src"
git archive 6dc30a8c1c9c0689d14bc5618fd88b705fab6ec8 Cargo.toml Cargo.lock rust-toolchain.toml crates | tar -xf - -C "$d"
cp crates/nexteda-eda/src/export.rs "$t/export.rs"
cp docs/experiments/export-detach.rs "$t/trial.rs"
printf '\n#[cfg(test)]\nextern crate self as nexteda_eda;\n#[cfg(test)]\n#[path = "../tests/support/mod.rs"]\nmod native_fixture;\n#[cfg(test)]\nmod trial;\n' >> "$t/lib.rs"
(cd "$d" && cargo test --locked -p nexteda-eda --lib trial::detached_export -- --ignored --exact --nocapture --test-threads=1)
(cd "$d" && cargo test --locked -p nexteda-eda --test round_trip schematic_round_trip -- --ignored --exact --nocapture --test-threads=1)
```

#### 初版导出记录

导出前后核对项目身份与文件基线。网表、BOM、贴片坐标与 Gerber ZIP 全部写入同一个新建目录，通过落盘核验后才交付。#43 合入后，两个独立临时工程再次完成放件、连线、重开、DRC 和四份制造文件复核。实测命令、文件大小、CRC 结果及导出拒绝路径的离线复现见 [验证方法](VERIFICATION.md#嘉立创eda-制造文件导出18)。

### 中性料号到模板的映射

#145、D52 第 3 项，2026-12-12。旧 Rust 入口 `Change::Place { part: PartIdentity, designator }` 的意思是**新增器件**，不是 IR 里设置 PCB 坐标的 `Place`。依据下方实测 BOM 的 `Supplier=LCSC`、`Supplier Part=C25804` 和 `edit.js` 的库检索与回读校验，v1 只接收一条 `supplier_refs`，供应商精确为 `LCSC`，编号是 `C` 后跟一个或多个 ASCII 数字。没有厂商和 MPN 回读证明；即便同时提供有效编号，带这些额外要求也拒绝，不把 MPN 当供应商编号。未做料号搜索或料源决策。

`actions.rs::action_args` 在 `beginEdit` 之前解析全批，失败不发编辑。日志的 `beginEdit.changes` 保留 `part`，实际动作参数仍用 `supplier_part`；不改 JS 和原始读回格式。预算按最终紧凑 UTF-8 参数计算。`cargo test --locked -p nexteda-eda --lib actions::tests` 覆盖 15 个第二颗身份不受支持的反例、正常映射和字节边界。

Windows 国内版 `4.1.123.e61f456f` 半离线，按[写入与重开回读](VERIFICATION.md#嘉立创eda-写入与重开回读43)串行实测：故障批次 367 字节，88.65 s，第二次放 R1 失败，重开只有第一颗、仅一次编辑、无交付；正常批次 472 字节，180.54 s，原理图和 PCB 都是 `M0_LINK: R1.2 R2.1`，DRC 仍报两条未连接，核对四份导出。两份日志均核对 `beginEdit` 和 `action` 的各自表示；会话登记与自建临时工程均已清理。这里不是对整个 `EdaPort` 的验收。

### #59 的封装摆放与贴片坐标

2026-12-09 使用 Windows 国内专业版 `D:/lceda-pro/lceda-pro.exe`，CLI 与桥接版本为 `4.1.123.e61f456f`，编辑器运行时为 `4.1.123`。`doctor` 的端点为 `JLCEDAProc27b4e86`，`connected` 和 `versionMatch` 均为 `true`，`mode query` 返回 `HALF_OFFLINE`。在 #45 双电阻夹具的临时副本上打开隐藏窗口，等待工程树和图页就绪。原理图导出另等 `sch_Document.waitForAllDocsConsistent` 返回 `ok: true`。PCB 写入用本机 `doc api` 所列画布接口。

| 阶段 | `pcb_PrimitiveComponent.getAll()` 回读 R1（X / Y 为 mil） | 独立落盘贴片表（Ref X / Ref Y 为 mm） |
| --- | --- | --- |
| 基线 | `(57.531, -225.85839999999996, 0°, 1)` | `(1.461, -5.737, 0°, T)` |
| 顶层平移和旋转 | `(80.25, -180.5, 37.50000000000001°, 1)` | `(2.038, -4.585, 37.5°, T)` |
| 换到底层并保存 | `(80.25, -180.5, 37.50000000000001°, 2)` | `(2.038, -4.585, 37.5°, B)` |
| 关闭重开 | `(80.25, -180.5, 37.50000000000001°, 2)` | `(2.038, -4.585, 37.5°, B)` |

R1 图元 ID 为 `29df5cfef6a28ad7`。第一步 `modify(id, {x: 80.25, y: -180.5, rotation: 37.5})` 返回同一器件，角度为 `37.5`。第二步 `modify(id, {layer: 2})` 返回同一器件，角度为 `37.50000000000001`，层为 `2`。`pcb_Document.save()` 返回 `true`。关窗后磁盘 PCB 的 SHA-256 从 `c64158a92f8f0a437fb35b800d76b0a5441765025ae013a6edeb9c2a1fc6a430` 变为 `f3120b23501f5ccf6fca258e15b4755ae50b4fd0f8e5e17b4c7cc6bc0b62cad8`，重开读完后仍为该值。这个保存后的哈希只在同一轮内稳定，不能跨轮复现：2026-12-09 审查复跑同一命令得到 `63eb1c3ebf569437118a8b660314557f0f61aa3c196b44e37336561b3b69d992`，同样是保存后与重开后一致，贴片表哈希则与本轮相同。原理图页 ID `d8cb183b6516009a`、PCB ID `8d5ee792ca67fed4`、工程 ID 和器件 ID 前后一致。R2 (`e0e80cfdb0086500`) 四次回读均为 `(192.278, -225.85839999999996, 0°, 1)`，贴片表整行一致，含 `(4.884, -5.737, 0°, T)`。

每个阶段调用 `getPickAndPlaceFile("placement", "csv", "mm")`，返回名为 `placement` 的 `text/csv` File。实际编码为 UTF-16LE（含 BOM），列间为制表符，基线 1062 字节，后三份 1068 字节。两面都以 mil × 0.0254 后四舍五入到 0.001 mm 得到 `Ref X` 和 `Ref Y`，Y 保持负值。换面时 `Layer` 从 `T` 变 `B`，本样例的锚点与导出角度保持一致。底层和重开两份文件的 SHA-256 都是 `c2f279c7aedb63091a163bcd9224162e156a53f9e7f966300f1cab1cdf04a631`。探针按导出显示精度和画布角度末位浮点差异核对本夹具。生产容差、带极性元件的底层方向、其他角度和不同原点待实测。

原理图前后、PCB 四个阶段均用各自的 `getNetlistFile("placement", "PADS")` 导出。原理图每份 243 字节，PCB 每份 247 字节。`sys_FileSystem.saveFileToFileSystem` 对十个文件均返回 `true`。独立解析落盘网表的 `*PART*` 和 `*SIGNAL*` 记录，两个 R0603 均在，唯一的网络 `M0_LINK` 始终连接 R1.2 与 R2.1。带时间戳的导出备注不参与比较。

| 计时（ms） | 基线 | 顶层移动后 | 底层保存后 | 重开后 |
| --- | ---: | ---: | ---: | ---: |
| PCB 封装列表 API | 47.9 | 27.2 | 1.0 | 72.0 |
| PCB 网表 API | 713.5 | 1198.0 | 504.7 | 689.4 |
| 贴片坐标 API | 3.0 | 2.1 | 2.0 | 4.0 |
| 原理图网表 API | 8.0 | — | — | 8.2 |

两次 `modify` API 分别耗时 0.9、0.5 ms，`save` 耗时 747.9 ms。两次 `open` 的进程墙钟为 1454、1353 ms。打开后，各有一次 `invoke` 在工程就绪检查返回 `pending`，墙钟为 2557、2669 ms。第二次调用分别执行写入和独立重开读取，墙钟为 11771、8219 ms，CLI 的 `durationMs` 为 10922、7348。两次 `session close --destroy` 返回 `closed`，墙钟为 835、826 ms。脚本只在就绪检查尚未通过时重发调用。

在仓库根目录使用 Python 3.12，`--seed` 指向按 [#45 夹具保留步骤](#32-图元定位实测)保留的单页双电阻合成夹具：

```powershell
python -B docs/experiments/eda-pcb-placement/probe.py --cli 'D:/lceda-pro/lceda-pro.exe' --projects-root 'D:/LCEDA/projects' --seed 'D:/LCEDA/projects/nexteda-6Cao3R6GWP3hr1Zy/nexteda-6cao3r6gwp3hr1zy.eprj3'
```

探针逐文件验证复制结果，每次打开前确认没有活动会话，结束时关闭自建窗口并清理本次新建副本。上述完整一轮的 `evidence.json` 和十份原始导出位于本机 `%TEMP%/nexteda-pcb-placement-7iv5cfbm/`。记录含实际 CLI 参数、退出码、完整输出、墙钟和各个 API 的返回。用最终脚本创建另一份副本复跑，四个阶段的摆放和贴片表哈希与首个完整轮次一致，写入和重开调用墙钟为 11509、8441 ms，记录位于 `%TEMP%/nexteda-pcb-placement-xcphwudg/`。两轮各自创建的两个窗口均返回 `closed`，副本 `nexteda-pcb-placement-s3rswmii` 和 `nexteda-pcb-placement-n550wfjx` 均已删除，每轮工程根目录的 41 项前后清单和 6 个种子文件哈希一致。

首次试跑在独立解析器遇到 `*END*     OF ASCII OUTPUT FILE` 后停止，两个修改与保存已返回成功，副本按同一流程关闭并清理。按 PADS 标记修正后提交的脚本跑完了重开和落盘比较。首次记录位于 `%TEMP%/nexteda-pcb-placement-szvgl273/`。

### 单图页读回转 IR

#145、D52 第 4 项，2026-12-12。[`Adapter::read_ir`](../crates/nexteda-eda/src/snapshot.rs) 从工作工程重新读，不用编辑响应代替。`on_project` 重验选定板、工程和图页，`read` 检查前后目录基线；出处用工程与文档 UUID、原生 ID 或 PADS 定位，修订用相对路径到内容哈希的目录清单摘要。原始 `read` 仍供旧事务、导出和实测使用，尚未实现全部 `EdaPort`。

- 单页平面键，器件分开存原理图与 PCB 句柄，料号来自 `Supplier` **和** `Supplier Part`，不猜厂商或 MPN。引脚按图元所属器件、脚号索引；按实际端点拼出 PADS 对照表，不按点号拆词。两端网表或位号集不一致、重复/悬空成员、拼接歧义、缺料源、句柄冲突均拒绝。只接有同名导线组 `NET` 支持的网络，单独的 PADS 名不足以证明是显式命名。依据 `@jlceda/pro-api-types` 0.4.33 `index.d.ts:50902–50924、52609–52649`。
- PCB 第 1/2 层映射顶/底面。按模板保留六位小数的 mil，先还原整数微 mil，再乘 127、除 5000 得 nm，最近取整，半格远离零。正负 `0.0025 mil` 分别为 `64/-64 nm`。未知层、越界和未核实方向的非零旋转均拒绝。
- **单元与覆盖（#209，2026-12-13）**：#188 原先始终把 `pins.unit` 标为不可读。现在复用[工程库证据](#单单元符号的工程库证据)，按同一次读取的位号逐项核对 `singleUnits`。仅接受单元 1、非空工程符号 ID 和与 Source 一致的非空子部件名；多出的位号或矛盾的证据拒绝投影。器件 `ext.jlceda` 保留 `subPart`，有证据时另存 `symbolId`，不截名称后缀。没有证据的实例不填单元；任一脚未知仍保留整块字段缺口，不能按相同料号借用另一件的证据。空板没有需证明的脚。四块仍为 `Partial` 且带未核能力，其他块 `absent`。自动网名、层次图页、共享引脚等未验。
- **写后回归**：`tests/round_trip.rs` 在真实空板上先算两条加件和两条连接的预期，第二次加入同一网络必须用中间网络指纹；再次传 `None` 时 `expect` 拒绝。实写仍走原 `Change`，重开另读四脚后用 `reconcile` 对账；向读数的内存副本加 R3 要恰好报告这一颗意外器件。这项测试不代表真实 `EdaPort::apply`、生产授权、完整板核验或跨适配器验收已接通。

**#209 实测（2026-12-13）。** `2038fd7` 加本次转换和回归，用国内版 `4.1.123.e61f456f` 半离线跑 `cargo test --locked -p nexteda-eda --test round_trip schematic_round_trip -- --ignored --exact --nocapture --test-threads=1`，264.88 s 通过。1 次写入，空板基线后 4 次重开读数相同（含旧事务回读）；两个实例共用一个工程符号，四脚均为 `Some(1)`，预期与实测无差异或缺项。注入 R3 只报 `Component(R3) / Unexpected`。两次独立投影快照均为 `76db8c0aba4bf110a572f7071245587d71d7809a7516fdb84f0f63ab77c99541`，保留两条 DRC 和四文件断言，临时工程和会话已清理。`snapshot::tests` 6 项、`single_units.cjs` 4 项通过；旧版本的单元不可读和无视冲突证据两个反例在修复前均失败。

**#188 历史实测。** `cargo test --locked -p nexteda-eda --lib snapshot::tests` 覆盖 JSON 回环、负坐标和取整边界、缺证与不一致。按 [#43 命令](VERIFICATION.md#嘉立创eda-写入与重开回读43) 实机串行跑 `partial`、`round_trip`：国内版 `4.1.123.e61f456f` 半离线，76.17 s / 208.09 s。部分写入仍仅 R1；正常批次两次独立 `read_ir` 的 2 件、4 脚、2 放置、`M0_LINK` 的 R1.2 / R2.1，所有块哈希一致，快照 `a3ae6eaa2eba7451fcd5cc8dc39a9a983cc4b41c6ce9b520452d05c723885dc9`。这是同一工程重读，不是跨适配器同哈希。另核对两条 DRC 和四份制造文件，自建工程已清理。

## 实测原始记录

实际 argv 以下按 Git Bash 引号规则显示，工作目录在 Windows。每条命令前列出“墙钟毫秒 / 进程退出码”，标准输出和非空标准错误单独保留。命令内的工程 UUID、会话 ID、临时路径均属于本次运行。复测时要用新建工程及上一步返回的标识，并把脚本保存至自己的临时目录。墙钟包含进程启动时间，JSON 的 `durationMs` 由客户端计量。

<details><summary>版本与启动</summary>

```text
# cli-help  906 ms / exit 0
$ lceda-pro --help
JLCEDA Pro 4.1.123.e61f456f

Usage:
  lceda-pro <command> [options]
  lceda-pro [global flags]

Commands:
  activate          Bring the server window up and focus it
  open              Open a project and return its session id; .eprj3 folder projects stay in two-way sync with the editor (disk edits reload automatically, editor saves land on disk automatically); without --path open a bare editor (visible window; --headless for a hidden render)
  stop              Gracefully stop the server
  doctor            Probe the endpoint and report its identity
  session/          Manage sessions (every editor window has one: opened by this CLI, or opened by the user in the GUI)
    list            List sessions (each with origin cli/user, the project path and the window title)
    close           Close any session. For CLI-opened visible windows it ends the session but leaves the window open and usable (pass --destroy to close the window too); windows the user opened are destroyed (the session ends; use `session abort` to also drop it from the list)
    abort           Force-kill a session (last resort; unsaved edits in its window are lost): closes the window even when visible and removes the session from the list; works on windows the user opened too (the only way to drop a stuck one); prefer `session close`
  mode/             Manage the run mode (query the current one; switch between offline and half-offline; online is fixed and cannot be switched)
    switch          Switch the run mode between offline and half-offline (takes effect immediately: no restart, no window reload, and in-flight invocations keep running; the new mode is persisted to config.json and kept after restart). The switch is global: every open window changes at once (per-window switching is not supported). Online mode cannot be switched (neither as target nor while it is the current mode)
    query           Report the current run mode (offline / half_offline / online)
  invoke            Invoke a registered function by extension id + name (source runs on the editor command space; extUuid defaults to eda). ok:true means the code ran, not that the operation succeeded
  functions         List extensions known to the session (editor command space extension index)
  doc/              Query the editor API reference (eda / external / format)
    api             Query the eda namespace (static editor API) progressively (surface / class / method), or find them by keyword with --search
    external        Query the external namespace (extension-injected API; requires a session) progressively (group / interface)
    format          Query the format namespace (design format reference) progressively (surface / type), or find types by keyword with --search
  format/           Format-data utilities (validate eprj3 source you are writing)
    validate        Validate a complete eprj3 source text file (any extension, e.g. .esch2/.epcb2/.epan2) after generating or editing it: structure, JSON, document headers, required fields, cross-atom references and grouping; run this before opening/saving so write-time defects surface with line/field/hint

Global flags:
  --help              Show help for any command:
    lceda-pro <command> --help
  --search <query>    Fuzzy-search commands when unsure of the name:
    lceda-pro --search <query>
  --mcp stdio|http    Start MCP server (details: lceda-pro --mcp --help):
    lceda-pro --mcp http --port 3030

Invocation notes:
  PowerShell does not capture the stdout of this program. Do not use:
    $x = & lceda-pro --help      -> empty
    & lceda-pro --help > out.txt -> empty file
  Use a pipe (`| Out-String`) or Start-Process -Wait -RedirectStandardOutput instead.
# doctor-before  1531 ms / exit 0
$ lceda-pro doctor
{"ok":true,"value":{"endpoint":"JLCEDAProc27b4e86","connected":false,"bridgeVersion":null,"versionMatch":null,"resultChannel":null},"logs":[],"durationMs":24}
# mode-before  8328 ms / exit 0
$ lceda-pro mode query
{"ok":true,"value":{"mode":"HALF_OFFLINE"},"logs":[],"durationMs":1}
# doctor-preopen  844 ms / exit 0
$ lceda-pro doctor
{"ok":true,"value":{"endpoint":"JLCEDAProc27b4e86","connected":true,"bridgeVersion":"4.1.123.e61f456f","versionMatch":true,"resultChannel":null},"logs":[],"durationMs":5}
# open-first  2563 ms / exit 0
$ lceda-pro open --headless true
{"ok":true,"value":{"sessionId":"eccf11b3-f29b-43db-a482-582b3483587e","renderId":1,"path":"","headless":true},"logs":[],"durationMs":1359}
# environment  1110 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/environment.js --args '{}' --timeout 20000
{"ok":true,"value":{"version":"4.1.123","dirs":["D:\\LCEDA\\projects","D:\\LCEDA\\example-projects"]},"logs":[],"durationMs":16}
```

</details>

<details><summary>工程、引脚和首次闭环</summary>

```text
# create  1000 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/create.js --args '{"name":"Resonance-M0-327c282c5b"}' --timeout 20000
{"ok":true,"value":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","logs":[],"durationMs":65}
# project-info  2438 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/project-info.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2"}' --timeout 20000
{"ok":true,"value":{"uuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","name":"Resonance-M0-327c282c5b","sch":[],"pcb":[]},"logs":[],"durationMs":1068}
# board  3062 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/board.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2"}' --timeout 20000
{"ok":true,"value":{"board":"Board2","sch":[{"itemType":"Schematic","uuid":"a5812ed31fe2d648","page":[{"itemType":"Schematic Page","uuid":"228e6b7605de8e6d","name":"P1","parentSchematicUuid":"a5812ed31fe2d648","showTitleBlock":true,"titleBlockData":{}}],"parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board1","name":"Schematic1"},{"itemType":"Schematic","uuid":"100ef03b1ee82659","page":[{"itemType":"Schematic Page","uuid":"1b357a8e164e1ab4","name":"P1","parentSchematicUuid":"100ef03b1ee82659","showTitleBlock":true,"titleBlockData":{}}],"parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board2","name":"Schematic2"}],"pcb":[{"itemType":"PCB","uuid":"311fe20f1cf1db42","name":"PCB1","parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board1"},{"itemType":"PCB","uuid":"8dd7af1a89e887e2","name":"PCB2","parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board2"}]},"logs":[],"durationMs":1997}
# lookup  1063 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/lookup.js --args '{"code":"C25804"}' --timeout 20000
{"ok":true,"value":[{"uuid":"b948db94476e4027ac8953235755ec96","libraryUuid":"0819f05c4eef4c71ace90d822a990e87","classification":{"libraryUuid":"0819f05c4eef4c71ace90d822a990e87","libraryType":"3","primaryClassificationUuid":"8c8194fd9d1c41dfa56772c13dc7cff6","secondaryClassificationUuid":"a9e1db3973044222a2bbd5acdeaef2e4"},"ordinal":0,"name":"0603WAF1002T5E","symbolName":"","symbolUuid":"e23085a8f904493eb2ce369cbc1b267c","symbol":{"name":"","uuid":"e23085a8f904493eb2ce369cbc1b267c","libraryUuid":"0819f05c4eef4c71ace90d822a990e87"},"footprintUuid":"50b4943912284dab97752312e589e9e2","footprint":{"name":"","uuid":"50b4943912284dab97752312e589e9e2","libraryUuid":"0819f05c4eef4c71ace90d822a990e87"},"model3DName":"R0603","model3DUuid":"fc143cca1e79419f9cd78b61e9279f08","model3D":{"name":"R0603","uuid":"fc143cca1e79419f9cd78b61e9279f08","libraryUuid":"0819f05c4eef4c71ace90d822a990e87"},"imageUuid":"https://alimg.szlcsc.com/upload/public/product/middle/20250618/A8DD5FF53E8BE3A05CC533FBBE26BF71.jpg","description":"电阻类型:厚膜电阻;阻值:10kΩ;精度:±1%;功率:100mW;工作电压:75V;温度系数:±100ppm/℃;","otherProperty":{"LCSC Part Name":"厚膜电阻 10kΩ ±1% 100mW","Supplier Part":"C25804","Manufacturer":"UNI-ROYAL(厚声)","Manufacturer Part":"0603WAF1002T5E","Supplier Footprint":"0603","JLCPCB Part Class":"Basic Part","Datasheet":"https://item.szlcsc.com/datasheet/0603WAF1002T5E/26547.html","Supplier":"LCSC","Add into BOM":"yes","Convert to PCB":"yes","Symbol":"e23085a8f904493eb2ce369cbc1b267c","Designator":"R?","Footprint":"50b4943912284dab97752312e589e9e2","3D Model":"fc143cca1e79419f9cd78b61e9279f08","3D Model Title":"R0603","3D Model Transform":"31.8897,63.7794,0,90,0,0,0,0,0","Type":"厚膜电阻","Value":"10kΩ","Tolerance":"±1%","Power(Watts)":"100mW","Voltage-Supply(Max)":"75V","Temperature Coefficient":"±100ppm/℃","Operating Temperature":"-55℃~+155℃","Name":"={Value}"}}],"logs":[],"durationMs":134}
# symbol  1031 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/symbol.js --args '{"sym":"e23085a8f904493eb2ce369cbc1b267c","lib":"0819f05c4eef4c71ace90d822a990e87"}' --timeout 20000
{"ok":true,"value":{"uuid":"e23085a8f904493eb2ce369cbc1b267c","bodyBBox":{"minX":-10,"minY":-4,"maxX":10,"maxY":4},"fullBBox":{"minX":-20,"minY":-4,"maxX":20,"maxY":4},"pins":[{"pinId":"e3","pinNumber":"2","pinName":"2","x":20,"y":0,"rotation":0,"side":"right","length":10,"direction":"IN"},{"pinId":"e7","pinNumber":"1","pinName":"1","x":-20,"y":0,"rotation":180,"side":"left","length":10,"direction":"IN"}],"textAnchors":[]},"logs":[],"durationMs":150}
# place  1297 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/place.js --args '{"identity":{"projectId":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","schematicName":"Schematic2","pageName":"P1"},"lib":"0819f05c4eef4c71ace90d822a990e87","name":"0603WAF1002T5E","parts":[{"designator":"R1","x":0,"y":0},{"designator":"R2","x":80,"y":0}]}' --timeout 20000
{"ok":true,"value":[{"placed":{"primitiveId":"2af43208b57dc448","designator":"R1"},"pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0,"side":"right","length":10,"direction":"IN","bodyBBox":{"minX":-10,"minY":-4,"maxX":10,"maxY":4}},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0,"side":"left","length":10,"direction":"IN","bodyBBox":{"minX":-10,"minY":-4,"maxX":10,"maxY":4}}]},{"placed":{"primitiveId":"3081fb006fcabbf0","designator":"R2"},"pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":0,"side":"right","length":10,"direction":"IN","bodyBBox":{"minX":70,"minY":-4,"maxX":90,"maxY":4}},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":0,"side":"left","length":10,"direction":"IN","bodyBBox":{"minX":70,"minY":-4,"maxX":90,"maxY":4}}]}],"logs":[],"durationMs":443}
# wire  1579 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/wire.js --args '{"identity":{"projectId":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","schematicName":"Schematic2","pageName":"P1"},"line":[[20,0],[60,0]],"net":"M0_LINK"}' --timeout 20000
{"ok":true,"value":{"wire":{"primitiveId":"01d9c1d232220049","net":"M0_LINK"},"persist":{"waitedMs":374,"pendingDocs":[]}},"logs":[],"durationMs":388}
# save-sch  2047 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/save-sch.js --args '{"doc":"1b357a8e164e1ab4","id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2"}' --timeout 20000
{"ok":true,"value":{"saved":true,"consistent":true,"persist":{"waitedMs":0,"pendingDocs":[]}},"logs":[],"durationMs":1182}
# snap-before  1047 ms / exit 0
$ lceda-pro invoke --session eccf11b3-f29b-43db-a482-582b3483587e --code-file D:/Resonance-codex/target/eda2/snap-before.js --args '{"name":"Resonance-M0-327c282c5b","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":0,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":0,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":0},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":0}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:21:05\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n*SIGNAL* M0_LINK\r\nR1.2 R2.1 \r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":217}
# close-first  844 ms / exit 0
$ lceda-pro session close --session eccf11b3-f29b-43db-a482-582b3483587e --destroy
{"ok":true,"value":{"sessionId":"eccf11b3-f29b-43db-a482-582b3483587e","status":"closed","headless":true},"logs":[],"durationMs":6}
# reopen  1406 ms / exit 0
$ lceda-pro open --path D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3 --headless true
{"ok":true,"value":{"sessionId":"e6fca809-ea67-4cbb-996e-cfa2ca7fad6c","renderId":2,"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","headless":true},"logs":[],"durationMs":534}
# snap-after  1984 ms / exit 1
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/snap-after.js --args '{"name":"Resonance-M0-327c282c5b","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":false,"error":{"code":"EXECUTION_ERROR","message":"Cannot read properties of undefined (reading 'find')","cause":{"name":"TypeError"}}}
stderr> EXECUTION_ERROR: Cannot read properties of undefined (reading 'find')
# reopen-tree  812 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/reopen-tree.js --args '{}' --timeout 20000
{"ok":true,"value":{"ready":true,"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","name":"resonance-m0-327c282c5b","sch":[{"itemType":"Schematic","uuid":"a5812ed31fe2d648","page":[{"itemType":"Schematic Page","uuid":"228e6b7605de8e6d","name":"P1","parentSchematicUuid":"a5812ed31fe2d648","showTitleBlock":true,"titleBlockData":{}}],"parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board1","name":"Schematic1"},{"itemType":"Schematic","uuid":"100ef03b1ee82659","page":[{"itemType":"Schematic Page","uuid":"1b357a8e164e1ab4","name":"P1","parentSchematicUuid":"100ef03b1ee82659","showTitleBlock":true,"titleBlockData":{}}],"parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board2","name":"Schematic2"}],"pcb":[{"itemType":"PCB","uuid":"311fe20f1cf1db42","name":"PCB1","parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board1"},{"itemType":"PCB","uuid":"8dd7af1a89e887e2","name":"PCB2","parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board2"}]},"logs":[],"durationMs":7}
# snap-ready  2031 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/snap-ready.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":0,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":0,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":0},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":0}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:21:32\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n*SIGNAL* M0_LINK\r\nR1.2 R2.1 \r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":1265}
```

</details>

<details><summary>检查与制造文件</summary>

```text
# erc  812 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/erc.js --args '{}' --timeout 20000
{"ok":true,"value":[{"type":"warn","rule":"OBJECTOUTSIDESHEET","primitives":[{"primitiveId":"2af43208b57dc448","sheet":"1b357a8e164e1ab4","name":"R1"}]},{"type":"warn","rule":"OBJECTOUTSIDESHEET","primitives":[{"primitiveId":"3081fb006fcabbf0","sheet":"1b357a8e164e1ab4","name":"R2"}]},{"type":"warn","rule":"OBJECTOUTSIDESHEET","primitives":[{"primitiveId":"01d9c1d232220049","sheet":"1b357a8e164e1ab4","name":"M0_LINK"}]}],"logs":[],"durationMs":9}
# export-sch  1094 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/export-sch.js --args '{"net":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/m0.asc","bom":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/bom.csv"}' --timeout 20000
{"ok":true,"value":[{"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/m0.asc","bytes":243},{"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/bom.csv","bytes":340}],"logs":[],"durationMs":49}
# import-pcb  7937 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/import-pcb.js --args '{"doc":"8dd7af1a89e887e2","sch":"100ef03b1ee82659"}' --timeout 20000
{"ok":true,"value":{"imported":true,"stack":{"layers":[{"layerId":3,"layerName":"Top Silkscreen Layer","layerType":"TOP_SILK","kind":"other","material":null,"thickness":0,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":1},{"layerId":7,"layerName":"Top Paste Mask Layer","layerType":"TOP_PASTE_MASK","kind":"other","material":null,"thickness":0,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":2},{"layerId":5,"layerName":"Top Solder Mask Layer","layerType":"TOP_SOLDER_MASK","kind":"other","material":"","thickness":0.3937007,"permittivity":3.3,"lossTangent":0.02,"isKeepIsland":true,"zIndex":3},{"layerId":1,"layerName":"Top Layer","layerType":"TOP","kind":"copper","material":null,"thickness":1.3789524499999999,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":1000},{"layerId":361,"layerName":"Dielectric1","layerType":"SUBSTRATE","kind":"dielectric","material":"FR4","thickness":59.448805699999994,"permittivity":4.5,"lossTangent":0,"isKeepIsland":true,"zIndex":1001},{"layerId":2,"layerName":"Bottom Layer","layerType":"BOTTOM","kind":"copper","material":null,"thickness":1.37795245,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":9000},{"layerId":6,"layerName":"Bottom Solder Mask Layer","layerType":"BOT_SOLDER_MASK","kind":"other","material":"","thickness":0.3937007,"permittivity":3.3,"lossTangent":0.02,"isKeepIsland":true,"zIndex":10000},{"layerId":8,"layerName":"Bottom Paste Mask Layer","layerType":"BOT_PASTE_MASK","kind":"other","material":null,"thickness":0,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":10001},{"layerId":4,"layerName":"Bottom Silkscreen Layer","layerType":"BOT_SILK","kind":"other","material":null,"thickness":0,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":10002}],"totalThickness":62.99311199999999,"unit":"mil"}},"logs":[],"durationMs":6686}
# pcb-parts  968 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/pcb-parts.js --args '{}' --timeout 20000
{"ok":true,"value":[{"ref":"R1","x":57.531,"y":-225.85840000000002},{"ref":"R2","x":192.27800000000013,"y":-225.85840000000002}],"logs":[],"durationMs":4}
# fault-pcb  797 ms / exit 1
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/fault-pcb.js --args '{"corners":[[-43,-326],[293,-326],[293,-125],[-43,-125]],"via":[["M0_LINK",-3,-286],["M0_FAULT",5,-286]]}' --timeout 20000
{"ok":false,"error":{"code":"EXECUTION_ERROR","message":"Cannot read properties of undefined (reading 'primitiveId')","cause":{"name":"Error"}}}
stderr> EXECUTION_ERROR: Cannot read properties of undefined (reading 'primitiveId')
# drc  2406 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/drc.js --args '{}' --timeout 20000
{"ok":true,"value":{"state":"failed","totalCount":2,"failedItems":0,"violations":[{"ruleName":"Common","errorType":"No Connection","layerIds":[1],"position":{"x":87.191,"y":-225.85840000000002},"obj1":"7b0c41eb7b7f1687e7","obj1Type":"SMD Pad","explanation":"Common","globalIndex":"err0"},{"ruleName":"Common","errorType":"No Connection","layerIds":[1],"position":{"x":162.6180000000001,"y":-225.85840000000002},"obj1":"713f46beaafd8b59e8","obj1Type":"SMD Pad","explanation":"Common","globalIndex":"err1"}],"checkedAt":1796412144825},"logs":[],"durationMs":1545}
# pcb-fault-read  922 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/pcb-fault-read.js --args '{}' --timeout 20000
{"ok":true,"value":{"lines":[],"vias":0,"outlines":[]},"logs":[],"durationMs":3}
# outline  796 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/outline.js --args '{"rect":["R",-43,-125,336,201,0,0]}' --timeout 20000
{"ok":true,"value":{"id":"d73bfd27bba2cce1","back":["d73bfd27bba2cce1"]},"logs":[],"durationMs":14}
# drills  1563 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/drills.js --args '{"via":[["M0_LINK",-3,-286],["M0_FAULT",5,-286]]}' --timeout 20000
{"ok":true,"value":[["M0_LINK",-3,-286,12],["M0_FAULT",5,-286,12]],"logs":[],"durationMs":657}
# drc-vias  2906 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/drc-vias.js --args '{}' --timeout 20000
{"ok":true,"value":{"state":"failed","totalCount":7,"failedItems":0,"violations":[{"ruleName":"copperThickness1oz","errorType":"Safe Spacing","layerIds":[1],"position":{"x":9,"y":-286},"obj1":"92f9dee4c88a256a","obj1Type":"Via","obj2":"387505b8405c43c2","obj2Type":"Via","explanation":"copperThickness1oz","minDistance":0,"clearance":0.59843,"globalIndex":"err2"},{"ruleName":"otherClearance","errorType":"Other Spacing","layerIds":[12],"position":{"x":3,"y":-286},"obj1":"92f9dee4c88a256a","obj1Type":"Hole","obj2":"387505b8405c43c2","obj2Type":"Hole","explanation":"otherClearance","minDistance":0,"clearance":1.1811,"globalIndex":"err3"},{"ruleName":"copperThickness1oz","errorType":"Safe Spacing","layerIds":[1,12],"position":{"x":11,"y":-286},"obj1":"92f9dee4c88a256a","obj1Type":"Via","obj2":"387505b8405c43c2","obj2Type":"Hole","explanation":"copperThickness1oz","minDistance":0,"clearance":0.6929000000000001,"globalIndex":"err4"},{"ruleName":"copperThickness1oz","errorType":"Safe Spacing","layerIds":[12,1],"position":{"x":3,"y":-286},"obj1":"92f9dee4c88a256a","obj1Type":"Hole","obj2":"387505b8405c43c2","obj2Type":"Via","explanation":"copperThickness1oz","minDistance":0,"clearance":0.6929000000000001,"globalIndex":"err5"},{"ruleName":"Common","errorType":"No Connection","layerIds":[1],"position":{"x":87.191,"y":-225.85840000000002},"obj1":"7b0c41eb7b7f1687e7","obj1Type":"SMD Pad","explanation":"Common","globalIndex":"err6"},{"ruleName":"Common","errorType":"No Connection","layerIds":[1],"position":{"x":162.6180000000001,"y":-225.85840000000002},"obj1":"713f46beaafd8b59e8","obj1Type":"SMD Pad","explanation":"Common","globalIndex":"err7"},{"ruleName":"Common","errorType":"No Connection","layerIds":[12],"position":{"x":-3.0000000000000004,"y":-286},"obj1":"92f9dee4c88a256a","obj1Type":"Via","explanation":"Common","globalIndex":"err8"}],"checkedAt":1796412169993},"logs":[],"durationMs":1962}
# export-pcb  1515 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/export-pcb.js --args '{"gerber":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/gerber.zip","pos":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/pick-place.csv"}' --timeout 30000
{"ok":true,"value":[{"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/gerber.zip","bytes":13488},{"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/pick-place.csv","bytes":1062}],"logs":[],"durationMs":733}
```

</details>

<details><summary>两个窗口和开放工程回滚</summary>

```text
# observer-base  1500 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/observer-base.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":0,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":0,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":0},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":0}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:23:15\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n*SIGNAL* M0_LINK\r\nR1.2 R2.1 \r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":643}
# open-writer  1500 ms / exit 0
$ lceda-pro open --path D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3 --headless true
{"ok":true,"value":{"sessionId":"831a2d15-c760-4282-82f0-43e3c1b341bc","renderId":3,"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","headless":true},"logs":[],"durationMs":454}
# canvas-edit  9609 ms / exit 1
$ lceda-pro invoke --session 831a2d15-c760-4282-82f0-43e3c1b341bc --code-file D:/Resonance-codex/target/eda2/canvas-edit.js --args '{"doc":"1b357a8e164e1ab4","id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","part":"3081fb006fcabbf0","y":40}' --timeout 20000
{"ok":false,"error":{"code":"EXECUTION_ERROR","message":"document not ready","cause":{"name":"Error"}}}
stderr> EXECUTION_ERROR: document not ready
# writer-tree  938 ms / exit 0
$ lceda-pro invoke --session 831a2d15-c760-4282-82f0-43e3c1b341bc --code-file D:/Resonance-codex/target/eda2/writer-tree.js --args '{}' --timeout 20000
{"ok":true,"value":{"ready":true,"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","name":"resonance-m0-327c282c5b","sch":[{"itemType":"Schematic","uuid":"a5812ed31fe2d648","page":[{"itemType":"Schematic Page","uuid":"228e6b7605de8e6d","name":"P1","parentSchematicUuid":"a5812ed31fe2d648","showTitleBlock":true,"titleBlockData":{}}],"parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board1","name":"Schematic1"},{"itemType":"Schematic","uuid":"100ef03b1ee82659","page":[{"itemType":"Schematic Page","uuid":"1b357a8e164e1ab4","name":"P1","parentSchematicUuid":"100ef03b1ee82659","showTitleBlock":true,"titleBlockData":{}}],"parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board2","name":"Schematic2"}],"pcb":[{"itemType":"PCB","uuid":"311fe20f1cf1db42","name":"PCB1","parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board1"},{"itemType":"PCB","uuid":"8dd7af1a89e887e2","name":"PCB2","parentProjectUuid":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","parentBoardName":"Board2"}]},"logs":[],"durationMs":15}
# writer-tab  1609 ms / exit 0
$ lceda-pro invoke --session 831a2d15-c760-4282-82f0-43e3c1b341bc --code-file D:/Resonance-codex/target/eda2/writer-tab.js --args '{"doc":"1b357a8e164e1ab4"}' --timeout 20000
{"ok":true,"value":{"tab":"1b357a8e164e1ab4@be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","state":"notLoaded"},"logs":[],"durationMs":651}
# writer-ready  3922 ms / exit 0
$ lceda-pro invoke --session 831a2d15-c760-4282-82f0-43e3c1b341bc --code-file D:/Resonance-codex/target/eda2/writer-ready.js --args '{"tab":"1b357a8e164e1ab4@be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2"}' --timeout 20000
{"ok":true,"value":{"active":false,"ready":false},"logs":[],"durationMs":3003}
# writer-edit  1313 ms / exit 0
$ lceda-pro invoke --session 831a2d15-c760-4282-82f0-43e3c1b341bc --code-file D:/Resonance-codex/target/eda2/writer-edit.js --args '{"projectId":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","schematicName":"Schematic2","pageName":"P1","primitiveId":"3081fb006fcabbf0","y":40}' --timeout 20000
{"ok":true,"value":{"id":"3081fb006fcabbf0","y":40,"persist":{"waitedMs":359,"pendingDocs":[]}},"logs":[],"durationMs":378}
# observer-edit  1187 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/observer-edit.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":0,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":0,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":0},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":0}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:24:23\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n*SIGNAL* M0_LINK\r\nR1.2 R2.1 \r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":225}
# observer-later  1078 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/observer-later.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":0,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":40,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":40},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":40}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:24:36\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n*SIGNAL* M0_LINK\r\nR1.2 \r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":140}
# close-writer  954 ms / exit 0
$ lceda-pro session close --session 831a2d15-c760-4282-82f0-43e3c1b341bc --destroy
{"ok":true,"value":{"sessionId":"831a2d15-c760-4282-82f0-43e3c1b341bc","status":"closed","headless":true},"logs":[],"durationMs":10}
# canvas-main  1937 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/canvas-main.js --args '{"doc":"1b357a8e164e1ab4","id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","part":"3081fb006fcabbf0","y":60}' --timeout 20000
{"ok":true,"value":{"part":"3081fb006fcabbf0","y":60,"saved":true,"persist":{"waitedMs":0,"pendingDocs":[]}},"logs":[],"durationMs":963}
# open-save  938 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/open-save.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","comp":"3081fb006fcabbf0"}' --timeout 20000
{"ok":true,"value":{"before":60,"saved":true,"persist":{"ok":true,"value":{"waitedMs":0,"pendingDocs":[]}},"after":60},"logs":[],"durationMs":28}
# rollback-read  1281 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/rollback-read.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":0,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":0,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":0},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":0}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:25:03\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n*SIGNAL* M0_LINK\r\nR1.2 R2.1 \r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":195}
# race-baseline  2000 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/race-baseline.js --args '{"doc":"1b357a8e164e1ab4","id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","part":"3081fb006fcabbf0","y":60}' --timeout 20000
{"ok":true,"value":{"part":"3081fb006fcabbf0","y":60,"saved":true,"persist":{"waitedMs":0,"pendingDocs":[]}},"logs":[],"durationMs":954}
# race-edit  1656 ms / exit 0
$ lceda-pro invoke --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --code-file D:/Resonance-codex/target/eda2/race-edit.js --args '{"ready":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/race-ready","go":"D:/LCEDA/projects/Resonance-M0-327c282c5b/m0-exports/race-go","r1":"2af43208b57dc448","r2":"3081fb006fcabbf0","id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2"}' --timeout 20000
{"ok":true,"value":{"before":60,"atEdit":60,"after":60,"r1x":10,"persist":{"ok":true,"value":{"waitedMs":0,"pendingDocs":[]}}},"logs":[],"durationMs":777}
# close-observer  969 ms / exit 0
$ lceda-pro session close --session e6fca809-ea67-4cbb-996e-cfa2ca7fad6c --destroy
{"ok":true,"value":{"sessionId":"e6fca809-ea67-4cbb-996e-cfa2ca7fad6c","status":"closed","headless":true},"logs":[],"durationMs":10}
# reopen-race  1484 ms / exit 0
$ lceda-pro open --path D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3 --headless true
{"ok":true,"value":{"sessionId":"b6466ea0-2ed9-42d9-9798-79311982552a","renderId":4,"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","headless":true},"logs":[],"durationMs":444}
# race-reopened  2750 ms / exit 1
$ lceda-pro invoke --session b6466ea0-2ed9-42d9-9798-79311982552a --code-file D:/Resonance-codex/target/eda2/race-reopened.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":false,"error":{"code":"EXECUTION_ERROR","message":"project not ready","cause":{"name":"Error"}}}
stderr> EXECUTION_ERROR: project not ready
# close-last  922 ms / exit 0
$ lceda-pro session close --session b6466ea0-2ed9-42d9-9798-79311982552a --destroy
{"ok":true,"value":{"sessionId":"b6466ea0-2ed9-42d9-9798-79311982552a","status":"closed","headless":true},"logs":[],"durationMs":4}
# reopen-verify  1453 ms / exit 0
$ lceda-pro open --path D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3 --headless true
{"ok":true,"value":{"sessionId":"212979fe-0c4d-4842-8624-7482a55e6bb0","renderId":5,"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","headless":true},"logs":[],"durationMs":440}
# verify-tree  2047 ms / exit 0
$ lceda-pro invoke --session 212979fe-0c4d-4842-8624-7482a55e6bb0 --code-file D:/Resonance-codex/target/eda2/verify-tree.js --args '{}' --timeout 20000
{"ok":true,"value":{"ready":false},"logs":[],"durationMs":1015}
# race-final  2157 ms / exit 0
$ lceda-pro invoke --session 212979fe-0c4d-4842-8624-7482a55e6bb0 --code-file D:/Resonance-codex/target/eda2/race-final.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":10,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":30,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-10,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":60,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":60},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":60}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:26:41\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":1248}
# close-verify  875 ms / exit 0
$ lceda-pro session close --session 212979fe-0c4d-4842-8624-7482a55e6bb0 --destroy
{"ok":true,"value":{"sessionId":"212979fe-0c4d-4842-8624-7482a55e6bb0","status":"closed","headless":true},"logs":[],"durationMs":6}
```

</details>

<details><summary>冷启动、关闭后恢复、独立观察画布</summary>

```text
# sessions-prestop  1157 ms / exit 0
$ lceda-pro session list
{"ok":true,"value":[{"sessionId":"eccf11b3-f29b-43db-a482-582b3483587e","renderId":1,"status":"closed","headless":true,"origin":"cli","path":null,"title":null},{"sessionId":"e6fca809-ea67-4cbb-996e-cfa2ca7fad6c","renderId":2,"status":"closed","headless":true,"origin":"cli","path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","title":null},{"sessionId":"831a2d15-c760-4282-82f0-43e3c1b341bc","renderId":3,"status":"closed","headless":true,"origin":"cli","path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","title":null},{"sessionId":"b6466ea0-2ed9-42d9-9798-79311982552a","renderId":4,"status":"closed","headless":true,"origin":"cli","path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","title":null},{"sessionId":"212979fe-0c4d-4842-8624-7482a55e6bb0","renderId":5,"status":"closed","headless":true,"origin":"cli","path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","title":null}],"logs":[],"durationMs":0}
# stop-test-service  1078 ms / exit 0
$ lceda-pro stop
{"ok":true,"value":"stopping","logs":[],"durationMs":0}
# doctor-cold  1109 ms / exit 0
$ lceda-pro doctor
{"ok":true,"value":{"endpoint":"JLCEDAProc27b4e86","connected":false,"bridgeVersion":null,"versionMatch":null,"resultChannel":null},"logs":[],"durationMs":4}
# cold-open  8172 ms / exit 0
$ lceda-pro open --headless true
{"ok":true,"value":{"sessionId":"4d3bf1fa-8cfd-42bc-b7b6-ca49623c03f5","renderId":1,"path":"","headless":true},"logs":[],"durationMs":692}
# doctor-cold-after  859 ms / exit 0
$ lceda-pro doctor
{"ok":true,"value":{"endpoint":"JLCEDAProc27b4e86","connected":true,"bridgeVersion":"4.1.123.e61f456f","versionMatch":true,"resultChannel":true},"logs":[],"durationMs":6}
# cold-close  1078 ms / exit 0
$ lceda-pro session close --session 4d3bf1fa-8cfd-42bc-b7b6-ca49623c03f5 --destroy
{"ok":true,"value":{"sessionId":"4d3bf1fa-8cfd-42bc-b7b6-ca49623c03f5","status":"closed","headless":true},"logs":[],"durationMs":8}
# before-offline-restore  953 ms / exit 0
$ lceda-pro session list
{"ok":true,"value":[{"sessionId":"4d3bf1fa-8cfd-42bc-b7b6-ca49623c03f5","renderId":1,"status":"closed","headless":true,"origin":"cli","path":null,"title":null}],"logs":[],"durationMs":0}
# offline-open  1579 ms / exit 0
$ lceda-pro open --headless true --path D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3
{"ok":true,"value":{"sessionId":"30e0b52e-2767-4ed6-b828-4c19a6bdebea","renderId":2,"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","headless":true},"logs":[],"durationMs":545}
# offline-read  2157 ms / exit 0
$ lceda-pro invoke --session 30e0b52e-2767-4ed6-b828-4c19a6bdebea --code-file D:/Resonance-codex/target/eda2/offline-read.js --args '{"id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","sch":"Schematic2","page":"P1"}' --timeout 20000
{"ok":true,"value":{"parts":[{"designator":"R1","id":"2af43208b57dc448","x":0,"y":0,"part":"C25804","pins":[{"pinId":"2af43208b57dc448-e3","pinNumber":"2","pinName":"2","x":20,"y":0},{"pinId":"2af43208b57dc448-e7","pinNumber":"1","pinName":"1","x":-20,"y":0}]},{"designator":"R2","id":"3081fb006fcabbf0","x":80,"y":0,"part":"C25804","pins":[{"pinId":"3081fb006fcabbf0-e3","pinNumber":"2","pinName":"2","x":100,"y":0},{"pinId":"3081fb006fcabbf0-e7","pinNumber":"1","pinName":"1","x":60,"y":0}]}],"netlist":"!PADS-POWERPCB-V9.0-MILS-CP936! Created by EasyEDA Pro V4.1.123\r\n*REMARK* Schematic -- 2026-12-05 03:27:45\r\n*REMARK*  \r\n\r\n*PART*       ITEMS\r\nR1      R0603\r\nR2      R0603\r\n*NET*\r\n*SIGNAL* M0_LINK\r\nR1.2 R2.1 \r\n\r\n*END*     OF ASCII OUTPUT FILE\r\n"},"logs":[],"durationMs":1277}
# default-netlist  875 ms / exit 0
$ lceda-pro invoke --session 30e0b52e-2767-4ed6-b828-4c19a6bdebea --code-file D:/Resonance-codex/target/eda2/default-netlist.js --args '{}' --timeout 20000
{"ok":true,"value":{"name":"Netlist_Schematic2_2026-12-05.enet","bytes":6292,"prefix":"{\n    \"version\": \"2.0.0\",\n    \"projectId\": \"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2\",\n    \"components\": {\n        \"gge1\": {\n           "},"logs":[],"durationMs":9}
# source-observer-open  1390 ms / exit 0
$ lceda-pro open --headless true --path D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3
{"ok":true,"value":{"sessionId":"3cb0c9b6-d188-4053-b1a2-391b6b36d8d7","renderId":3,"path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","headless":true},"logs":[],"durationMs":431}
# independent-before  890 ms / exit 0
$ lceda-pro invoke --session 3cb0c9b6-d188-4053-b1a2-391b6b36d8d7 --code-file D:/Resonance-codex/target/eda2/independent-before.js --args '{"projectId":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","schematicName":"Schematic2","pageName":"P1","primitiveId":"3081fb006fcabbf0"}' --timeout 20000
{"ok":true,"value":{"id":"3081fb006fcabbf0","x":80,"y":0},"logs":[],"durationMs":10}
# canvas-external  2032 ms / exit 0
$ lceda-pro invoke --session 30e0b52e-2767-4ed6-b828-4c19a6bdebea --code-file D:/Resonance-codex/target/eda2/canvas-external.js --args '{"doc":"1b357a8e164e1ab4","id":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","part":"3081fb006fcabbf0","y":20}' --timeout 20000
{"ok":true,"value":{"part":"3081fb006fcabbf0","y":20,"saved":true,"persist":{"waitedMs":0,"pendingDocs":[]}},"logs":[],"durationMs":971}
# independent-after  1015 ms / exit 0
$ lceda-pro invoke --session 3cb0c9b6-d188-4053-b1a2-391b6b36d8d7 --code-file D:/Resonance-codex/target/eda2/independent-after.js --args '{"projectId":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","schematicName":"Schematic2","pageName":"P1","primitiveId":"3081fb006fcabbf0"}' --timeout 20000
{"ok":true,"value":{"id":"3081fb006fcabbf0","x":80,"y":0},"logs":[],"durationMs":3}
# independent-later  906 ms / exit 0
$ lceda-pro invoke --session 3cb0c9b6-d188-4053-b1a2-391b6b36d8d7 --code-file D:/Resonance-codex/target/eda2/independent-later.js --args '{"projectId":"be2ac52087174a095a64f91ddaf3a086c537f6f22ce9dbf5513b9c7198c550a2","schematicName":"Schematic2","pageName":"P1","primitiveId":"3081fb006fcabbf0"}' --timeout 20000
{"ok":true,"value":{"id":"3081fb006fcabbf0","x":80,"y":20},"logs":[],"durationMs":3}
# close-source-observer  953 ms / exit 0
$ lceda-pro session close --session 3cb0c9b6-d188-4053-b1a2-391b6b36d8d7 --destroy
{"ok":true,"value":{"sessionId":"3cb0c9b6-d188-4053-b1a2-391b6b36d8d7","status":"closed","headless":true},"logs":[],"durationMs":4}
# close-canvas  1000 ms / exit 0
$ lceda-pro session close --session 30e0b52e-2767-4ed6-b828-4c19a6bdebea --destroy
{"ok":true,"value":{"sessionId":"30e0b52e-2767-4ed6-b828-4c19a6bdebea","status":"closed","headless":true},"logs":[],"durationMs":5}
# session-final  1016 ms / exit 0
$ lceda-pro session list
{"ok":true,"value":[{"sessionId":"4d3bf1fa-8cfd-42bc-b7b6-ca49623c03f5","renderId":1,"status":"closed","headless":true,"origin":"cli","path":null,"title":null},{"sessionId":"30e0b52e-2767-4ed6-b828-4c19a6bdebea","renderId":2,"status":"closed","headless":true,"origin":"cli","path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","title":null},{"sessionId":"3cb0c9b6-d188-4053-b1a2-391b6b36d8d7","renderId":3,"status":"closed","headless":true,"origin":"cli","path":"D:/LCEDA/projects/Resonance-M0-327c282c5b/resonance-m0-327c282c5b.eprj3","title":null}],"logs":[],"durationMs":0}
# restore-service  984 ms / exit 0
$ lceda-pro stop
{"ok":true,"value":"stopping","logs":[],"durationMs":0}
# final-doctor  953 ms / exit 0
$ lceda-pro doctor
{"ok":true,"value":{"endpoint":"JLCEDAProc27b4e86","connected":false,"bridgeVersion":null,"versionMatch":null,"resultChannel":null},"logs":[],"durationMs":5}
```

</details>

<details><summary>实际传给 --code-file 的脚本正文</summary>

以下以文件名标出正文。多个文件名列在一起时，传入的 JavaScript 逐字相同。

```js
// environment.js
return {version: eda.sys_Environment.getEditorCurrentVersion(), dirs: await eda.sys_FileSystem.getProjectsPaths()};
// create.js
const a=__CLI__.args; const id=await eda.dmt_Project.createProject(a.name,a.name); if(!id) throw Error('createProject returned no project'); return id;
// project-info.js
const id=__CLI__.args.id; if(!await eda.dmt_Project.openProject(id) || !await eda.dmt_Project.waitForReady(id,5000)) throw Error('project unavailable'); const info=await eda.dmt_Project.getCurrentProjectInfo(); return {uuid:info.uuid,name:info.friendlyName,sch:await eda.dmt_Schematic.getAllSchematicsInfo(),pcb:await eda.dmt_Pcb.getAllPcbsInfo()};
// board.js
const a=__CLI__.args; if((await eda.dmt_Project.getCurrentProjectInfo()).uuid!==a.id) throw Error('project mismatch'); const board=await eda.dmt_Board.createBoard(); if(!board || !await eda.dmt_Project.waitForReady(a.id,8000)) throw Error('board not ready'); return {board,sch:await eda.dmt_Schematic.getAllSchematicsInfo(),pcb:await eda.dmt_Pcb.getAllPcbsInfo()};
// lookup.js
const c=__CLI__.args.code; const list=await eda.lib_Device.getByLcscIds([c]); return list;
// symbol.js
return await eda.lib_Symbol.getGeometry(__CLI__.args.sym,__CLI__.args.lib);
// place.js
const {identity,parts,lib,name}=__CLI__.args;
const result=[];
for(const part of parts){
 const placed=await eda.sch_SourcePrimitiveComponent.add({...identity,...part,libraryUuid:lib,name});
 if(!placed.ok) throw Error(JSON.stringify(placed.error));
 const geom=await eda.sch_SourcePin.getGeometry({...identity,primitiveId:placed.value.primitiveId});
 if(!geom.ok) throw Error(JSON.stringify(geom.error));
 result.push({placed:placed.value,pins:geom.value});
}
return result;
// wire.js
const a=__CLI__.args;
const w=await eda.sch_SourcePrimitiveWire.add({...a.identity,line:a.line,net:a.net});
if(!w.ok) throw Error(JSON.stringify(w.error));
const persist=await eda.sch_SourceDocument.waitForPersistReady({projectId:a.identity.projectId,timeoutMs:12000});
if(!persist.ok || persist.value.notApplicable) throw Error(JSON.stringify(persist));
return {wire:w.value,persist:persist.value};
// save-sch.js
const a=__CLI__.args; const tab=await eda.dmt_EditorControl.openDocument(a.doc); if(!tab || !await eda.dmt_EditorControl.waitForDocumentReady(tab,8000)) throw Error('document not ready');
const stable=await eda.sch_Document.waitForAllDocsConsistent({timeoutMs:8000});
if(!stable.ok) throw Error(JSON.stringify(stable));
const saved=await eda.sch_Document.save();
const result=await eda.sch_SourceDocument.waitForPersistReady({projectId:a.id,timeoutMs:8000});
if(!saved || !result.ok || result.value.notApplicable) throw Error(JSON.stringify({saved,result}));
return {saved,consistent:stable.ok,persist:result.value};
// snap-before.js, snap-after.js
const a=__CLI__.args;
const p=await eda.dmt_Project.getCurrentProjectInfo();
const sch=(await eda.dmt_Schematic.getAllSchematicsInfo()).find(s=>s.name===a.sch);
if(!sch || p.friendlyName!==a.name) throw Error('project mismatch');
const page=sch.page.find(v=>v.name===a.page);
const tab=await eda.dmt_EditorControl.openDocument(page.uuid);
if(!tab || !await eda.dmt_EditorControl.waitForDocumentReady(tab,8000)) throw Error('page unavailable');
if(!(await eda.sch_Document.waitForAllDocsConsistent({timeoutMs:8000})).ok) throw Error('unstable schematic');
const parts=[];
for(const designator of ['R1','R2']){
 const r=await eda.sch_SourcePrimitiveComponent.get({projectId:p.uuid,schematicName:sch.name,pageName:page.name,designator});
 if(!r.ok) throw Error(JSON.stringify(r.error));
 const v=r.value; parts.push({designator,id:v.primitiveId,x:v.x,y:v.y,part:v.properties['Supplier Part'],pins:v.pins});
}
const file=await eda.sch_ManufactureData.getNetlistFile('m0','PADS');
if(!file) throw Error('no netlist');
return {parts,netlist:await file.text()};
// reopen-tree.js, writer-tree.js, verify-tree.js
const ready=await eda.dmt_Project.waitForReady(undefined,10000);
const info=await eda.dmt_Project.getCurrentProjectInfo();
return {ready,id:info?.uuid,name:info?.friendlyName,sch:await eda.dmt_Schematic.getAllSchematicsInfo(),pcb:await eda.dmt_Pcb.getAllPcbsInfo()};
// snap-ready.js, observer-base.js, observer-edit.js, observer-later.js, rollback-read.js, race-reopened.js, race-final.js, offline-read.js
const a=__CLI__.args;
if(!await eda.dmt_Project.waitForReady(a.id,10000)) throw Error('project not ready');
const p=await eda.dmt_Project.getCurrentProjectInfo();
const sch=(await eda.dmt_Schematic.getAllSchematicsInfo()).find(s=>s.name===a.sch);
if(!sch || p.uuid!==a.id) throw Error('project mismatch');
const page=sch.page.find(v=>v.name===a.page);
const tab=await eda.dmt_EditorControl.openDocument(page.uuid);
if(!tab || !await eda.dmt_EditorControl.waitForDocumentReady(tab,8000)) throw Error('page unavailable');
if(!(await eda.sch_Document.waitForAllDocsConsistent({timeoutMs:8000})).ok) throw Error('unstable schematic');
const parts=[];
for(const designator of ['R1','R2']){
 const r=await eda.sch_SourcePrimitiveComponent.get({projectId:p.uuid,schematicName:sch.name,pageName:page.name,designator});
 if(!r.ok) throw Error(JSON.stringify(r.error));
 const v=r.value; parts.push({designator,id:v.primitiveId,x:v.x,y:v.y,part:v.properties['Supplier Part'],pins:v.pins});
}
const file=await eda.sch_ManufactureData.getNetlistFile('m0','PADS');
if(!file) throw Error('no netlist');
return {parts,netlist:await file.text()};
// erc.js
return await eda.sch_Drc.check(true,false,true);
// export-sch.js
const a=__CLI__.args; const out=[];
for(const [file,path] of [[await eda.sch_ManufactureData.getNetlistFile('m0','PADS'),a.net],[await eda.sch_ManufactureData.getBomFile('m0','csv'),a.bom]]){
 if(!file || !file.size || !await eda.sys_FileSystem.saveFileToFileSystem(path,file)) throw Error('export '+path);
 out.push({path,bytes:file.size});
}
return out;
// import-pcb.js
const a=__CLI__.args; const tab=await eda.dmt_EditorControl.openDocument(a.doc); if(!tab || !await eda.dmt_EditorControl.waitForDocumentReady(tab,8000)) throw Error('document not ready');
return {imported:await eda.pcb_Document.importChanges(a.sch,true),stack:await eda.pcb_Layer.getStackup()};
// pcb-parts.js
return (await eda.pcb_PrimitiveComponent.getAll()).map(p=>({ref:p.getState_Designator(),x:p.getState_X(),y:p.getState_Y()}));
// fault-pcb.js
const a=__CLI__.args;
const {corners,via}=a;
const outline=[];
for(let i=0;i<4;i++){
 const line=await eda.pcb_PrimitiveLine.create('',11,...corners[i],...corners[(i+1)%4],4);
 if(!line) throw Error('outline');
 outline.push(line.getState_PrimitiveId());
}
const holes=[];
for(const [net,x,y] of via){
 const hole=await eda.pcb_PrimitiveVia.create(net,x,y,12,24);
 if(!hole) throw Error('via');
 holes.push(hole.getState_PrimitiveId());
}
if(!await eda.pcb_Document.save()) throw Error('PCB save');
return {outline,holes,back:(await eda.pcb_PrimitiveVia.getAll()).map(v=>[v.getState_Net(),v.getState_X(),v.getState_Y(),v.getState_HoleDiameter()])};
// drc.js, drc-vias.js
return await eda.pcb_Drc.checkDetailed({includeGroups:false});
// pcb-fault-read.js
return {lines:(await eda.pcb_PrimitiveLine.getAll()).map(l=>[l.getState_PrimitiveId(),l.getState_Layer()]),vias:(await eda.pcb_PrimitiveVia.getAll()).length, outlines:(await eda.pcb_PrimitivePolyline.getAll()).map(p=>p.getState_Layer())};
// outline.js
const a=__CLI__.args;
const polygon=eda.pcb_MathPolygon.createPolygon(a.rect);
const line=await eda.pcb_PrimitivePolyline.create('',11,polygon,4);
return {id:line?.getState_PrimitiveId(),back:(await eda.pcb_PrimitivePolyline.getAll(undefined,11)).map(p=>p.getState_PrimitiveId())};
// drills.js
for(const [net,x,y] of __CLI__.args.via){
 const v=await eda.pcb_PrimitiveVia.create(net,x,y,12,24);
 if(!v) throw Error('via creation failed');
}
if(!await eda.pcb_Document.save()) throw Error('PCB save');
return (await eda.pcb_PrimitiveVia.getAll()).map(v=>[v.getState_Net(),v.getState_X(),v.getState_Y(),v.getState_HoleDiameter()]);
// export-pcb.js
const a=__CLI__.args; const out=[];
for(const [file,path] of [[await eda.pcb_ManufactureData.getGerberFile('m0',false,'mm'),a.gerber],[await eda.pcb_ManufactureData.getPickAndPlaceFile('m0','csv','mm'),a.pos]]){
 if(!file || !file.size || !await eda.sys_FileSystem.saveFileToFileSystem(path,file)) throw Error('export '+path);
 out.push({path,bytes:file.size});
}
return out;
// canvas-edit.js, canvas-main.js, race-baseline.js, canvas-external.js
if(!await eda.dmt_Project.waitForReady(__CLI__.args.id,10000)) throw Error('wrong project');
const a=__CLI__.args; const tab=await eda.dmt_EditorControl.openDocument(a.doc); if(!tab || !await eda.dmt_EditorControl.waitForDocumentReady(tab,8000)) throw Error('document not ready');
const changed=await eda.sch_PrimitiveComponent.modify(a.part,{y:a.y});
if(!changed || changed.getState_Y()!==a.y) throw Error('canvas did not move R2');
const consistent=await eda.sch_Document.waitForAllDocsConsistent({timeoutMs:8000});
const saved=await eda.sch_Document.save();
const persist=await eda.sch_SourceDocument.waitForPersistReady({projectId:a.id,timeoutMs:8000});
if(!consistent.ok || !saved || !persist.ok || persist.value.notApplicable) throw Error('writer not settled');
return {part:a.part,y:changed.getState_Y(),saved,persist:persist.value};
// writer-tab.js
const tab=await eda.dmt_EditorControl.openDocument(__CLI__.args.doc); return {tab:tab??null,state:await eda.dmt_EditorControl.getDocumentReadyState(__CLI__.args.doc)};
// writer-ready.js
const tab=__CLI__.args.tab;
const active=await eda.dmt_EditorControl.activateDocument(tab);
return {active,ready:await eda.dmt_EditorControl.waitForDocumentReady(tab,3000)};
// writer-edit.js
const a=__CLI__.args;
const ch=await eda.sch_SourcePrimitiveComponent.update(a);
if(!ch.ok) throw Error(JSON.stringify(ch.error));
const read=await eda.sch_SourcePrimitiveComponent.get({projectId:a.projectId,schematicName:a.schematicName,pageName:a.pageName,primitiveId:a.primitiveId});
const persist=await eda.sch_SourceDocument.waitForPersistReady({projectId:a.projectId,timeoutMs:8000});
if(!read.ok || read.value.y!==a.y || !persist.ok || persist.value.notApplicable) throw Error('write unverified');
return {id:read.value.primitiveId,y:read.value.y,persist:persist.value};
// open-save.js
const a=__CLI__.args; if((await eda.dmt_Project.getCurrentProjectInfo()).uuid!==a.id) throw Error('wrong project');
const before=(await eda.sch_PrimitiveComponent.get(a.comp))?.getState_Y();
const saved=await eda.sch_Document.save();
const p=await eda.sch_SourceDocument.waitForPersistReady({projectId:a.id,timeoutMs:8000});
return {before,saved,persist:p,after:(await eda.sch_PrimitiveComponent.get(a.comp))?.getState_Y()};
// race-edit.js
const a=__CLI__.args;
const r2=()=>eda.sch_PrimitiveComponent.get(a.r2).then(v=>v.getState_Y());
const before=await r2();
if(before!==60 || !await eda.sys_FileSystem.saveFileToFileSystem(a.ready,new Blob(['ready']))) throw Error('checkpoint precondition');
const start=Date.now(); let released=false;
for(let n=0;n<80 && Date.now()-start<4000;n++){
 if(await eda.sys_FileSystem.existsPathInFileSystem(a.go)){ released=true; break; }
 await new Promise(r=>eda.sys_Timer.setTimeoutTimer('m0-race',30,r));
}
if(!released) throw Error('timeout before disk restore');
const atEdit=await r2();
const changed=await eda.sch_PrimitiveComponent.modify(a.r1,{x:10});
if(!changed || !await eda.sch_Document.save()) throw Error('save R1');
const persist=await eda.sch_SourceDocument.waitForPersistReady({projectId:a.id,timeoutMs:8000});
return {before,atEdit,after:await r2(),r1x:changed.getState_X(),persist};
// default-netlist.js
const f=await eda.sch_ManufactureData.getNetlistFile(); if(!f) throw Error('missing netlist'); const t=await f.text(); return {name:f.name,bytes:f.size,prefix:t.slice(0,160)};
// independent-before.js, independent-after.js, independent-later.js
const a=__CLI__.args;
if(!await eda.dmt_Project.waitForReady(a.projectId,8000)) throw Error('wrong project');
const r=await eda.sch_SourcePrimitiveComponent.get(a);
if(!r.ok) throw Error(JSON.stringify(r.error));
return {id:r.value.primitiveId,x:r.value.x,y:r.value.y};
```

</details>

<details><summary>独立于编辑器的磁盘核对</summary>

使用 Python 的 `Path.read_bytes()`、`hashlib.sha256` 和 `zipfile.ZipFile.testzip()` 核对导出文件。两张表按 UTF-16 解码再按制表符分列。

```text
m0.asc  243 B  SHA-256 bb7d478c921671dcc3381ee0619174403999333e0868a757ddd5ff14bef65a76
bom.csv  340 B  SHA-256 7b37534a58684f62f832b24ba60b49fc2e11fd49349d9e4c7ad221c7976ccf7b
No.	Quantity	Comment	Designator	Footprint	Value	Manufacturer Part	Manufacturer	Supplier Part	Supplier
1	2	10kΩ	R1,R2	R0603	10kΩ	0603WAF1002T5E	UNI-ROYAL(厚声)	C25804	LCSC
pick-place.csv  1062 B  SHA-256 1bc142e247feeb8e2942826702ff6d482db394a9385b1d4ec12e732d657be28e
Designator	Device	Footprint	Mid X	Mid Y	Ref X	Ref Y	Pad X	Pad Y	Pins	Layer	Rotation	SMD	Comment	Value	Type	Supplier	Datasheet
"R1"	"0603WAF1002T5E"	"R0603"	"1.461mm"	"-5.737mm"	"1.461mm"	"-5.737mm"	"0.708mm"	"-5.737mm"	"2"	"T"	"0"	"Yes"	"10kΩ"	"10kΩ"	"厚膜电阻"	"LCSC"	"https://item.szlcsc.com/datasheet/0603WAF1002T5E/26547.html"
"R2"	"0603WAF1002T5E"	"R0603"	"4.884mm"	"-5.737mm"	"4.884mm"	"-5.737mm"	"4.13mm"	"-5.737mm"	"2"	"T"	"0"	"Yes"	"10kΩ"	"10kΩ"	"厚膜电阻"	"LCSC"	"https://item.szlcsc.com/datasheet/0603WAF1002T5E/26547.html"
gerber.zip  13488 B  SHA-256 f4aba8d9484cb59b273c889e963e55fa6c9f12b2868ce18c54bef0274818bf35
ZIP CRC: OK
Gerber_TopLayer.GTL, Gerber_BottomLayer.GBL, Gerber_TopSilkscreenLayer.GTO, Gerber_BottomSilkscreenLayer.GBO, Gerber_TopSolderMaskLayer.GTS, Gerber_BottomSolderMaskLayer.GBS, Gerber_TopPasteMaskLayer.GTP, Gerber_BoardOutlineLayer.GKO, Gerber_DrillDrawingLayer.GDD, Drill_PTH_Through.DRL, Drill_PTH_Through_Via.DRL, FlyingProbeTesting.json, PCB下单必读.txt
;TYPE=PLATED
;Layer: PTH_Through
;EasyEDA Pro Client v4.1.123, 2026-12-05 03:23:06
;Gerber Generator version 0.3
M48
METRIC,LZ,0000.00000
;Hole size 1 = 0.30480 METRIC
T01C0.30480
%
G05
G90
T01
X-0.0762Y-7.2644
X0.127Y-7.2644
M30
回滚与空闲画布保存：{"file": "D:/LCEDA/projects/Resonance-M0-327c282c5b/sch/Schematic2/p1.esch2", "before": "b16ad6f3a1d910ac4c3177828e22294d94655f11d99bb68599ce6f7df9f64995", "checkpoint": "c0d920b26c0b296c6273725316405b6af6c4418a63f376ff57df33d86d0c52b8", "afterReplace": "c0d920b26c0b296c6273725316405b6af6c4418a63f376ff57df33d86d0c52b8", "replaceMs": 0, "afterSave": "c0d920b26c0b296c6273725316405b6af6c4418a63f376ff57df33d86d0c52b8", "afterSaveMs": 938}
回滚与改图交错：{"before": "71c9393d7d4873fc0aa846d12dbd3515b25d073e5035b32940939e24dc386bed", "checkpoint": "c0d920b26c0b296c6273725316405b6af6c4418a63f376ff57df33d86d0c52b8", "afterReplace": "c0d920b26c0b296c6273725316405b6af6c4418a63f376ff57df33d86d0c52b8", "afterEdit": "1429892dbd92c4b3564f6961c69372db362ad6fa90f9db064fa2c4a151bf1a3f"}
```

</details>


---

## 证据的对象指纹（#357 第 3 步，2026-12-23）

新工具 `jlceda_object_fingerprints`，只给 NextEDA 宿主用（清单里的 `objectFingerprints`，见[插件规范](插件规范.md)第七节和[证据按对象过期](证据按对象过期.md)）：

- **输入**：`{projectRoot, files: [一个 .eprj3], objects: ["part:R5", "net:3V3", ...]}`，`projectRoot` 必须是这次调用运行目录里的 `copy/`。工具对所有客户端可见，`projectRoot` 可能来自模型：不是本机盘上的绝对路径（网络共享、设备名、相对路径、带 `.` 或 `..`）时，在碰文件系统之前就拒绝，因为在 Windows 上光是查一下 `\\server\share` 的路径就会去连那台机器（审查时补，2026-12-23）。只打开宿主放在那里的副本，工程本身、工作副本、带 `..` 的路径都拒绝；没有运行目录也拒绝。
- **读什么**：问到 `net:`、`placement:` 时只做一次普通回读；问到 `part:`、`via:`、`vias:`、`tracks:`、`pour:` 时加读几何（封装、焊盘、过孔网络、走线、铺铜），问到 `part:` 时再读一次 `inspect` 拿原理图属性；问到 `stackup:board` 时跑一遍设计检查，用它读到的叠层。
- **输出**：`{objects: {键: SHA-256}, unknown: {键: 原因}}`。丝印、设计规则暂时都是 `unknown`（3b 再扩）。
- **未验证**：只在模拟 CLI 上跑过；真机上 `inspect` 属性里有没有会自己变化的项，要在 Windows 上确认。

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

- **已验证（离线 + 跨进程 stdio MCP + 本机只读 `doc api`）**：`cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked`（含 `diff::tests`、`process::tests`、`drift::tests`、`export::tests`、`project::tests`、`api_drift.rs` 与 `mcp_server.rs` 真实 `nexteda-eda-jlceda mcp` 子进程全链路）、`nexteda-host plugins plugins` 清单 SHA-256 校验、`node --test plugins/eda-jlceda/tests/single_units.cjs`（6 项模板单测），以及本机 `4.1.123.e61f456f` 实机只读 `current_api_matches_the_reviewed_surface`（41 项签名零漂移，73.35 s）。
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
- 两个新能力域 `pcb_layout`、`ratlines`。`jlceda_apply_pcb` 标 `destructiveHint`，桌面端按「写原生 EDA」弹决策卡（`packages/agent-runtime/src/policy.ts`）。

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
  - `jlceda_apply_schematic` 写入：标 `destructiveHint`，桌面端按「写原生 EDA」弹决策卡（`packages/agent-runtime/src/policy.ts`）；转正卡也把它的语义 Diff 和渲染图带上（`apps/desktop/src/worker/diff-card.ts`）。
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

- 移动已有器件（#375 PR 2，方案见下方）。
- 多部件符号（一个器件分几个单元）还不能放；图上已有的可以读、连线、标不连接、改属性、删除，见下面「画成几个单元的器件」。
- 有多个图页时，官方渲染导出的是 ZIP，带渲染改图未验证。
- 文字标注、总线、网络端口没有做。

### 实现记录：在没有器件的图页上画，不再误报（#375，2026-12-25）

多页工程里往一页空白页画东西，每次都返回 `unknown_outcome`，把原有页上的每一条网络都列成「unexpected」，副本因此报废。真机复现：两页工程（第 1 页 25 个器件，第 2 页空白）的临时副本，`jlceda_plan_schematic` 在 `P2` 放一颗 C14663，结果 `drawable:true`；接着 `jlceda_apply_schematic`，116.6 s 后得到 `unknown_outcome`，`detail` 写 `net +3V3: missing [], unexpected [C2.1 C3.1 …]`，共 14 条网络。

- **根因**：`common.js` 的 `schematic()` 在当前页没有器件时不取网表，直接当没有网络。但网表是整张原理图的，别的页有网络（见 [`PITFALLS/eda.md`](PITFALLS/eda.md)「原理图接口默认只看当前页」）。写前读空白页得到「没有网络」，写后这页有了器件、取到整张网表，比对就把别页的网络都算成这次多出来的。
- **改法**：不管当前页有没有器件都取网表，取不到就报 `missing netlist`。官方接口在空工程上也给网表文件（实测 183 字节，只有文件头，解析为没有网络），所以单页空工程不受影响。
- **测试**：模板测试 `a page without parts has the nets of the other pages`（`tests/single_units.cjs`）；真机测试 `live_mcp_edits_one_page_of_several`（`NEXTEDA_EDA_PROJECT` 指向多页工程，`NEXTEDA_EDA_PAGE` 指定页）。
- **真机**（4.1.128.eafc08c8，隐藏运行，上面那份两页工程的临时副本，经 MCP 子进程）：在 `P2` 放 C99，两脚各接一个新网络，`verified`（127.7 s），语义差异只有 `partsAdded:[C99]` 和两个新网络，`openEnds` 列出这两个单脚网络；源工程逐字节不变。同一工程在 `P1` 上加电容也是 `verified`（120.6 s）。
- **没做**：`jlceda_read_board`、`jlceda_check_design`、`jlceda_export_manufacturing`、`jlceda_render_visuals`、`jlceda_read_ratlines`、`jlceda_apply_pcb` 没有 `page` 参数，多页工程上直接拒绝（`select one schematic page: P1, P2`），不是误报，但用户带来的多页工程还读不了。

### 删除器件、断开引脚与失败撤回（#375，2026-12-27）

原理图工具原来只能加。审图查出「两个 CC 脚共用一颗电阻」这类问题后，没法在原图上改。

#### 调研（4.1.128.eafc08c8，无头会话，临时目录里的两页工程，2026-12-25）

只用官方源数据接口（`SCH_Source*`，画图已经在用），每项在一份新副本上做一次，前后都读画布和网表：

| 调用 | 实测 |
| --- | --- |
| `SCH_SourcePrimitiveWire.removePinWires`（J1 的 CC2 脚） | 删掉引脚上的整个导线对象。对象上还接着别的引脚时会一起断开 |
| `SCH_SourcePrimitiveComponent.update` 改 `x` | 器件移动，**连线不跟着走**，两个脚都从网络上掉下来 |
| `SCH_SourcePrimitiveComponent.remove`（`withWires:true`） | 器件和脚上的导线对象删掉；导线另一头的电源、地符号留在原处悬空 |
| `removeNetFlag`、`SCH_SourcePrimitiveWire.remove` | 可用；画布图元 ID 和源数据 ID 是同一个 |

#### 做法

- `jlceda_plan_schematic` / `jlceda_apply_schematic` 加两个字段：`remove`（位号）、`disconnect`（引脚，如 `J1.B5`）。先删后画，同一次调用里可以删掉 `R2`、再放一个新的 `R2` 接到别的网络。
- 不用 `removePinWires` 和 `withWires`，它们会连累别的引脚。由规划器（`src/schematic/removal.rs`）算：从要断开的引脚沿导线往外走，走到别的引脚、接点或符号为止，只删这一段；整段没有任何引脚要保留时，连同符号一起删。一个导线对象只删掉一部分时，整个对象删掉、把剩下的段原样画回去；若某未删导线对象失去邻接符号带来的网名，则按原几何加网名重画，不叠画额外短线（避免误报短路）。
- 没点名的引脚不掉网：它只靠被删的那段接在某个有名字的网络上时，给它补一个同名网络标签。
- **没有网名的线不能从中间剪**：留下的引脚只靠这根线连着（`$1N…`），剪开就悄悄断成两半。规划直接报出会分开哪几组、什么都不写，并说明怎么做：把它们都写进 `disconnect`，再在 `nets` 里给要留的一个新网名。
- **名字只写在符号上、导线带不了的网络**（如 `Vin`：编辑器会把导线的网名改成大写）同样在规划时拒绝，不等画到一半再撤回。
- **副作用明报**（不在删后悄悄留下）：
  - `warnings`（规划与执行阶段均返回，在所有新增连线结算后生成，避免同次替换误报）：列出删/断后只剩单脚的命名网络（`<pin> is left alone on net <net>`）、断开后未接的保留引脚（`<pin> is left unconnected`）、删掉重放的器件（`<part> is removed and placed anew: the PCB sees a different part`）、以及重画中残留的无名悬空线端点（`dangling wire left at (x, y)`）。
  - `openEnds`（重开回读后统计）：返回 `unconnectedPins`、`singlePinNets`、`danglingWires`（不碰任何引脚的浮空线，或无名线的自由悬空端）。
- **逐项不变量与整张撤回**（PR #574）：写后关窗重开回读（`inspect.js` 增加 `symbols` 列表，并在 `draw.rs::inspect` 校验对象存在），逐项比对所有网络（含无名网）、每个未点名器件的坐标/料号/引脚/旋转/镜像/属性、每个未点名导线和符号以及 PCB 三张表。写到一半失败、编辑器异常退出、重开回读对不上时，先关闭会话、把写前备份的文件放回副本并再次重开确认 `snapshot` / `details` / `symbols` 与写前完全一致，确认后返回 `failed`（`doNotReplay:false`）；仅在无法确认恢复时返回 `unknown_outcome`（`doNotReplay:true`）。只加东西的画图也走同一套撤回。
- **桌面决定卡**（PR #561，`apps/desktop/src/worker/diff-card.ts`）：`describeSemanticDiff` 已用普通话列出删除器件、删除网络、网络断开引脚；新增 `describeSchematicNotes`，将 `jlceda_apply_schematic` 的 `warnings` 与 `openEnds`（单脚网络、悬空线、未接引脚、删掉重放提示）去重后用普通话附在决定卡 `notes` 中。
- 不做：移动已有器件（见下节 PR 2 方案）；两个引脚直接顶在一起、没有导线时断不开，报出来让调用方处理。PCB 不动。

#### 实测与变异对照（2026-12-27，Windows `4.1.128.eafc08c8`）

- **离线与变异对照**：
  - 模板测试（`node --test plugins/eda-jlceda/tests/*.cjs`）：**41/41 通过**（覆盖先删线/网络符号（`removeNetFlag`）/非网络符号与器件（`remove`）并 `persist` 再画、任意删除失败立即中止、`inspect.js` 读回 `symbols`）。
  - 桌面决定卡单测（`apps/desktop/src/worker/diff-card.test.ts`）：**370/370 桌面单测通过**，`biome check` 0 错，3/3 变异对照全部击杀（PR #561）。
  - Rust 规划与撤回测试（`cargo test --locked -p nexteda-eda-jlceda`）：（审查前）**123 项库单测 + 29 项 `mcp_server` 跨进程测试 + `self_test` + `tool_surface` 全过**，覆盖删件清专属线与符号、同位号替换不误报单脚网、L 型 T 接三脚断一脚保两脚、双脚命名线断一脚补标、未删线失符号名重画不误报短路、无名双脚线断后明报未接、悬空线检出与告警、多单元器件全单元删除、直接顶脚拒绝、未点名器件/导线/符号逐项不变，以及三条独立撤回测试（写到一半失败 `partial_draw`、编辑器异常退出 `crash_draw`、重开回读对不上）。
  - 变异对照：撤回 4/4（PR #574）+ 删断规划与告警 10/10 全部击杀（首轮 `M2` 沿线行走提前停步因测试支路只有 1 段漏网，补 L 型两段支路断言后 10/10 全杀）。
  - 静态 API 基线（`api.json` 新增 3 条删除签名）：经真机 `4.1.128.eafc08c8` 核对 `changedSignatures: []`、`degraded: []`。
- **真机用例 5 原地修复**（`live_mcp_fixes_case_5_shared_cc_resistor`，空单页模板只读复制到临时宿主工作副本，源工程逐字节不变，总耗时 `405.15 s`）：
  1. 注入故障（删 `R2`，把 `J1.CC2` 与 `D1.D2-` 并到 `CC1`）：`102.6 s`，`verified`。
  2. 导出并跑 `review.mjs --mode standard --no-ai --no-screenshots`：`26.9 s`，24 条发现，检出 **`R061`**。
  3. 原地修复规划（`disconnect: ["J1.B5", "D1.5"]` + 放 `R2` + 接 `CC2`/`GND`）：`34.6 s`，`drawable: true`；执行：`78.6 s`，`verified`，`warnings: []`，`openEnds` 全空。
  4. 写后回读：网表与 `testcases/01-mcu-sht40-board/schematic.json` 逐项一致，未动的 **24 颗器件**与 **11 条网络**逐项完全不变；`semanticDiff` 仅含 `partsAdded: ["R2"]`、`schematicNetsAdded: ["CC2"]`、`schematicNetsModified`（`CC1` 去 `D1.5`/`J1.B5`，`GND` 加 `R2.2`）。
  5. 再导出并跑 `review.mjs`：`25.2 s`，23 条发现，**`R061` = 0、`R048` = 0**。
  6. 追加删除与断开（`remove: ["R2"]`、`disconnect: ["D1.5"]`）：`78.5 s`，`verified`，`warnings` 返回 `["J1.B5 is left alone on net CC2", "D1.5 is left unconnected"]`，`openEnds` 返回 `singlePinNets: {"CC2": ["J1.B5"]}`、`unconnectedPins: ["D1.5 (D2-)"]`、`danglingWires: []`。

**没有在真机上验过的**：用例 5 里每个引脚都是自己的网标短线，删的都是整个导线对象。引脚之间直接用线连着、只剪掉一段再把剩下的画回去、T 形接点、线中间的引脚、带电源符号的网络、网络端口，只在测试自带的模拟里过了。画回去对不上时会整张撤回，不会留下半张图。

### 方案：移动已有器件（#375 PR 2，待用户确认）

#### 调研依据

2026-12-25 在 Windows `4.1.128.eafc08c8` 无头会话实测：`SCH_SourcePrimitiveComponent.update` 修改 `x`/`y` 后，器件移动成功，但**连着的导线留在原地不跟着走**，器件引脚全部从原网络脱开（见上节调研表及 #95）。

#### 核心问题：连着的线怎么处理

移动一个已有器件时，它引脚上连的线分两种：
1. **专属短线**（只连该引脚的网标短线，或只连该引脚与一个电源/地符号的短线，占 `jlceda_apply_schematic` 所画原理图绝大多数连接）；
2. **共享直连线**（直接与别的引脚或接点相连的导线）。

对比三种策略：

| 策略 | 做法 | 适用场景与风险 |
| --- | --- | --- |
| **拒绝（`reject`）** | 器件任一引脚连着线就拒绝移动 | 最保守，但不易用于调整已连好线的原理图版面 |
| **断开（`disconnect`）** | 复用 `Removal::plan` 剪掉所有连在该器件引脚上的支路（保住共享线上的其它引脚、留单脚网/未接脚告警），再移动器件 | 适合「挪走后重新连线」；若作为默认会导致模型无意间断网 |
| **跟随（`follow`，建议默认）** | 专属网标短线与专属电源/地符号随引脚一起删旧重画到新坐标（过全套 `check_wires` 防短路/防穿件）；若器件存在**共享直连线**，拒绝并明确列出涉及引脚与导线，要求调用方显式传 `wires: "disconnect"` 或另行重画直连线 | 零意外断网，覆盖 95% 网标/电源符号画法，且不做脆弱的自动绕线 |

#### 建议接口与边界

- 在 `jlceda_plan_schematic` / `jlceda_apply_schematic` 新增 `move` 数组：
  `{ designator, x, y, rotation?, mirror?, wires?: "follow" | "disconnect" | "reject" }`（默认 `wires: "follow"`；未传 `rotation`/`mirror` 时保留原姿态）。
- **执行顺序**：`remove` / `disconnect` → `move`（先删旧专属短线或断开支路 → `SCH_SourcePrimitiveComponent.update` 更新坐标与姿态 → 按新引脚坐标重画专属短线/符号）→ `parts` → `nets` / `wires` → `noConnect` → `properties`。
- **写前校验**：新坐标在 5 格点、旋转为 `0|90|180|270`、新外框与引脚不与任何其它器件重叠、重画的专属短线/符号不短路不穿件；多单元器件首版拒绝或要求按 `subPart` 指定单元（待确认）。
- **回读与撤回**：`differences()` 校验被移器件的 `x`/`y`/`rotation`/`mirror` 与每个引脚新坐标、所有未点名器件/导线/符号/网络与 PCB 不变；不符或失败沿用 PR 1 整张撤回。`diff-card.ts` 复用 `partsModified`（`x`/`y` 变化）并视需要补充旋转/镜像说明。
- **验收标准**：单测覆盖三种 `wires` 模式、碰撞/短路拒绝、未动元素不变与撤回；真机在临时工程副本移动已连网器件（`follow` 保网 + `disconnect` 断网并告警），原工程零修改；挂 `contract` 与 `review:claude`。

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
- 语义差异里第二半的变化写成 `LM358AWPT.2 x` 这样的字段；`part:` 指纹把每一半的子部件名、引脚和属性都算进去，位置不算。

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
