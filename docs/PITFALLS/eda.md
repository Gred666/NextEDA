# 嘉立创 CLI

每一条末尾写「守它的测试」，没有的写「没有测试守」和原因；`docs/PITFALLS/check.mjs` 在 CI 里核对。

v0（#219 之前）的 IR、适配器端口、签核快照相关条目已删：那些代码不在了。原文在 tag `archive/v0-legacy` 的 [docs/PITFALLS/eda.md](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/PITFALLS/eda.md)。

## 快照一致不能证明引用有效

#205 只在内存副本去掉 R1 第 2 脚，两份网表仍同时写着 R1.2。直接读取和反序列化几种局部类型都能准确复述网表，但不能据此确认连接。核对所需脚是否唯一存在；若芯片有多单元或共享脚，不能套用双电阻的简化条件。反过来，未核的转角不能阻止查看同次采集的独立网表。[三路对照（v0 存档）](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/工程数据模型IR.md#调研查两次再比快照够不够)

以下现象实测于 Windows 国内版 4.1.123.e61f456f。命令、耗时和完整返回见 [v0 的适配器调研](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md)。

| 现象 | 复现证据 | 处理 |
| --- | --- | --- |
| 能打开会话，立即查询却没有图页 | `reopen` 返回 sessionId 后，`snap-after` 取列表失败。另一次刚重开时 `waitForReady` 返回 false，稍后成功。友好名还变了大小写。 | 按返回的会话和工程 UUID 对账，给工程树和图页分别设有界等待。 |
| 原理图选择不存在的 ID 也可能返回成功 | #32 对不存在的 ID 调用 `SCH_SelectControl.doSelectPrimitives` 返回 true，实际选中列表为空。 | 读选中列表核对图元 ID，再确认缩放视口。 |
| 一开始是空列表，随后有两块板 | `project-info` 读到空列表，显式建板后 `board` 返回 Board2，列表含 Board1、Board2。 | 用创建动作返回的板名检查原理图、PCB 的归属，避免拿第一项。 |
| 检查执行成功，板仍有 7 条违规 | `drc-vias` 的进程退出码为 0、外层 ok 为 true、failedItems 为 0，state 为 failed，violations 有 7 条。 | 解析业务结果并保留明细。 |
| 编辑器保存后可能把清单文件名转为小写 | #43 夹具重开后，Windows 读到小写 `.eprj3` 主名，父目录仍保留原大小写。 | 让文件系统解析目录同名的清单路径，确认与源清单相同后才复制。 |
| 已完成落盘，别的窗口还读到旧值 | 画布保存 R2.y=20 后，独立观察窗口第一次仍读到 0，之后才读到 20。 | 检查源文件哈希和快照版本，发生变化时停止基于旧快照的写入。 |
| 磁盘已回滚，画布保存覆盖了它 | `race-edit` 只修改 R1.x；关闭重开后，应该恢复的 R2.y 竟从 0 回到了 60。 | 不往回放：改动只在插件自己的一份副本上做，回读对不上就不交，工作副本没动过。 |
| 导出格式不同于按扩展名推测的结果 | 默认网表为 .enet；两份 CSV 都以 FF FE 开头，列间是制表符。 | 固定网表类型；解析 BOM 和坐标时检查编码、分隔符、单位与行内容。 |
| 只读打开也会改写原工程清单 | 官方 4 层样例的 `prompt-badge-4layer.eprj3`，`open --headless true` 后换行从 CRLF 变 LF，`2633 B` 变 `2538 B`（来自 [#233 调研](../原理图审查规则包.md#23-实测)）。 | 只在宿主隔离副本上打开，不对用户原始工程开会话，哪怕只读。 |
| 第三方工具直接按 UTF-8 解析 BOM 会静默跳过比对 | 上游审图引擎原来的 `decodeText` 不识别 UTF-16LE，BOM 的位号列找不到，R026 记为跳过而不是报错；仓库里的版本已打补丁。 | 读取导出文件前先按 BOM 魔数判断编码，缺列时报错而不是跳过。 |
| 按不存在的板名 fork，会在创建副本后才发现目标无效 | 实机用例 `isolated_project` 在 `target` 动作收到 `select a unique board`。 | 确认副本窗口关闭后清理本次新建的目录。离线测试还覆盖复制中途源变动。 |
| 批次中途报错时，先前的写入仍可能落盘 | `partial_batch_is_reconciled_and_not_replayed` 在第二次放置 R1 时失败，重开只读回第一颗 C25804，日志仅有一次编辑调用。 | 报错的那份副本整份不要，不拿它接着改。 |
| 导出结果需要与新版读回字段一致 | #43 将立创料号统一为 `supplier_part`，迁移 #18 时，BOM 的 `Supplier Part` 列也要与这一字段比较。 | 复用已序列化的动作参数和夹具清理路径，再核对四份落盘文件。 |
| 同一侧两次导出的网表可以一致，另一侧却多连一脚 | #148 移动原理图 R1 后，`design.asc` 只有 R2.1，PCB 仍连 R1.2、R2.1，旧逻辑仍写了 `exportVerified`。 | [同次对照两端](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#导出前的原理图和-pcb-对照148)，检查引用唯一存在。导出动作自检不代替独立的制造文件核验。 |
| 只测少孔会漏掉钻孔数量检查失效 | 少孔还会触发逐个过孔的匹配失败。#18 用保留原孔、额外多出一个孔的 ZIP 捕捉数量检查失效。 | 对数量与坐标分别构造坏文件，断言对应的拒绝原因。 |
| DSN 导出有业务前置条件和独立的引脚别名 | #59 的双电阻夹具无板框时返回 `undefined`。加入闭合板框后导出成功，关闭重开两份文件哈希相等。两个 DSN 引脚别名与 PCB 焊盘图元 ID 字符串不同。 | 检查导出返回的实际文件，按共同原点、焊盘坐标和精度核对网络。 [DSN 实测](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#59-pcb-写入实测) |

`jlceda_apply_changes` 的连线只根据两端引脚坐标生成直线或一个直角（`edit.js`），多器件时可能穿过其他符号或非本网引脚。画原理图用 `jlceda_apply_schematic`，它在写之前检查短路和穿过。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `check.js returns board-wide violations without a position and refuses an incomplete DRC`（表里「检查执行成功，板仍有 7 条违规」）

守它的测试：`plugins/eda-jlceda/src/project.rs` 的 `a_change_under_a_read_is_noticed`；`plugins/eda-jlceda/tests/reading.rs` 的 `an_editor_that_writes_while_it_is_read_is_noticed`（「别的窗口还读到旧值」：源文件变了就停）

守它的测试：`plugins/eda-jlceda/tests/editing.rs` 的 `a_layout_is_kept_when_the_board_reads_as_asked_and_is_no_worse_if_that_matters`（「磁盘已回滚，画布保存覆盖了它」）

守它的测试：`plugins/mfg-check/tests/parsers.test.mjs` 的 `Table parser decodes UTF-16LE TSV, UTF-8 CSV, GB18030 CSV, and PADS netlist`（「导出格式不同于按扩展名推测」）

守它的测试：`crates/host/tests/workcopy_stdio.rs` 的 `a_plugin_changes_the_work_copy_only_when_its_call_went_well_and_says_what`（「只读打开也会改写原工程清单」：插件拿到的是抄出来的一份）

守它的测试：`plugins/review-schematic/tests/rules.test.mjs` 的 `BOM: a UTF-16LE tab-separated export is parsed instead of silently skipping the BOM check`（「按 UTF-8 解析 BOM」）

守它的测试：`plugins/eda-jlceda/tests/editing.rs` 的 `a_change_is_kept_once_it_is_read_back`（「批次中途报错」）

守它的测试：`plugins/eda-jlceda/src/actions.rs` 的 `place_template_receives_supplier_part`；`plugins/eda-jlceda/src/export.rs` 的 `reject_incorrect_bom_quantity_and_supplier`（「导出结果需要与新版读回字段一致」）

守它的测试：`plugins/eda-jlceda/src/export.rs` 的 `export_checks_both_sides_of_each_connection`（「另一侧却多连一脚」）

守它的测试：`plugins/eda-jlceda/src/export.rs` 的 `reject_incorrect_gerber_drills_and_missing_top_copper`（「只测少孔」）

没有测试守：其余几行（刚开会话查不到图页、选不存在的 ID、空板列表、清单文件名变小写、按不存在的板名 fork、DSN 导出）是编辑器自己的行为，要装着嘉立创 EDA 的机器才验得了。

## 放件的输入和执行参数

#145：`Change::Place` 接 `PartIdentity`，不能用 `C` 前缀猜测 MPN 或别家料号属于哪家供应商。v1 只验证一个明确的供应商编号。整批先校验，再按实际模板参数计字节；不能按包含中性料号的日志计预算，也不能静默删掉无法复核的约束。[实测与边界](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#中性料号到模板的映射)

守它的测试：`plugins/eda-jlceda/src/actions.rs` 的 `unsupported_identity_rejects_the_whole_batch_before_dispatch`；`plugins/eda-jlceda/src/actions.rs` 的 `the_code_file_cap_counts_the_bytes_of_the_whole_file`

## CLI 升级差异

#77：`doc api` 有枚举值是数字，也有字符串。签名不能解成 `Map<String, String>`，也不能把文案改动或隐藏类报告成签名破坏或方法删除。只看 `catalogOnly:true` 的报告无法断言方法没变。[实测与复现](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#cli-升级时的静态接口差异)

守它的测试：`plugins/eda-jlceda/src/drift.rs` 的 `distinguish_hidden_class_method_list_and_signature_changes`

## 查静态接口与按域拒绝

#232，Windows `4.1.128.eafc08c8` 实测：

- 查询失败不是「没有这个方法」。按失败报，保留官方错误码，下次从没比完的地方接着比；当成空答案，会把好好的工具停掉。
- 连接检查里的 `mode query` 会拉起常驻编辑器服务（`--owner` 和它的子进程），用完不会自己退出；单独跑 `doctor` 不会拉起。测试机要恢复原状，先用 `session list` 确认没有用户窗口，再用官方 `lceda-pro stop` 停掉。
- 所以清单要写 `leavesRunning`。没写时宿主在调用结束时把服务一起结束：每次调用都要重新拉起，用户在这个服务上开着的窗口也可能跟着没了（窗口这一条是推断）。

守它的测试：`plugins/eda-jlceda/tests/connecting.rs` 的 `a_comparison_that_fails_is_not_called_drift_and_goes_on_from_there`（查询失败）

守它的测试：`plugins/eda-jlceda/tests/connecting.rs` 的 `a_changed_method_turns_off_only_what_calls_it_and_before_a_project_is_opened`（按域拒绝）

守它的测试：`crates/run/tests/run.rs` 的 `what_a_program_is_known_to_leave_running_goes_on`；`crates/host/tests/jlceda_stdio.rs` 的 `an_edit_goes_through_the_host_into_the_work_copy_alone`（假的命令行也留一个服务）

没有测试守：真的编辑器服务不自己退出，要装着嘉立创 EDA 的机器；`node scripts/live-jlceda.mjs` 最后一步会看它还在不在。

## 工程编号跟着文件夹走（2027-01-01）

Windows `4.1.148.7025a4ca` 实测：文件夹工程的 `projectId` 就是这个文件夹的完整路径（反斜杠）的 SHA-256，三个不同位置的副本都对得上。宿主每次调用都把工作副本抄到一个新位置，所以同一份没改过的工程，每次的 `projectId` 都不一样。

- 它只能在同一次调用里用来认工程，不能拿来比两次调用，也不能算进要比对的摘要。`jlceda_read_board` 的 `digest` 原来算进去了，工程没动也会变；测试用的假命令行给的是固定编号，所以没测出来。
- 图页、原理图、PCB 的编号写在工程文件里，换位置不变。

守它的测试：`plugins/eda-jlceda/src/observation.rs` 的 `a_digest_is_of_documents_revision_build_and_content_wherever_the_folder_is`

## 刚开的会话还不知道谁登录了（2027-01-01）

Windows `4.1.148.7025a4ca` 半离线实测。命令行开的隐藏会话，能跑脚本以后 0.5–0.9 秒才载入登录的用户。在那之前 `getUserInfo()` 是空的 `{}`，打开工程报 `EXECUTION_ERROR`「尚未登录，请登录后再试」，和真没登录时一字不差；`lceda-pro auth status` 这时也说已登录。按编号查料、读符号不受影响。

- `target.js` 打开工程前先等 `getUserInfo()` 有 `uuid`，最多 5 秒；等不到就让编辑器自己说。真没登录时，报的话由 `process.rs` 换成「请打开嘉立创EDA 登录」。
- 手工试的时候中间多问一句 `auth status`，就正好拖过去了，每次都成功，看起来像偶发。要在出错的那一刻记下会话开了多久、`getUserInfo()` 是什么，才看得出来。
- 关掉嘉立创的窗口以后，`auth status` 回到 `logged_out`（2027-01-01 见过一次）。跑真机测试时开着它。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `target.js waits until the session knows who is signed in, and takes only the version it was told`；`plugins/eda-jlceda/src/process.rs` 的 `an_editor_without_an_account_says_what_to_do`

## 没有外框的符号，引脚几何是空的（2027-01-01）

Windows `4.1.148.7025a4ca` 实测：`SCH_SourcePin.getGeometry` 对 `C45783`（22 µF 电容）、`C2286`（LED）回 `ok`，列表却是空的，等多久都一样。接口说明里有一句「符号缺少本体包围盒时返回空列表」，这两个符号只画了线条。用例 1 在 4.1.128 上画成过，所以是新版才这样。板上只要有这种料，读板、放件、画图全都停下。

- 用例 1 的 16 种料各放 8 个方向对过：`SCH_SourcePrimitiveComponent.get` 里的引脚位置和 `getGeometry` 一处不差，这两种料也有。`LIB_Symbol.getGeometry` 对这两个符号给得出外框和朝向，按器件的旋转、镜像换算后，和 `getGeometry` 给别的料的一致（只差小数尾差）。`common.js` 在空列表时这样补。
- 不用画布的 `getPrimitivesBBox` 代替外框：它多出半条线宽，`C318884` 的还上下颠倒。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `a part whose symbol has no outline still has its pins`

## 器件之间太近也算违规，报在同一个角上（2027-01-01）

Windows `4.1.148.7025a4ca` 实测：`checkDetailed` 会报 `otherClearance`（器件到器件 0.1 mm），量的是器件外框，不是焊盘。用例 1 原来的摆放有三对外框叠着 2 到 15 mil，2026-12-23 跑通时没报，这一版报了三条。已把 SW1、R4、C5 各挪 10 到 20 mil。

- 两边的类型都只写 `Device`。U1 和 R4、U1 和 C5 这两条连位置都一样，都在 U1 外框的左上角。只按类型和位置认，修好一条又碰出另一条，会被当成还是原来那条。所以 `newViolations` 写器件名（`part U1`），比对也按是哪两个器件，挪到哪都算同一对。

守它的测试：`plugins/eda-jlceda/src/layout.rs` 的 `parts_too_close_are_named_and_told_apart`

## 会话开着时别动工作副本目录

#232，Windows `4.1.128.eafc08c8` 实测，用官方 4 层参考板的临时副本：

- `open` 打开的文件夹工程和编辑器双向同步（官方 `help` 原文：磁盘改动自动重载，编辑器保存自动落盘）。会话开着时删掉工程目录，删除本身成功，约 2 s 后原目录路径上会出现一个 389,120 B 的 SQLite 文件，`close` 或 `abort` 都一样；编辑器服务一直占着它，删不掉（`WinError 32`），直到服务停掉。插件用的副本在调用结束时就删，所以会话不能留到调用之后，每次都要关掉再回答。
- 会话开着时，工程目录不能重命名（拒绝访问），里面的文件可以；关掉会话后这个限制还会持续一阵，换开别的工程后才解除。不要靠重命名来回收工作副本。
- 每起一次 `lceda-pro`（`session list`、`doctor`、`invoke` 等）本身要 0.9–1.4 s。一次 `jlceda_read_board` 有十几次，互不相干的几问要一起问。
- 插件中途被停掉会留下会话。开会话时在数据文件夹里记下编号，下一次调用先关掉遗留的；关之前核对编辑器仍说这个会话是命令行开的、开的是同一个地方，不是就不动，可能是用户的。

[实测](../嘉立创CLI适配器.md#编辑器会话的几个实测2026-12-17-与-12-2541128eafc08c8-半离线294-器件的参考板)

守它的测试：`plugins/eda-jlceda/tests/connecting.rs` 的 `a_call_that_reads_uses_one_session_and_an_edit_has_its_own`；`plugins/eda-jlceda/tests/connecting.rs` 的 `a_session_left_open_is_closed_by_a_later_call_if_it_is_ours`

没有测试守：删目录后冒出 SQLite 文件、目录改不了名，要装着嘉立创 EDA 的机器。

## PCB 封装摆放

同一颗 R0603 在修改返回、画布回读和贴片表中的角度分别可能为 `37.5`、`37.50000000000001` 和 `37.5`。夹具单独换面时，贴片表 `Layer` 由 `T` 变 `B`，角度和锚点一致。应以文档和落盘样本核对单位、正反面与数值精度，关窗重开后再次回读。PADS 的 `*END*` 后还能跟说明文字，按标记解析。 [#59 实测](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#59-的封装摆放与贴片坐标)

守它的测试：`plugins/eda-jlceda/src/export.rs` 的 `a_part_angle_matches_whole_turns_apart_and_nothing_else`（只守角度；PADS 的 `*END*` 后的说明文字没有专门的测试）

## 诊断原理图和 PCB 不一致

#202 在独占夹具仅把原理图 R1 改为 R3，重开后原理图图元 ID、导线、PCB 放置都没变，两份网表却指向不同的位号。只看一侧的读回不知道是哪两个脚；只看两张表也不能断言是谁改了哪一边。比较同一次受检读取的两端。缺表不是空表。不要为补解释而另开一次读取拼到旧证据里。[真机对照](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#202-位号不一致时怎么查)

守它的测试：`plugins/eda-jlceda/tests/reading.rs` 的 `snapshots_are_compared_only_when_they_are_whole`；`plugins/eda-jlceda/src/export.rs` 的 `export_checks_both_sides_of_each_connection`

## 工程符号和来源库不能混用

#145：画布实例给出的 16 位符号 ID 属于工程副本，旁边的 `libraryUuid` 却是来源库。要查本工程，用 `lib_Symbol.get(id, "project")` 和同库 `getGeometry`，不要改查当下目录。C25804 实测单单元符号的 `subPartNames` 是单项数组，不是空数组；必须再和实例与引脚相互核对。[实测和反例](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#单单元符号的工程库证据)

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `a project library exception is not an empty result or an invitation to query another library`

## CLI 失败和本地错误链

#77：`EXECUTION_ERROR` 在第二次放 R1 时出现，重开已有第一颗，不能按退出码 1 判定整批未写。`invoke` 的 `REQUEST_TIMEOUT` 也只是调用方不再等。不要用 `bail!("{error:#} …")` 拼两处失败，它会丢掉原错误的类型；给原错误加 `context`。[验证](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#cli-错误和副作用)

守它的测试：`plugins/eda-jlceda/src/process.rs` 的 `reject_by_operation_not_by_exit_status_or_error_text`

## PCB 走线与通孔

#59 实测发现，通孔的盲埋孔规则名在 `create` 返回 `null`，`getAll` 和独立重开返回空字符串。线段端点回读有浮点尾差。探针对照 ID、网络、图层、锁定和尺寸，并以 `1e-9 mil` 容差对比创建与回读坐标。窄线违规同时出现 `ok:true`、`failedItems:0` 与 `state:"failed"`，适配时应保留 `state` 和带坐标的 `violations`。见 [#59 原生走线实测](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#59-原生走线通孔与线宽-drc)。

没有测试守：通孔规则名、浮点尾差和 DRC 信封都是编辑器的返回，这里记的是当时的探针，要装着嘉立创 EDA 的机器。

## 方法存在不代表可用

#77：国内版 4.1.123 的 `virtualOpenProject` 是函数；给它有效的半离线临时工程路径仍抛 `SYS_ApiError / UNSUPPORTED`，并不返回声明里的 `NOT_IMPLEMENTED`。别拿捕获异常后的 CLI 成功信封去授予「已核」。[反例和复跑](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#虚拟打开工程的实机反例)

没有测试守：要装着嘉立创 EDA 的机器。

## 图元标识和连接独立核验

嘉立创EDA 4.1.123 中移动原理图符号后，符号、引脚和导线的 ID 都保留，原连接却断开。写后须回读网络的引脚成员。`getState_Pads()` 返回的焊盘 ID 在不同封装下可重复，映射时同时保留所属封装 ID。[实测](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#95-编辑后的图元-id)

守它的测试：`plugins/eda-jlceda/tests/editing.rs` 的 `a_schematic_is_planned_without_writing_and_drawn_once_with_readback`（写后回读核网络成员）

## 单元号不是子部件名称后缀

#145：C25804 的 Source 读出 `subPartName=0603WAF1002T5E.1`，这个库名称不等于引脚单元号，尤其不能区分共享引脚。只有同一次读回有该位号的工程符号证据才填 1；缺任一实例的证据仍保留单元字段缺口。不要从 PADS 端点字符串按点拆位号，先用实际引脚建立无歧义的对照表。[实测与覆盖边界](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#单图页读回转-ir)

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `do not infer unit 1 from a suffix or an incomplete or conflicting record`

## 端口写入错误和能力来源

#77：4.1.123 的 `doc api` 裸调只列类型。`virtualOpenProject` 搜不到，精查却说明是隐藏的 alpha；`PCB_Document.importChanges` 在 0.4.33 的类型声明比本机帮助少一个 `force`。两侧分开存，查询失败不能报成接口删除，声明更不能冒充行为实测。[复现](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/嘉立创CLI适配器.md#调研-1)

写入超时、回答断了，说不准写进去没有。改动只在插件自己的一份副本上，说不准就整份不要，按没改报。

守它的测试：`plugins/eda-jlceda/src/process.rs` 的 `an_answer_that_is_late_short_or_missing_is_an_error`；`plugins/eda-jlceda/tests/editing.rs` 的 `a_change_is_kept_once_it_is_read_back`

## 只读打开也可能改写工程文件

#232：嘉立创无头打开文件夹工程、只跑读脚本再关闭，`.eprj3` 的换行是 CRLF 时会被改写成 LF（2,633 B → 2,538 B）；原样 LF 的副本不变。所以读、检查、导出、渲染也只能在副本上做：宿主给插件的本来就是抄出来的一份，读完不交。别拿「只读」当理由直接打开用户 `hardware/` 里的工程，真机测试也一样。

守它的测试：`crates/host/tests/workcopy_stdio.rs` 的 `a_plugin_changes_the_work_copy_only_when_its_call_went_well_and_says_what`

## 模板参数走代码文件，不走命令行

#232：模板参数走 `invoke --args` 会被 Windows 约 32 KB 的命令行上限挡住，起进程时报 `ENAMETOOLONG`，没有 JSON 包络。改为写进代码文件后，CLI 对代码文件还有 1 MiB 上限（`CODE_TOO_LARGE`）。这类 CLI 一定会拒的条件自己先查掉，报清楚是哪一条。参数用 `JSON.parse` 解析字符串字面量，不要拼成对象字面量，否则 `__proto__` 键会改原型。

守它的测试：`plugins/eda-jlceda/src/actions.rs` 的 `invalid_and_unsupported_batches_are_rejected_before_dispatch`；`plugins/eda-jlceda/src/actions.rs` 的 `arguments_ride_in_the_code_file_as_ascii_json_text`

## 官方推荐的批量选型接口在 4.1.128 上坏了

#232：`LIB_Device.batchSearchDevices` 的官方说明推荐给 CLI 做自动选型，但在 4.1.128.eafc08c8 半离线下怎么调都报 `INTERNAL_ERROR`（`"result.lists" is not an array`）。用 `LIB_Device.search` 按词查（一页 100 条约 0.3 s）：型号没出现就往后翻，最多 3 页；带空格的关键词只读一页。`search` 是模糊搜索：会混进社区伪编号（`C99` 开头、9 位以上数字）和前缀相近的料号，也没有库存和价格。不能把第一条结果当成选定的器件；工具只给候选和「完全相同」标记，选定前要核对手册。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `search.js looks numbers up and reads a text page by page until the part number shows`；`plugins/eda-jlceda/src/search.rs` 的 `community_numbers_are_marked_and_real_ones_are_not`

## mock CLI 不执行模板，模板读错参数照样全绿（2026-12-17）

#286 变基到 #281 之后，`search.js` 还在读 `__CLI__.args`，Rust 的 mock 测试全部通过：mock 只看代码文件是不是以 `__NEXTEDA_ARGS__` 参数行开头，不跑后面的模板，而 Rust 侧的 `code_file` 总会加上这一行。到真机上参数就是 `undefined`。新模板或改了模板读参数的地方，要在 `single_units.cjs` 里用 Node 真跑一遍模板（传 `__NEXTEDA_ARGS__`、不定义 `__CLI__`）。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `search.js looks numbers up and reads a text page by page until the part number shows`（只守已经写了的模板；新模板要自己加）

## 立创料号和型号的对照不能凭印象写（2026-12-20）

#290 的 `plugins/mfg-check/lib/polarity-baselines.json` 首版 15 条里有 6 条料号对应错了器件（例如 `C2875244` 写成 SHT40，实际是 16 MHz 晶振），却都标了核定日期。封装规则按这张表判断，错一条就会让正确的板子报 P0。往任何表里写立创料号之前，打开立创商城的器件页或用 `jlceda_search_parts` 查一遍型号和封装，`source` 写实际查到的出处。

没有测试守：料号对不对要联网查立创商城。

## 厂方参考值要从厂方自己的工具里取（2026-12-20）

#291 的阻抗插件拿 6 个「嘉立创参考线宽」校准，实际是第三方计算器的结果，配套的介质厚度也和嘉立创现在的叠层页不同；按它反推的 `JLC04161H-7628` 50 Ω 线宽是 11.66 mil，嘉立创自己的计算器给 14.12 mil。凡是写成「厂方值」的数字，都在厂方页面或工具上查一遍，记下查询条件和日期；查不到就写出处，别写成厂方的。

没有测试守：数字是不是厂方的，要去厂方页面查。

## ngspice 的输入网表等于脚本，禁不完，只能放认得的（2026-12-30）

#294 逐条禁 `shell`、`!`、反引号；审了一轮，补 `*ng_script`、`pre_` 前缀、`source`、`.controls`；再审一轮，又有 `.incl` 当 `.include` 用、`echo … > foo` 写出脚本后直接写一行 `foo`、`d_cosim` 载入动态库、把参数名和 `=` 拆到 `+` 续行里，在真 ngspice 上都成了。ngspice 按前缀认语句，不认识的词当脚本文件找，连注释里的 `*#` 都执行，禁止名单总差一条。

现在插件把网表读懂了重新写一份，只含名单里的语句、模型类型和命令，ngspice 拿不到原文。要加进名单的，先看清它会不会起程序、读写文件、载入动态库、连网络。交给别的程序的文件只要能写命令，都这样做。

守它的测试：`plugins/sim-ngspice/tests/offline_tests.rs` 的 `only_commands_that_compute_reach_ngspice`、`only_cards_and_models_that_compute_reach_ngspice`、`what_ngspice_gets_is_written_anew`、`every_file_a_netlist_uses_is_a_copy_of_a_given_one`；`plugins/sim-ngspice/tests/live_ngspice.rs` 的 `live_escapes_work_in_ngspice_and_not_through_the_checks`、`live_what_is_written_anew_still_works`

## 画布的 -90° 就是坐标文件的 270°（2026-12-22）

#232：嘉立创画布把转了 270° 的器件读成 `-90`，官方坐标文件写 `270`；任意角度还带浮点尾数（30° 读成 `29.999999999999996`）。比较角度时先折算整圈再留容差，不要直接比两个数。夹具里只放 0° 的器件发现不了这类问题。

守它的测试：`plugins/eda-jlceda/src/export.rs` 的 `a_part_angle_matches_whole_turns_apart_and_nothing_else`

## 官方 ERC 为空不等于没有漏接（2026-12-22）

#232 PR 4b：4.1.128 无头模式下 `SCH_Drc.check` 能跑，也查得出 `OVERLAPPIN`，但新工程的默认规则对悬空引脚、没编号的 `R?` 都报 0 条。「ERC 零错误」只能说明默认规则里没有错误。漏接要看 `jlceda_apply_schematic` 返回的 `openEnds`，或者拿回读网表和目标网表逐条比。

守它的测试：`plugins/eda-jlceda/tests/editing.rs` 的 `a_schematic_is_planned_without_writing_and_drawn_once_with_readback`（画完报 `openEnds`）

## 两根线端点重合也可能不连通（2026-12-22）

#232 PR 4b：`SCH_SourcePrimitiveWire.add` 每调一次就建一个新的导线对象，对象之间只共用端点并不连通，靠网络名相连；电源、地符号压在引脚上也不连通，中间要隔一段线。接口都返回 `ok:true`，渲染图上看着是连着的，只有回读网表能看出来。相接的几段要一次写进同一个对象，在每个接点处断开。

#365 又实测了一遍（2026-12-24，`4.1.128.eafc08c8`，三份临时工程，回读网表）。编辑器只看导线图元的端点和拐点：

- 引脚、电源符号、端口落在某根线的端点或拐点上才接上；压在一段线的中间不接。
- 几根独立的线在同一点相接时，落在这点上的引脚或符号只接先画的那一根，其余的线不通。
- 十字交叉不通。
- 用画布接口 `SCH_PrimitiveWire.create` 画时没有这些问题（人在界面里手画没有单独测）：编辑器会把碰到的线并成一个图元，在接点处切开；符号直接放在引脚上时，会自动补一根长度为零的线。用 `SCH_SourcePrimitiveWire.add` 时，端点落在另一根线中间（T 形）也会并，两根线端点对端点不并。
- 上面这些「看着连、其实没连」，`sch_Drc.check` 一条都不报。

守它的测试：`plugins/eda-jlceda/src/schematic/tests.rs` 的 `connected_wires_of_a_net_become_one_object_cut_at_every_joint`；`plugins/review-schematic/tests/dangling-names.test.mjs` 的 `wires that only meet or cross are two pieces, so a name on both joins them and one on each does not`

## 网络名里的小写字母会让一个网络变成两个（2026-12-22）

#232 PR 4b：编辑器把导线上的网络名转成大写，电源、地符号上的名字不转。同一个 `vcc_x`，标签得到 `VCC_X`，符号得到 `vcc_x`，两边不连。工具只收不带小写字母的网络名。

守它的测试：`plugins/eda-jlceda/src/schematic/tests.rs` 的 `everything_wrong_is_reported_at_once_and_nothing_is_drawable`

## 用贝塞尔曲线建图元会卡死编辑器（2026-12-22）

#232，`4.1.128.eafc08c8`，半离线无头会话。轮廓里带 `C`（贝塞尔）时，`createPolygon` 正常返回，接着拿它建图元，编辑器就不再响应：

```js
const p = eda.pcb_MathPolygon.createPolygon([1300,300,"C",1300,400,1400,400,1400,300,"L",1300,300]);
await eda.pcb_PrimitiveFill.create(2, p, "GND", 0, 0.2); // 不返回
```

- 复现：打开任意临时工程的 PCB，用 `lceda-pro invoke` 跑上面两行。填充（铜层、丝印层）、禁布区、铺铜、板框折线都一样，6 次都卡到超时；同样的图形换成 `L`、`ARC`、`CARC` 正常。
- 它卡住的是编辑器的主线程，脚本里的 `Promise.race` 超时不会触发，`invoke` 最后报 `REQUEST_TIMEOUT`，写没写进去不知道。
- 工具不能把 `C` 传给编辑器：收到就在写之前拒绝，写明原因，让调用方改用直线和圆弧。读板遇到 `C` 也报错并给出位置，因为它的画法没法拿导出文件核对。

守它的测试：`plugins/eda-jlceda/src/layout.rs` 的 `a_path_is_straight_lines_only_and_a_curve_is_refused_with_the_reason`；`plugins/eda-jlceda/src/geometry.rs` 的 `unexpected_geometry_is_refused_not_guessed`

## 铺好的铜以 10 mil 为单位，其它图元是 1 mil（2026-12-22）

#232：`PCB_PrimitivePoured` 的坐标和线宽要乘 10 才和走线、焊盘对得上，官方说明没有写。读板时核对铺好的铜没有跑到铺铜框外，单位变了会报错。

守它的测试：`plugins/eda-jlceda/src/geometry.rs` 的 `copper_matches_the_exported_layers`

## 封装里画的孔不在 PCB 图元列表里（2026-12-22）

#232：USB-C 座的两个定位孔画在封装的多层填充里，`PCB_PrimitivePad.getAll`、`PCB_PrimitiveFill.getAll` 都没有它们，导出的钻孔文件里却有。只数焊盘和过孔会少孔。要从 `LIB_Footprint.getDocumentSource` 里读，底面器件先镜像再旋转。

守它的测试：`plugins/eda-jlceda/src/geometry.rs` 的 `holes_and_cutouts_match_the_exported_drill_and_outline_files`

## 编辑器自己的撤销会漏掉网络类和铺铜（2026-12-22）

#234，`4.1.128.eafc08c8`：`rollbackCommandGroup` 返回 `true`，但新建的网络类只撤了一半、改过的规则没回来、铺好的铜没了。不调 `save` 直接关窗也不保险，会话开到约 35 s 时没存的改动已经落盘。所以不在原地撤：改动在一份副本上做，不合格就不交。

守它的测试：`plugins/eda-jlceda/tests/editing.rs` 的 `a_layout_is_kept_when_the_board_reads_as_asked_and_is_no_worse_if_that_matters`

## 走线会被切开、吃掉，不能按根数核对（2026-12-22）

#234：同一网络的走线相交、一根的端点落在另一根中间，存盘后都会被切成几段；宽线压着的窄线会消失。拿请求里的走线和回读的走线一根一根比，会误报「没写进去」。要按「这一段有没有被同网络、同层、够宽的走线盖住」来比（`layout.rs` 的 `Segment::held`）。

盖住要算上走线两头的圆头，切剩的碎段还会丢，两种都遇到过（2026-12-23）：

- 30 mil 走线有 15 mil 落在 60 mil 走线的圆头里，存盘后这 15 mil 没了。铜一点没少，按中心线比却报「没写进去」，整次改动被撤。
- 走线在离端点 0.07 mil 的地方被另一根切开，剩下的 0.07 mil 重开后没了。专门画了一排量过：离端点 0.02、0.05、0.07、0.1 mil 切开的，重开后短的那段都没了；0.15 mil 起都留着。所以只在走线方向上容许差 0.1 mil，宽度和横向位置照旧按 0.01 mil 比。

守它的测试：`plugins/eda-jlceda/src/layout.rs` 的 `a_wider_track_may_swallow_a_narrower_one_but_not_the_other_way_round`；`plugins/eda-jlceda/src/layout.rs` 的 `a_track_piece_that_other_copper_holds_may_be_gone`

## 改一条网络类规则等于整套规则重写（2026-12-23）

#234：官方接口没有「加一条规则」，只能把整套规则读出来、加上、再用 `overwriteCurrentRuleConfiguration` 写回去。写回以后规则集改名成「自定义配置」，数值有不到 0.000001 mm 的舍入（孔到孔 0.3 读成 0.2999994），所以比较规则要留容差，也要确认别的规则没变。从原理图更新、改层数都不动规则。

守它的测试：`plugins/eda-jlceda/src/layout.rs` 的 `a_plan_matches_the_board_it_makes_and_no_other`；`plugins/eda-jlceda/tests/layout_templates.cjs` 的 `layout_edit gives a net class rules of its own and leaves the defaults alone`

## PCB 接口把过孔孔径舍入到 0.1 mil（2026-12-23）

#234，`4.1.128.eafc08c8`：官方布线引擎打的过孔是 0.305 mm，`getState_HoleDiameter` 返回 12 mil（0.3048 mm），导出的钻孔文件写 0.305。拿接口读数和钻孔文件比孔径，要留 0.05 mil；坐标没有这个舍入，照旧按文件精度比。

守它的测试：`plugins/eda-jlceda/src/export.rs` 的 `a_via_hole_may_differ_by_the_rounding_of_the_pcb_api_and_no_more`

## `getNetlistFile("board","JLCEDA")` 要先打开原理图页（2026-12-23）

#365：当前页是 PCB 时它返回 `undefined`，不报错。先 `openDocument` 原理图页并等它就绪再调。

没有测试守：要装着嘉立创 EDA 的机器：当前页是 PCB 时才返回 `undefined`。

## 焊盘的「直连」设了会丢，要整块铜就建填充区（2026-12-23）

#234，`4.1.128.eafc08c8`：稳压器的焊片要整块接到铺铜上散热，铺铜默认走十字连接。

- 对已摆好的器件，焊盘的 `setState_HeatWelding({connectionMethod:"Direct-connected"})` 加 `done()` 当场有效，重新铺铜后十字缝也没了；但工程文件里没有写进去，关窗重开再铺一次又变回十字连接。`PCB_PrimitivePad.modify` 一样。
- 设计规则里也有铺铜连接方式（`Copper Zone`），能按网络类指定，没有试：+3V3 改成直连，C2、C3 这些小焊盘也会跟着变，两端散热差太多，不好焊。
- 建一块同网络的填充区（`PCB_PrimitiveFill.create`，直线轮廓）盖住焊盘，保存重开还在，导出的 Gerber 里是整块铜。填充区不会自动避让别的网络，轮廓要自己留够间距。
- 拿几段粗走线叠出来也能散热，但网络类规则的最大线宽会报「Track Error」（`PWR` 是 2.54 mm），圆头还会露在外面。

没有测试守：焊盘直连丢不丢是编辑器的行为，要装着嘉立创 EDA 的机器。

## 写网表会替没编号的器件编号并存盘（2026-12-23）

#365，`4.1.128.eafc08c8`：图上有 `R?`、`?` 这类位号，或器件没有唯一 ID 时，`sch_ManufactureData.getNetlistFile("board","JLCEDA")` 会替它们编号、补 ID，并把原理图存盘。所以只读的检查也会报「working project changed」，再调一次又好了。`ANT`、`R1?` 不会被改。只读的工具要先查位号和 ID，有这样的器件就先说清楚，不去写网表。

守它的测试：`plugins/eda-jlceda/tests/review_template.cjs` 的 `parts the editor would number stop the export before the netlist`

## 一个器件画成几个符号时，位号和唯一 ID 都相同（2026-12-23）

#365：双运放 LM358 的两半都叫 `U4`，唯一 ID 都是 `gge26`，只有子部件名不同（`….1`、`….2`）。拿 ID 判重会误报，按 ID 存引脚会互相覆盖；先按 ID 合并，再看子部件名有没有重复。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `a part drawn as several units is one part, each pin where its own unit is`；`plugins/eda-jlceda/src/review.rs` 的 `units_of_one_part_are_one_part`

## 原理图接口默认只看当前页（2026-12-23）

#365：`sch_PrimitiveComponent.getAll()` 和 `sch_PrimitiveWire.getAll()` 不带参数只给当前页；网表、BOM、`sch_Drc.check` 和 `getSvgFile` 是整张原理图。多页工程的 `getSvgFile` 给的是 ZIP，不是 SVG。

#375：所以不能拿「这页没有器件」推出「没有网络」。在空白页上画之前读到的网络必须是整张原理图的，否则写后比对会把别页的网络都当成这次多出来的。空工程的网表文件也取得到，只有文件头。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `a page without parts has the nets of the other pages`

## 编辑器截图里铺铜是黑的，不等于没有铜（2026-12-24）

#446，`4.1.128.eafc08c8`：工程给网络设了颜色时，`getCurrentRenderedAreaImage` 的画面里，这些网络的走线变成网络的颜色，铺铜不填。用例 1 的 `HEAT_U2`（+3V3）看着是空的，几何回读和 Gerber 里都是实心的。逐层截图做对照前，先在临时副本里把网络颜色清掉（`PCB_Net.setNetColor(net, null)`），不保存。

没有测试守：说的是看编辑器截图时要注意什么。

## 飞针文件里没有不带焊盘的器件（2026-12-24）

#446：Gerber ZIP 里的 `FlyingProbeTesting.json` 只列带焊盘的器件。官方四层板的 `U6`（封装 `JLC-QRCODE-5x5`，印在底面的二维码）不在里面，也不在原理图里。拿它和读板快照对器件时，没有焊盘的器件不算少。

守它的测试：`plugins/eda-jlceda/src/export.rs` 的 `only_a_component_without_pads_may_be_missing_from_the_schematic`

## 多单元符号的引脚接口给的是整个符号的脚（2026-12-24）

双运放 LM358（`C2059153`）的两半各画一个符号，`4.1.128.eafc08c8` 实测：

- `sch_SourcePin.getGeometry({primitiveId})` 对**每一半**都返回全部 8 个脚，另一半的脚按这一半的位置算坐标：第一半里 7 脚和 1 脚坐标完全重合。属于这一半的脚看 `sch_SourcePrimitiveComponent.get` 的 `pins`，或画布的 `getAllPins()`。用错了会把线接到别的脚上。
- `sch_SourcePrimitiveComponent.get({designator})` 报 `DUPLICATE_DESIGNATOR`，要用图元 ID 取。
- 属性每一半各存一份，改一半另一半不变；BOM 的料号取第一半的。`update` 的属性表里带着 `Designator` 会被当成重名拒绝，不带它位号照样保留。
- `sch_SourcePin.setNoConnect` 按图元 ID 和引脚 ID 标，两半都能标。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `a part drawn as several units is one part, each pin where its own unit is`；`plugins/eda-jlceda/src/schematic/tests.rs` 的 `marks_and_properties_reach_every_unit`

## 按编号查料会悄悄漏掉几颗（2026-12-25）

`LIB_Device.getByLcscIds` 返回的条数不超过问的不同编号个数，但一个编号可能有几条记录，多出来的会把别的编号挤掉，不报错。问 `["C15127", "C20917"]` 回来两条都是 `C15127`，原来就会报「`C20917` 不在库里」。只问一个 `C15127`，回来的是一条没有型号的旧记录。多带一批不存在的编号，条数上限就够了；回来的比问的少，才算回全了。

**2026-12-26 实测补录（4.1.128.eafc08c8，无头会话）**：`getByLcscIds` 内部按 **100 个编号**切分请求，每块各自受该块编号数上限截断。一次传 100 个真实编号加 111 个占位编号（共 211 个）时，第 1 块 100 个真实编号实际有 101 条记录（`C15127` 占 2 条），被截成 100 条悄悄丢掉 `C125795`，第 2、3 块全是占位返回 0 条，总条数 100 < 211 反而骗过检查；100 个占位后跟 5 个真实编号（共 105 个）也只回 5 条丢掉 `C20917`。因此 `library.js` 的 `partEntries` 必须分批（每批最多 40 个真实编号，单次 `getByLcscIds` 总长度不超过 100），单批仍满 100 条则折半重查，并且每批只保留本批请求的编号，避免哨兵 `C25744` 跨批重复。统一走 `library.js` 的 `partEntries`，不要直接调这个接口。

守它的测试：`plugins/eda-jlceda/tests/single_units.cjs` 的 `a number is found however many entries the others have`

## 官方 CLI 会改坏大段文字里的个别字（2026-12-25）

`lceda-pro invoke` 传的文字超过 64 KB 时，正好落在 65536 字节分界上的字会变成 U+FFFD（显示成 �），不报错，退出码是 0。两个方向都坏：读回来的回答，和发进去的代码文件（会原样写进图里）。纯 ASCII 不受影响，所以参数由 `code_file`、回答由 `answer.js` 转成 `\uXXXX`，回答里再出现非 ASCII 字符就报错。直接调 CLI 写探测脚本时也要这样做。证据见 `docs/嘉立创CLI适配器.md`「官方 CLI 改坏大段文字」。

守它的测试：`plugins/eda-jlceda/src/session.rs` 的 `an_answer_is_read_whole_or_refused`；`plugins/eda-jlceda/src/actions.rs` 的 `arguments_ride_in_the_code_file_as_ascii_json_text`

## 回答超过 8 MiB 会被整个拒绝（2026-12-25）

`4.1.128.eafc08c8` 实测：`invoke` 的回答按 JSON 文本算超过 8,388,608 字节，就报 `RESULT_TOO_LARGE`，退出码 1，一个字都不给。引号、反斜杠转义后各占 2 字节：838.8 万个 `a` 能回来，419 万个 `a` 加 220 万个 `"` 就被拒了。官方四层参考板渲染出的三个文件共 6.5 MB，base64 后 8.65 MB，原来一次取必然失败。现在 `answer.js` 把超过 400 万字的回答留在编辑器里，`session.rs` 的 `fetch_left` 每次取 400 万字，最后一段取完才删；每段核对长度，拼起来再整份查有没有被改过的字。直接调 CLI 写探测脚本时，大回答也要这样分段。

守它的测试：`plugins/eda-jlceda/tests/reading.rs` 的 `parts_read_by_number_leave_the_library_file_the_selection_check_takes`；`plugins/eda-jlceda/tests/single_units.cjs` 的 `answer.js gives any answer as ASCII text that reads back the same`

## 原理图自带的删线和删件接口会多删或漏删（2026-12-25）

#375，`4.1.128.eafc08c8` 与 `4.1.148.7025a4ca` 实测：

- `SCH_SourcePrimitiveWire.removePinWires` 会删掉引脚所在的整个导线对象；对象上还连着其它引脚时会被一起断开。
- `SCH_SourcePrimitiveComponent.remove({withWires: true})` 同样删掉整个导线对象，且导线另一头的电源、地符号留在原地悬空。
- `SCH_SourcePrimitiveComponent.update` 改坐标移动器件时，连着的导线留在原地不跟着走，引脚全部脱网。
- 2027-01-02 `4.1.148.7025a4ca` 实测网络端口（`netport`，`SCH_PrimitiveComponent.createNetPort`）：画布 `getState_ComponentType()` 为 `"netport"`，`getState_Net()` 与 `getState_Name()` 均返回端口网络名；删除 `netport` 必须走 `SCH_SourcePrimitiveComponent.remove`，调 `removeNetFlag` 会报 `PRIMITIVE_TYPE_MISMATCH`（`目标图元不是网络符号`）。
- 因此不用 `removePinWires` 和 `withWires`：在规划器（`plugins/eda-jlceda/src/schematic/removal.rs`）里逐段算要剪的支路和悬空符号，按图元 ID 删除（`netflag` 用 `removeNetFlag`，其余含 `netport` 用 `remove`），再把剩余线段重画回去，并在结果里列出遗留的单脚网络、未接引脚和悬空线；没有网名的线不能悄悄拆成两半，名字只写在符号上且含小写字母的网络同样在规划时拒绝。
- 符号直接压在引脚上时，靠线才连着：2027-01-02 `4.1.148.7025a4ca` 实测，地符号压在 `R1.2` 上、`R1.2` 到 `R2.1` 有一根线，线一删，符号还在原处，网表里 `GND` 整个没了。所以引脚上的线全没了就要补标签，不能因为符号还压着就当它还连着。
- 不是器件的图元不都是电源、地、端口：`short_symbol`（短接符）和 `block_symbol`（模块）有好几个脚，线删了也不能把它们当悬空符号删掉。同一天实测，短接符有 `1`、`2` 两个脚，两边的线在网表里是同一个网。

守它的测试：`plugins/eda-jlceda/src/schematic/tests.rs` 的 `disconnecting_one_pin_from_a_t_junction_keeps_the_other_two_joined`；`plugins/eda-jlceda/src/schematic/tests.rs` 的 `pins_joined_only_by_an_unnamed_wire_are_not_parted_unasked`；`plugins/eda-jlceda/src/schematic/tests.rs` 的 `a_symbol_on_a_pin_that_stays_goes_with_the_wire_and_a_label_takes_its_place`；`plugins/eda-jlceda/src/schematic/tests.rs` 的 `a_wire_to_a_symbol_that_joins_more_is_not_cut`；`plugins/eda-jlceda/src/schematic/tests.rs` 的 `whatever_is_cut_the_other_pins_keep_their_nets`；`plugins/eda-jlceda/tests/schematic_templates.cjs` 的 `draw deletes wires, netflags, other symbols and parts before adding anything`

## 没有唯一 ID 的器件，一读板就会改文件（2027-01-02）

Windows `4.1.148.7025a4ca` 实测：`SCH_PrimitiveComponent.create` 放的器件，`Unique ID` 是空的。`getNetlistFile` 导出网表时编辑器给它补一个（`gge12`），并存进图页文件。这时 `jlceda_read_board` 报 `working project changed`，不交结果。用脚本造测试工程时，放完就用 `setState_UniqueId` 写上；`SCH_SourcePrimitiveComponent.add` 放的自带。人在界面里放的器件会不会也空着，没有测。

没有测试守：要装着嘉立创 EDA 的机器；`plugins/eda-jlceda/tests/live.rs` 的 `pins_keep_their_nets_when_a_page_drawn_by_hand_is_cut` 造工程时写上了唯一 ID。

## 嘉立创导出 Gerber / Excellon 做本地 DFM 预检的 5 类误报陷阱（#515，2026-12-25）

在用例 1 真实导出（`testcases/01-mcu-sht40-board/fixtures/export/mfg/`，`4.1.128`）上实测 `mfg_dfm_check` 发现：

1. **过孔重复导致焊环全线误报**：`Drill_PTH_Through.DRL` 重复列出了 `Drill_PTH_Through_Via.DRL` 里的全部 58 个过孔（`0.3048 mm` 孔配 `0.6096 mm` 焊盘，径向焊环 `0.1524 mm`）。如果不去重并保留 `via` 类别，它们会被按 PTH 焊环下限（2 层 1 oz `0.18 mm`）误报 58 条错误。
2. **板框线宽不是实际铣刀边缘**：`Gerber_BoardOutlineLayer.GKO` 用 `0.254 mm` 圆形光圈绘制，实际加工路径是中心线。按光圈外缘量铜到板边距离会把 `0.2552 mm` 缩成 `0.128 mm` 触发误报；必须按中心线（`r = 0`）量距。
3. **阻焊桥定义是裸铜焊盘边到边，不是 `.GTS` 开窗间隙**：嘉立创导出的 `.GTS` 默认每边外扩约 `0.05 mm`，把用例 1 原本 `0.1996 mm` 的裸铜焊盘间距压缩成 `0.0978 mm` 开窗间距；按开窗量会误报 1 oz 绿油 `0.10 mm` 阻焊桥失败。
4. **丝印实心圆点与未用光圈**：`Gerber_TopSilkscreenLayer.GTO` 声明了未使用的细光圈 `%ADD15C,0.0895*%`（`GBO` 也有 `%ADD11C,0.1447*%`），且 1 脚圆点用两段 `0.07501 mm` 半圆弧（`r_arc = 0.03759 mm`）拼成外径 `0.1502 mm` 的实心圆；检查丝印线宽时只查实际绘制图元，并将 `r_arc <= w/2 + 0.005` 的整圆弧按外径 `2*r_arc + w` 判限。
5. **USB-C 屏蔽脚镀铜槽孔长宽比与近丝印**：用例 1 四个 USB-C 屏蔽脚镀铜槽孔宽 `0.8 mm`、总长 `1.2 / 1.5 mm`（L/W `1.50 / 1.875 < 2.0`），以及未压焊盘和阻焊开窗但距焊盘 `0.054–0.15 mm` 的丝印，在嘉立创实板生产中常见，应标为 `review`（`unverified`，需人工复核）而不是 `error`。

守它的测试：`plugins/mfg-check/tests/dfm.test.mjs` 的 `DFM-007 outline clearance: centerline distance, V-Cut + thickness, and castellated exclusion`；`plugins/mfg-check/tests/dfm.test.mjs` 的 `DFM-010 solder mask bridge: measures copper pad edge-to-edge (not expanded mask openings) by color & oz`（第 2、3 条）

守它的测试：`plugins/mfg-check/tests/dfm.test.mjs` 的 `DFM-009 silkscreen width: boundary 0.15, thin stroke fails, unused aperture & filled arc dot pass`（第 4 条）

守它的测试：`plugins/mfg-check/tests/dfm.test.mjs` 的 `Real Case 1 JLCEDA board achieves 0 false-positive errors across all 10 DFM rules`（第 1、5 条）

## DFM 预检：跳过的东西要说出来（2026-12-26，#515）

- **「孔被板框切到」不等于城堡孔**。按相交判的话，放歪切到板边的过孔会被当成城堡孔，板边净空和焊环两条都不查。只有焊盘孔、孔心几乎在板边上才算。

  守它的测试：`plugins/mfg-check/tests/dfm.test.mjs` 的 `a hole the board edge cuts off centre is a defect, not a castellation`
- **规则里 `continue` 掉一层，要同时记进 `skippedChecks`**。否则这条规则显示查过了，那一层其实没看。

  守它的测试：`plugins/mfg-check/tests/dfm.test.mjs` 的 `a layer a rule cannot read is listed as not checked by that rule`

## 只改属性时，改前改后的对比是空的（2027-01-01）

**现象**：在真嘉立创上把 R3 的值改成 47kΩ，工具报 `verified`，写进工程的卡上「改了什么」下面却一行字都没有。

**原因**：卡上的话只从器件、网络、过孔的对比里来。属性、不接标记、只画线都不在这份对比里。

**做法**：这几样由 `Plan::beside_nets` 另外列出来。宿主对「报了改动却没说改了什么」的插件也照实写一句，不留空白。工具多了一种能改的东西，就要问一遍：卡上说得出来吗。

守它的测试：`plugins/eda-jlceda/src/schematic/tests.rs` 的 `an_edit_says_what_parts_and_nets_do_not_show`、`plugins/eda-jlceda/src/words.rs` 的 `what_parts_and_nets_do_not_show_is_told_too`、`crates/host/src/workspace/edit.rs` 的 `what_a_plugin_says_is_cut_to_a_card_and_says_so`
