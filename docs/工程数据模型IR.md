# 工程数据模型 IR（#95，D61）

IR 是 EDA 工程在某个适配器、某一刻读出来的**只读投影**，真源永远是 EDA 工程。写入不改 IR：交一组有类型的改动（op），适配器执行后重抽快照，核心对账「预期差异」和「实测差异」。代码在 `crates/nexteda-ir`，只有纯类型和纯函数，不做 IO。[#95 正文与定案](https://github.com/Gred666/NextEDA/issues/95) · [D52 `PartIdentity` 和能力三态](决策记录.md#d52-先只做嘉立创eda-端口按多家设计kicad-是第二家) · [#93 D59](https://github.com/Gred666/NextEDA/issues/93)

## 调研：查两次，再比快照够不够？

[预先登记 #205](https://github.com/Gred666/NextEDA/issues/205)，2026-12-13。只许 R1 的 PCB 锚点向 X 正方向移动 10 mil。每次在同一独占双电阻工程做一步真实编辑，保存、关闭、重开，与**初态加这条要求**比较。检查两个位号的 x、y、层、转角和两份 M0_LINK 成员，另问原理图折线及两锚点水平距离。不比较整板，不靠连续两次重读相同来判断操作正确。

**三路复用同一份证据**。A 调 [#188 固定版本](https://github.com/Gred666/NextEDA/blob/1dce2fb46db641bc5c6d9f2e60a166a456e34fc7/crates/nexteda-eda/src/snapshot.rs) `project_ir` 后只读 IR；B 直接查该次 `Adapter::read()` 的原生字段；C 用 Serde 只取两个网表、导线、放置所需字段。B 不是把文件交给模型，原生读数也不是全部 SDK 数据。三者共用 `nm()`，先分别取整再算距离；独立 Python Decimal 按预定动作和初态复算并核对实际读数，不是独立物理测量。三个入口新增 27、26、44 行（`views.rs` 函数/类型，含内部空行，不含公共答卷、现有投影和工具）。复用现有 Rust 依赖和 Python 标准库，不引入新引擎或协议。

| 累积状态 | X 距离 nm | 与要求相比（B、C） | A 只读 IR |
| --- | ---: | --- | --- |
| 初态 | 3,422,574 | R1 未移动 | 相同 |
| 仅平移 R1 | 3,168,574 | 符合 | 相同 |
| 又平移 R2 +1 mil | 3,193,974 | R2.x 多 25,400 nm | 相同 |
| 又转 R1 37.5° | 3,193,974 | 还多 R1 转角 | 角度约定未核，拒绝 |
| 又移动原理图 R1，未导入 PCB | 3,193,974 | 另有原理图脱网，PCB 未变 | 两网表不同，拒绝 |

最终原理图只剩 R2.1，PCB 仍有 R1.2、R2.1；五次导线均为 `[240,200,280,200]`。A 可列两端成员、距离、放置差异各 3/5，折线 0/5；B、C 各项均 5/5，三路已答部分无错。A 遇空缺回看同次 B 的字段也全对，但不能把补充诊断算作合法 IR。B/C 只比较原生角度数值，不宣称核实了中性正方向。A 的两次拒绝不是错误，也不算定位到具体对象；这些是本版覆盖差异，不是所有 IR 的固有限制。

**合成反例另算。** 逐次去掉 `pcbNets` 或 `placements`，三路均不出完整答卷。把正确移动那次的 R1 第 2 脚从引脚表单独删掉，两份网表仍写着 R1.2。A 查出悬空成员，B/C 答卷和原先完全相同。补一个只查本例两只预期脚号各存在一次的局部检查也能抓住，不能替代任意工程的引用校验。篡改 C 的 R2.x 答卷去掉 25,400 nm，独立评分失败。

**代价和取舍。** Windows，Rust 1.96.0 release；前三个状态紧凑 JSON 各为 A 5,339 B、B 1,310 B、C 284 B（A 包含逐对象证据，C 不是可独立追溯的快照）。对内存读数提取答卷，3 进程 × 3 个共同成功状态，各 9 组每组 1,000 次，先取组中位再取 9 个中位数的中位数，A/B/C 每次 27.291/2.178/2.905 µs；A 为保留原始证据复制输入并做更多校验。五次 `read` CLI 各 7.118–7.423 **秒**，不含建会话。实际先省重复读取，不为微秒数删校验。工程已清理，采集共 280.32 s，未交付。

**建议而非 D61 变更**：同工具问事实先查原生快照。跨次复核需保存预期与基线，不必为此复制全部工程；重复使用或需拒绝坏输入的算法按需加局部约束。跨工具的端点身份、单位和完整性检查是现有 IR 的复用候选，不等于需要全域 IR。本次只证实单页单网的可行性，未测模型自主写程序、第二家 EDA、完整写入对账或长期维护成本。后续用相同模型和权限对照，记录新工具接入时需要重写的代码和人工干预。

**复现**：只在自有临时工程，要求官方 4.1.123.e61f456f、半离线和 C25804。Git Bash 设置 `NEXTEDA_EDA_CLI` 后运行；首个测试会编辑并清理夹具，保留私有采集目录。复算只需最后三行，不另开工程。

```bash
set -euo pipefail
d=$(mktemp -d); e=docs/experiments/ir-trial; t="$d/crates/nexteda-eda/src"
git archive 1dce2fb46db641bc5c6d9f2e60a166a456e34fc7 Cargo.toml Cargo.lock rust-toolchain.toml crates | tar -xf - -C "$d"
mkdir -p "$t/snapshot"; cp "$e"/{capture,views}.rs "$t/snapshot/"
printf '\n#[cfg(test)]\nextern crate self as nexteda_eda;\n#[cfg(test)]\n#[path = "../tests/support/mod.rs"]\nmod native_fixture;\n' >> "$t/lib.rs"
printf '\n#[cfg(test)]\nmod capture;\n#[cfg(test)]\nmod views;\n' >> "$t/snapshot.rs"
(cd "$d" && cargo test --locked -p nexteda-eda --lib snapshot::capture::capture -- --ignored --exact --nocapture --test-threads=1) 2>&1 | tee "$d/live"
export TRIAL=$(python -I -c 'import sys; print(next(x.split("journal: ")[1].strip() for x in open(sys.argv[1],encoding="utf8") if "journal: " in x))' "$d/live")
(cd "$d" && cargo test --release --locked -p nexteda-eda --lib snapshot::views::replay -- --ignored --exact --nocapture --test-threads=1) >"$d/out" 2>&1
python -I -X utf8 "$e/score.py" "$TRIAL" "$d/out"
```

## 调研

[#165 同输入复核与命令](REVIEWS/2026-12-12-backend-recheck.md)，基线 `6dc30a8`。区别 **规范化字节、领域集合顺序、摘要算法**：只有第一项和 [JCS §3.2](https://www.rfc-editor.org/rfc/rfc8785#section-3.2) 比，后两项分别是 IR 的语义和现成 `sha2` 0.10.9（MIT 或 Apache-2.0）。

| 输入 | 现有 `canonical` | [serde_json_canonicalizer](https://docs.rs/serde_json_canonicalizer/0.4.1/) 0.4.1（MIT，2026-10 发布） | [Python rfc8785](https://pypi.org/project/rfc8785/0.1.4/) 0.1.4（Apache-2.0，2024-09 发布） |
| --- | --- | --- | --- |
| 键 b、a；另测 `1e-7` | a 在前；`1e-7` | 同左 | 同左 |
| `-0.0` | `0.0` | `0` | `0` |
| U+E000、U+1F600 | E000 在前（码点） | 1F600 在前（UTF-16） | 同 Rust JCS |
| 整数 9007199254740993 | 原值 | 9007199254740992 | 拒绝 |

新包摘要优先现成 JCS，但必须在有损转换**之前**约束数字域并拒绝重复键；不能让不同 i64 变成同一个签核输入。#170 跟踪跨语言金值、旧身份与迁移。`snapshot.rs` 的普通 JSON 哈希也不是 JCS。本次不动任何既有哈希。

块、键、量纲、配对和改动：D61 的投影并非通用交换格式。复用 serde 与标准库有序集合；[JSON Patch](https://www.rfc-editor.org/rfc/rfc6902) 的路径和 `test` 可描述文档编辑，不承担重读后句柄变化、覆盖不足或副作用核验。`cargo test --locked -p nexteda-ir --test ops` 的 12 项包含改位号保留、换句柄暂挂、共享句柄不自动迁移、附带改动和缺块。不能把内容指纹当跨版唯一 ID；#151 还须验证规则语义。跨版本未知字段、IPC-2581 映射未验证，不能据此淘汰候选。

## 结构

`Ir` 由 `meta` 和 12 个块组成，全部是 EDA 读出类。NextEDA 自有（需求、意图、用户值、豁免、追溯）和知识带入（手册事实、工艺）两类块存在 NextEDA 这边，按逻辑身份挂到 IR 对象上，不进快照，M2、M3 再定。

| 块 | M1 内容 |
| --- | --- |
| `meta` | `ir_version`、适配器 `{id, version}`、EDA 客户端 `{id, version}`（文件和内存适配器省略）、能力名 → `declared \| present \| verified` |
| `components` | 逻辑键、原生句柄、出处、`PartIdentity`、`ext` |
| `pins` | 逻辑键、句柄、出处、脚名、单元号、`ext` |
| `nets` | 逻辑键、句柄、出处、成员（每个成员 = 引脚键 + 自己的出处）、`ext` |
| `placements` | 器件键、句柄、出处、面、`x_nm`、`y_nm`、`rotation_millideg`、`ext` |
| `outline`、`stackup`、`footprints`、`tracks`、`vias`、`zones`、`keepouts`、`constraints` | 只占位，元素类型是没有取值的空枚举，覆盖必须是 `absent`；以后换成结构体，线上格式不变 |

每个对象都有 `key`、`native`、`source`、`ext` 四个字段。`ext` 按适配器 id 分组（`ext.<adapter_id>.*`），透传、参与块哈希，核心不解释。

### 调研：当问题超出投影时

[#192 对照与复跑](REVIEWS/2026-12-12-eda-evidence.md)（2026-12-12）。在临时存档回放 #188 的固定实现。同一读数，比较已有适配器输出、经 `project_ir` 的严格投影，以及只查两张表的单个位号。两种相反的单边缺件得到同一句拒绝；只查两处能分清方向，缺表时不能补空。原理图导线折线本就不在 D61 逻辑投影内。建议保留严格拒绝，另测有权限、带修订的按需诊断，不把它当成签核快照。尚无新增接口。

## 身份规则：三把钥匙

| 钥匙 | 是什么 | 谁会变 |
| --- | --- | --- |
| 逻辑键 `Key` | 器件：根页起的页实例**名字**路径 + 位号；引脚：器件键 + 脚号；网络：用户起名的用名字，自动命名的用成员引脚集合；放置：器件键 | 改位号、改网名、改连接 |
| 原生句柄 `NativeRef` | `{adapter_id, view: schematic \| pcb, id, unit?}`。一个器件可以有每个原理图单元一个、加 PCB 封装一个 | EDA 重建对象或重新编号。嘉立创 4.1.123 的原地编辑结果见[实测](嘉立创CLI适配器.md#95-编辑后的图元-id) |
| 内容指纹 `Fingerprint` | 去掉 `key`、`native`、各层 `source` 和 `ext` 后的规范 JSON 哈希 | 换料、改连接等内容改动 |

- 路径用页实例名字而不是原生 UUID：两个适配器读同一份设计，逻辑键必须相同（M1 完成标准的双电阻夹具）。
- 自动网名会漂移，所以不用它当键；成员集合变了，未命名网络的键也跟着变，配对靠下面的顺序兜住。
- 指纹不含出处：一根连接从「照片推断」改成「表笔实测」，内容没变，op 的前置条件仍然成立。不含 `ext`：核心不解释的东西不参与它的判断；整体变化仍由块哈希体现。
- 跨快照配对顺序：**稳定句柄 → 逻辑键 → 指纹**。句柄配上但逻辑键变了（例如改位号），挂在旧键上的意图、用户值随对象迁到新键；只靠逻辑键或指纹配上、句柄变了的标「可疑」，挂在上面的东西暂停，等用户确认。共享句柄、多个句柄指向不同对象，以及多个旧对象指向同一新对象，均不能靠句柄自动迁移。指纹只在未配对对象中两边都唯一时才用。
- 跨适配器比较（嘉立创 vs 内存假适配器）比的是每块的「逻辑键 + 指纹」集合；句柄、出处、`ext` 各家本来就不同。
- 实现：`pair(before, after)` 按上面的顺序配对，返回配对（注明靠哪把钥匙、是否可疑）、消失的和新出现的；`rekey(挂件, 配对)` 把按旧键挂的东西分成三份：搬到新键的、可疑待确认的、对象没了或配不上的。三份加起来等于输入，不会静默丢。

## 覆盖说明

每块带 `coverage: {status, gaps}`，`status` 是 `complete | partial | absent`，缺口三种：

| 缺口 | 含义 | 后果 |
| --- | --- | --- |
| `unmapped_objects {native_kind, count, handles}` | 有原生对象 IR 没对应 | 列表不全，不能证明「没有」：`all()`、`find()` 找不到时回数据不足 |
| `unreadable_field {field}` | 这个适配器读不到该字段 | `field()` 回数据不足 |
| `unverified_capability {capability}` | 依赖的能力没到「已核」 | 数据照常可读，闸门按 D59 拦 |

规则：

- 读值只走访问器，访问器只有两种结果：值，或 `Insufficient`（`BlockAbsent`、`Incomplete`、`FieldUnreadable`、`ValueMissing`、`WrongDimension`）。可缺的字段都是 `Option`，没有默认值可拿。
- JSON 里缺的块按 `absent` 读，不按「空」读。
- `validate()` 拒收：`absent` 块带对象、`complete` 块列了缺口、`partial` 块没写缺口、占位块不是 `absent`、同块重复键、同一网络同一引脚出现两次、同一引脚出现在不同网络、未命名网络的键和成员不一致、出处不全（规则同包契约：手册要页码，其余要 `locator`）、旋转不在 `0..360000`。

### 跨块引用和预测状态

#142、#145，2026-12-12。`Ir::validate()` 对**读回**按完整逻辑键检查：引脚和放置必须属于器件，网络成员必须引用引脚。即使引脚库存未知，成员给出的器件也不能与已知的器件清单矛盾。复用检查重复键的有序集合，不为每个网络成员扫描整张引脚表。

判断「能否证明不存在」看目标块的 `all()`，不是看 `status == complete`。没有该块或存在未映射对象，找不到目标仍是数据不足，`reconcile` 不能放行；只有字段不可读或能力未核时，**对象清单**仍可完整，确认缺失就报引用方的结构错误。不能拿未知代替已知错误。

`expect` 允许本批新加的器件先被连线，`Expected.state` 因此可能尚无库引脚，不是合法读回的保证。构造下一条 op 的指纹时可以查看中间预测，追加 op 后从原始基线预测整批；不能把中间预测当作下一次实测基线。`ops.rs` 的忠实回读夹具现在真的补齐已连 1 脚及未连 2 脚，原有缺写、错写和附带改动断言全部保留。

复现：`cargo test --locked -p nexteda-ir --test ops a_predicted_pin_is_not_a_readback -- --exact`。修前 `6dc30a8` 用缺少已连脚的预测冒充读回，`is_verified()` 错回真；修后在 `Nets` 报错，再拿它做基线也返回 `InvalidSnapshot`。`cargo test --locked -p nexteda-ir --test blocks references_use` 覆盖层次路径、孤立放置、未映射与字段缺口、引脚缺块等边界。

## 写入：op、预期差异、对账

### 宿主通过端口执行一次写入

#145、#95，2026-12-12。`nexteda_core::eda::PreparedBatch` 只依赖中性端口和 IR。`prepare` 绑定同一个适配器实例、副本句柄和不可变 op 切片，读取基线、`expect` 计算预期，再核对四块是否足以比较、逐条支持度的数量和拒绝位置。即使只放一个器件，也不能在放置块缺失时冒险写入：事后无法证明没有附带移动。调用方可在派发前查看基线、预期和支持度，放弃时直接丢弃计划。

`dispatch` 消耗计划。再次取完整快照核对摘要，变动就退回，不自动在新基线上重算；仍须由适配器在实写点复查前置。只调用一次 `apply`，保留类型化错误；成功时检查返回的 IR 版本和适配器身份，再用**写前**预期与实际回读对账。返回的是实际 IR，不是预测。身份变动、写后未能对账、`OutcomeUnknown` 均须隔离副本，不自动重放或交付。

这一步是宿主库入口，不是授权、锁或事务恢复机制。调用者负责持球、写权限及 D59 能力闸门；D49 交接时丢弃计划。此处未接 stdio 或真实客户端，跨块悬空引用校验另见 #190。

op 是有限枚举，用逻辑键寻址，`expect` 是目标对象的指纹，`None` 表示断言目标还不存在：

| op | 目标和前置 | 预期 |
| --- | --- | --- |
| `add_component {key, part}` | 器件不存在 | 加器件；它的引脚和放置来自库，结果都接受 |
| `remove_component {key, expect}` | 器件指纹 | 删器件、它的引脚、放置和网络成员；成员删光的网络留不留都接受 |
| `replace_part {key, part, expect}` | 器件指纹 | 只换 `part`，引脚不变（同封装换料） |
| `connect {pin, net, expect?}` | 引脚存在（或属于本批新加的器件）且不在任何网络上；网络指纹，或网络不存在 | 加成员；只能新建命名网络 |
| `disconnect {pin, net, expect}` | 网络指纹，引脚在该网络上 | 去成员 |
| `rename_net {net, name, expect}` | 网络指纹，新名字没被占用 | 换成命名键 |
| `place {key, side, x_nm, y_nm, rotation_millideg, expect?}` | 器件存在；放置指纹，或还没放置 | 设放置 |

- **按顺序执行**：每条 op 的键和 `expect` 指的是前面几条执行完之后的状态，第一条对的是规划时的快照。规划方用同一个 `expect()` 推出中间状态。
- `expect(base, ops)` 在第一条不成立的 op 处拒绝整批，什么都不发给 EDA：`Stale`（指纹不对，含「该有没有」「不该有却有」，D49 球权交接后用户改过就落在这里）、`Invalid`（引脚不认识、已经在网络上、不在该网络上、新建未命名网络、器件不认识、角度越界）、`Insufficient`（块缺、列表不全或字段读不到，没法核前置）。
- `reconcile(base, expected, actual)` 在四个已建模的块里逐个逻辑键比较。被 op 碰过的对象比指纹；没碰过的比指纹加 `ext`（附带改动哪怕只改了适配器私有字段也要抓）；句柄和出处都不比，因为重读后修订号会变、EDA 可能重编号。结果三种：`not_applied`（没变）、`wrong`（变错）、`unexpected`（不该变的也变了），前两种带上是哪几条 op。两边任何一块的对象列表或字段读不全就记数据不足。重复键等快照结构错误单独返回，整批不算核过。
- 移除网络最后一个引脚后，可以保留同名空网或删除该网。原来的成员仍在时，对账返回 `not_applied`。比较以键为单位：一条 op 改了未命名网络的成员，它的旧键和新键都会出现在结果里，都指向这条 op。
- 不在这里的：设约束（约束块还没建模，M2、M4 加，枚举只加值）；`analyze(ops)` 逐条回「原生 / 模拟 / 做不了」属于适配器能力（D52），在 EDA 端口里做。

## EDA 适配器端口

### 调研：Rust 绑定放在哪（#145、#160）

D52、D59 以协议为准。比较现有 `nexteda-protocol::eda` 直接放 trait 和用 [Cargo 工作区](https://doc.rust-lang.org/cargo/reference/workspaces.html) 拆一个绑定包。两者均不需插件框架或额外外部库；协议本身已有 IR 依赖。选独立包，多一个本地编译单元，绑定的 `&mut self`、返回值和方法调度不进入线上的数据类型模块。旧路径用 Rust `pub use` 而非包装一层 trait，现有实现和 `dyn EdaPort` 仍是同一类型。独立实现者只需本地 `nexteda-eda-port`、`nexteda-protocol` 和 `nexteda-ir`，无需引入某一家编辑器的导出解析、文件复制和会话依赖。这不是开放第三方加载或承诺稳定 Rust ABI。

2026-12-12，Rust 1.96.0。对 `6dc30a8` 和本次改动运行 `cargo tree --locked -e normal -p 包名 --prefix none --format '{p}' --target 目标 | cut -d' ' -f1-2 | sort -u | wc -l`（含根节点，名称和版本去重）。实现者原来依赖 `nexteda-eda` 时，`x86_64-pc-windows-msvc` 59 个、`x86_64-unknown-linux-gnu` 63 个；改依赖 `nexteda-eda-port` 后两者均为 37，不含 `nexteda-eda`、`zip`、`csv`、`tempfile`、`uuid`。具体适配器自己多依赖一个本地包，分别变为 60、64。这是依赖图，不是编译耗时或安装体积，Linux 只解析目标图。本机跑 `cargo test --locked -p nexteda-eda --test memory_conformance` 7 项通过，夹具经新路径实现，宿主仍经旧路径调用。

### v1 操作

D52、D59 的首版由 `nexteda-protocol::eda` 定义可序列化的 v1 数据，`nexteda_eda_port::EdaPort` 是同进程 Rust 绑定，`nexteda_eda::EdaPort` 仅兼容重导出同一个 trait。项目句柄只在所属适配器实例中有效。检查报告同时返回覆盖和违规列表，空列表只有在覆盖完整时才可用于确认该检查无违规。

| 方法 | 边界 |
| --- | --- |
| `probe` | 端口版本、适配器与 EDA 构建、声明的能力名。 |
| `open / fork / close` | 只读打开源工程，为改动建立工作副本，释放适配器拥有的句柄。 |
| `snapshot` | 返回带覆盖说明的 `AdapterSnapshot`。原生句柄的作用域由适配器维护。 |
| `analyze / apply` | `analyze` 按输入顺序逐条回原生、模拟或做不了，且不写工程。`apply` 写前核前置，写后持久化并回读 `AdapterSnapshot`，核心对账。 |
| `check / export` | ERC/DRC 返回覆盖与定位。工厂文件导出到宿主指定目录，交核心独立核对。 |

`AdapterSnapshot` 的 JSON 形状沿用 `Ir`。Rust 构造与 JSON 解码都拒收能力表里的 `present`、`verified`。宿主接收后通过 `into_ir()` 取出 IR，再根据自己对当前客户端构建的实测写入能力状态。

端口方法返回 `PortResult<T>`。错误按 `kind` 区分，附方法与适用的工程句柄。过期错误复用 IR 的前置失配记录。

| 错误 `kind` | 恢复方式 |
| --- | --- |
| `outcomeUnknown` | 调用可能已留下写入，先重读再决定。写入超时或写入后无法取得合规回读时走这一分支。 |
| `stalePrecondition` | 写前拒绝整批。错误带从零开始的 op 下标、逻辑键、预期与实测指纹。先重读并对账，再按新快照规划。 |
| `unsupported` | 当前能力做不了，保留原因并显式降级。 |
| `failed` | 失败结果已经明确，可定位具体方法和原因。 |

v1 的错误类别和方法名是封闭集合，只增不改。新类别需要提高端口版本。旧宿主遇到不认识的 `kind` 或方法名会解码失败，不会当成任何已知类别，尤其不会当成 `failed`，因为后者承诺无需恢复。Rust 侧 `PortError` 和 `PortOperation` 标了 `non_exhaustive`，调用方必须写通配分支。对写入类调用，不认识或解码失败的回复一律按 `outcomeUnknown` 处理，先重读。

嘉立创已有 CLI 调用、隔离副本和回读路径。符号与封装使用同文档内可核的原生句柄，局部焊盘 ID 需要结合所属封装识别。网络连接按回读成员核验。[#120 实测](https://github.com/Gred666/NextEDA/pull/120)

KiCad 的预期接法是用 IPC 连接编辑器，读取受支持的文档和对象，用文档 UUID 与对象标识定位。KiCad 9/10 的 IPC 只支持 PCB 编辑器，原理图写入报做不了。ERC、DRC 和记载的制造格式可以分别映射到 `kicad-cli sch erc`、`pcb drc` 与导出命令。接入时再用指定版本验证。该映射为文档推导。[KiCad IPC](https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/for-addon-developers/) · [KiCad CLI](https://docs.kicad.org/9.0/en/cli/cli.html)

端口类型及绑定在 ② 落地，③ 的 `MemoryEda` 是目前唯一实现 `EdaPort` 的类型，且仅供测试。嘉立创的 `Adapter::read` 仍返回 `serde_json::Value`，写入仍用 M0 的 `Change`（另已提供只读 `read_ir` 与 `observe`，分别见 #188/#209 与 #207）。按 [#81 的进度更正](https://github.com/Gred666/NextEDA/issues/81)和 [#145](https://github.com/Gred666/NextEDA/issues/145)，嘉立创生产端口接入归 #95，须在 M1 第 ⑦ 步双适配器同哈希验收前完成。进程宿主尚未接入。

## 调研：工程绑定与投影摘要（#194）

[真实空板与双电阻的对照](REVIEWS/2026-12-12-project-binding.md)复用嘉立创适配器已有的清单、目标校验与 #188 投影，没有另写哈希算法。空板增删一个工作目录标记，目录修订不同，重抽的 IR 摘要相同；双电阻同样操作，IR 摘要也会随对象出处改变。两者都不能用快照摘要单独判定操作权限或电路差异。

M1 建议由宿主把一次受检读取与当前工程、副本、目标、修订和交接轮次绑定，适配器在读写边界核对实际目录与目标。交接后即使内容恢复原样也丢弃旧提案。仅增加目标、修订信封不能代替宿主撤权；若 v1 无法可靠关联同一次读取，拒绝沿用旧计划，再评估版本化契约。尚未实现宿主绑定，不改变 D61 摘要。

## 单位

- 几何一律 `i64` 纳米；角度用整数千分之一度，逆时针，`0..360000`。换算和取整只在适配器里做，取整规则写进适配器文档。
- 电量用 `Quantity {dimension, min?, typ?, max?, conditions}`：量纲枚举 + SI 单位的数值区间 + 测试条件（条件本身也是 `Quantity`），不存 `"10k"` 这类字符串。至少一个界，界有限且从小到大。规则用 `require(维度)` 取值，量纲对不上回数据不足。M1 的块里还没有用到 `Quantity` 的字段。

## 哈希规则

- **规范序列化**：参考 [RFC 8785](https://www.rfc-editor.org/rfc/rfc8785)，紧凑 JSON、对象键按码点排序；数字用 serde_json 的最短往返写法，`-0.0` 写成 `0.0`。不追求和 JCS 逐字节兼容（数字写法不同），只在 Rust 核心里算。键序来自 serde_json 默认的有序 `Map`，有测试守着，哪个依赖打开 `preserve_order` 就会失败。
- **集合不看顺序**：句柄、成员、料源编号、缺口在类型里就是有序集合；块里的对象先各自算哈希，排序后再算块哈希。只有页实例路径和 `ext` 内部的数组保序。
- **三级**：对象哈希（整个对象，含键、句柄、出处、`ext`）→ 块哈希（覆盖说明 + 排序后的对象哈希）→ 快照哈希（块名 → 块哈希，含 `meta`）。D61 规定签核锁 IR 块哈希，对象哈希用于 D53 基线和 D54 指纹；现有核验还用自己的 `Snapshot`，尚未迁到 IR。
- 测试里钉了双电阻分压夹具的快照哈希。规范写法任何变化都会让它失败；真要改，等于让所有已存基线和签核失效，要单独决策。

### D61 双电阻跨适配器对照（#145、#134，2026-12-12）

D61 写的是「相同的逻辑层和块哈希（句柄和 `ext.` 除外）」。这和签核要回答的问题不同：前者问设计是否相同，后者问证据能否沿用。`Ir::hashes()` 不能直接回答前者。

**反例已测。** `cargo test --locked -p nexteda-ir --test blocks the_same_divider_from_another_adapter_is_not_the_same_signoff -- --exact --nocapture`，复用 `blocks.rs` 的分压夹具（不是嘉立创 M0_LINK 实写夹具），没有原生句柄和 `ext`：

| 只改一处 | 结果 |
| --- | --- |
| `meta.adapter.id` 从 `fixture` 到 `other` | 整体 `f98cd149…9edcbef0` → `fb7537df…a6cb1a82`，仅 `meta` 块变 |
| 再把 R1 的 `source.revision` 从 `1` 改成 `2` | 仅器件块变，R1 指纹不变，整对象哈希变 |
| 对照 R1、R2 | 两个料一样，指纹相等，逻辑键不等；只比指纹会丢位号 |

`tests/memory_fixture/mod.rs::snapshot` 主动记录 `memory fixture` 和 `in-memory`，网络成员也有独立出处。不能把内存端的出处写成真机出处来追求同哈希，也不能直接用真机输出初始化内存端做对照。

**逻辑摘要验收口径（不改签核哈希；方向已于 2026-12-12 确认，D61 治理文本见待用户合并的 #203）。** 额外在一致性测试里比较四个设计块的逻辑摘要。两端独立读取，经过 JSON 回环、`Ir::validate()`、完整覆盖和引用完整性检查，任一缺数据就不判相同。逐块比较按键排序的 `(逻辑键, fingerprint)` 明细，另用已有 `object_hash` 给 `(对照格式版本, IR 版本, 块名, coverage, 明细)` 算摘要。逻辑键留住层级、位号、脚号和网名，指纹留住料号、引脚信息、网络成员和放置。反例至少改位号、成员、料号、坐标 1 nm、缺一块。`meta`、对象及成员 `source`、原生句柄和私有字段保留在各自证据里，**不参与此逻辑摘要**。本测试仅固化反例边界，不以此宣称已过⑦。既有签核、缓存、重读和未触及对象的对账不改用此摘要。

## 版本规则

照 [KiCad IPC API 的规则](https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/for-kicad-developers)：

- `ir_version` 用语义版本。现在是 `0.1.0`：M1 开发中，还没有落盘的 IR，Codex 接嘉立创时可以调整。第一份 IR 写进工程目录（`runs/<快照哈希>/ir/`）之前定为 `1.0.0`，此后只增不改。
- 不改名、不重排、不改含义；废弃的字段和枚举值保留至少 12 个月（D33），名字永不复用。
- 新字段必须可缺省，缺省时不写出（`skip_serializing_if`），这样旧对象的哈希不动；在字段注释里标 `since x.y`。枚举只加值。
- 当前的 `Ir` 是同版本适配器输出的严格类型，拒收未声明的字段。D61 还要求核心读取跨版本 IR 时保留未知字段并将其纳入哈希。接入落盘或跨版本读取前必须实现并验证这条读路径，同时保留对适配器输出的严格校验。

## 实现记录

### M1 第一部分：类型、块、覆盖、哈希（2026-12-09）

Claude 经用户授权替 Codex 代写，Codex 审。

- 依赖只用工作区已有的 `serde`、`serde_json`、`sha2`；测试随机数用 `fastrand`（已在锁文件里，`tempfile` 的依赖，MIT 或 Apache-2.0），锁文件只多了本 crate 一项。没加 proptest：它要新拉十来个包，这里需要的只是带种子的生成和打乱，失败时测试名里带种子，能复现。
- 性质测试 `crates/nexteda-ir/tests/blocks.rs`，每条跑 256 个种子：随机层次路径、多单元、命名和未命名网络、句柄、`ext`。
  - 对象重排（结构体层面打乱块内对象；JSON 层面打乱所有键序、除路径和 `ext` 外的所有数组、随机空白）后块哈希和快照哈希不变。
  - 同一工程重读（同种子生成两次、经 JSON 文本往返）哈希不变；双电阻夹具哈希钉死。
  - 改一个器件的料号和放置块的覆盖，只有这两块和快照哈希变。
  - 指纹不随键、句柄、出处、成员出处、`ext` 变，随料号变。
  - 覆盖为 `absent`（显式或 JSON 缺块）时 `items`、`all`、`find`、`field` 都回数据不足；字段读不到、值缺失、列表不全、量纲不对也都回数据不足。
  - `validate()` 的每条拒收规则各一个反例；带 `"value": "10k"` 这类未知字段的 JSON 被拒。
- 反向对照（Windows，Rust 1.96.0）：逐个改坏实现再跑，确认对应测试失败，然后 `git checkout` 恢复。去掉块内对象哈希排序 → 重排、重读两条失败；`absent` 时 `items()` 照常返回 → 覆盖测试失败；`field()` 不查读不到的字段 → 覆盖测试失败；`find()` 找不到时不查列表全不全 → 覆盖测试失败；指纹保留 `source` → 指纹测试失败；指纹保留成员出处 → 指纹测试失败；不归一 `-0.0` → 量纲测试失败；块哈希不含覆盖说明 → 单块变化、重读两条失败；键值分隔符多一个空格 → 键序、重读两条失败；占位块允许非 `absent` → 拒收测试失败。
- 性能（release，i9-13980HX，Windows，一次性测量，代码没留）：3,180 个器件、8,006 个引脚、4,097 个网络、1,617 个放置，JSON 6.5 MB；`hashes()` 五次中位数 80.6 ms（73.2–86.1），从 JSON 解析 36.5 ms。现在先 `to_value` 再写规范 JSON；参考板实测超预算时，改成直接把规范 JSON 流进哈希器。
- 这一部分未做：嘉立创 `read` 转 IR、`Snapshot` 迁移、内存假适配器（见下文 ③）；JSON Schema 和 TS 类型生成（等协议要用时由 `nexteda-protocol` 加）。

### M1 第二部分：op、预期差异、对账、配对（2026-12-09）

- `Item` 加了 `native()` 和 `address()`，`Block` 加了 `find_index()`；对账比较没碰过的对象时连 `ext` 一起比，所以指纹的计算拆出了带 `ext` 的版本（不公开）。
- 性质测试 `crates/nexteda-ir/tests/ops.rs`，沿用上面的随机设计。每个种子生成一批七条、目标互不相交的 op（换料、放置、删件、改网名、断开、加件 + 连到已有或新建网络），随机排序（加件总在连线前），256 个种子里器件和网络够用的都跑（测试断言超过一半可用）。
  - 忠实的适配器（修订号变了、新器件有了句柄、新器件多出库里的引脚）对账干净。
  - 去掉任意一条（加件除外，连线依赖它）再执行，对账结果非空，每一条都是 `not_applied` 且只指向被去掉的那条。
  - 放置坐标差 1 nm，得到唯一一条 `wrong`，指向放置那条。
  - 随机挑一个没被碰过的器件，改它的 `ext`（一半种子再清掉料号），得到唯一一条 `unexpected`。
  - 重读后放置块变成 `absent`，对账记数据不足、不算核过。
  - 每条 op 的 `expect` 改错（加件改成已存在的键）都在那一条被拒为 `Stale`；规划后用户改了换料目标的料号，同一批 op 在那一条被拒。
  - 全体器件改位号：有句柄的器件挂件全部搬到新位号；所有挂件「搬走 + 待确认 + 孤立」总数不变。全体器件换句柄、位号不变：全部按逻辑键配上，原来有句柄的标可疑、挂件待确认，一件不孤立。
- 反向对照（Windows，Rust 1.96.0）：不核指纹 → 前置测试失败；没碰过的对象不比 → 附带改动测试失败；没碰过的对象不比 `ext` → 附带改动测试失败；不区分「没变」和「变错」→ 没落实测试失败；改动都记到第 0 条 → 没落实、变错两条失败；删件时不记旧网络键 → 没落实测试失败；读不全的块不记数据不足 → 读不全测试失败；配对跳过句柄 → 改位号测试失败；句柄变了不标可疑 → 换句柄测试失败；可疑配对的挂件直接丢掉 → 改位号、换句柄两条失败。每次改完都用 `git checkout` 恢复。
- 审查反例覆盖最后一脚未断开、读回字段缺证、读回重复键和共享句柄。原实现四项分别误判为已核或自动迁移，修正后均通过。
- 当时没验的：嘉立创编辑后的图元 ID（现有 [#120 实测](嘉立创CLI适配器.md#95-编辑后的图元-id)）；真实适配器执行 op 后的对账；参考板上 `expect` 和 `reconcile` 的耗时。

### M1 ③：内存假适配器（2026-12-10）

- `MemoryEda` 只供离线夹具使用，已由 `nexteda-core` 和 `nexteda-eda` 的集成测试共用。按 #95 抽到 `crates/nexteda-eda-testkit/`，禁止发布，只用开发依赖引用，不用会在工作区合并的特性开关。它打开时校验种子 IR，给源工程只读句柄；`fork` 复制独立工作状态。支持 `add_component`、`place`、`connect`；新件引脚来自夹具传入的固定脚号集合，其他 op、ERC/DRC 和导出明确不支持。
- `apply` 在临时状态复用 IR 的 `expect` 核前置，补出新件的引脚并核对连接目标，整批通过才替换副本。随后从已提交状态重读 `AdapterSnapshot`，生成模拟读回出处，只传声明态能力。它和宿主共用纯 IR 逻辑，不能作为第二种独立的 IR 实现。
- 一致性集合作为宿主，独立保留基线和预期；请求、成功回包和错误均过 `serde_json` 字节，宿主用 `reconcile` 判断。放置 R2 并连 `R1.2 — LINK — R2.1` 对账通过；适配器侧附带放置 R1 只报一项 `unexpected`；改动已有放置、把计划里的放置写错、漏写一条 op、多加一个器件，分别报 `unexpected`、`wrong`、`not_applied`、多出的对象；第二条 op 失配时整批不动，源与副本隔离。四类 `PortError` 各有用例：写后读回被 `AdapterSnapshot` 拒收转 `outcomeUnknown`（写入已落地，重读后对账通过）、前置失配、不支持的 op 与只读源、未知句柄和夹具没有的引脚（均整批不写）。命令见 [验证方法](VERIFICATION.md#eda-内存端口一致性95-第三步)。
- 仅验证同进程端口和上述夹具，不接进程宿主、生产嘉立创转换或两家哈希验收；没有运行能力资格探针，也未推进 ④–⑥。
