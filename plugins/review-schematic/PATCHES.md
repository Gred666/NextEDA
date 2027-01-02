# 补丁说明

本目录的引擎是 [`easyeda/easyeda-schematic-review-skill`](https://github.com/easyeda/easyeda-schematic-review-skill) `e025efc9dae1bd7018b4184426a0ee234ba2f811`（Apache-2.0）的修改版：上游文件原样取入，再按序叠加 `patches/` 里的补丁。方案与证据见 [原理图审查规则包](../../docs/原理图审查规则包.md)（#233、#239）。

- 取了哪些上游文件、各自的 git blob 号：`UPSTREAM.json`。
- 补丁：`patches/NNNN-*.patch`，`git diff --full-index` 生成，按编号依次 `git apply`。
- 被补丁改过的文件，顶部有一行 `Modified by NextEDA ...`（`references/*.json` 里是 `nexteda.modified` 一项），用来满足 Apache-2.0 §4(b)。
- 补丁里新增的 `tests/*.test.mjs` 与 `tests/helpers.mjs` 是回归测试，上游没有。
- 本仓库自己写的文件放在 `mcp/`（MCP 入口及其测试）、`tools/`、`patches/`，以及 `NOTICE`、`PATCHES.md`、`UPSTREAM.json`、`nexteda-plugin.json`；`tools/verify-upstream.mjs` 不要求它们能由上游加补丁得出。

## 已并入上游的四项修复

我们在 4 层参考板上发现的四个问题，已提交上游并于 2026-12-16 由官方账号全部合并，现在是上游代码的一部分，**不再是补丁**。对照过：上游 `9484359` 里这四处的源码改动，与我们提交的四个原始提交逐行一致，只有测试文件合并时的位置不同。

| 修复 | 内容 | 4 层板上的证据 | 上游 PR |
|---|---|---|---|
| A | `decodeText` 识别 UTF-16LE / BE BOM | 嘉立创 CLI `getBomFile("design","csv")` 导出 `FF FE` 开头的 UTF-16LE、制表符分隔；原来按 GBK 解码，`readBom` 返回 `no-designator-column`，R026 被静默跳过。修后 R026 正常运行 | [#1](https://github.com/easyeda/easyeda-schematic-review-skill/pull/1) |
| B | 器件分类的「开关」不再匹配「开关频率」 | LCSC 描述里的 `开关频率:-` 是 DC-DC / LED 驱动芯片的参数名，HT16K33 因此被分成 `switch`，针对 IC 的规则（如 R008）漏掉它 | [#2](https://github.com/easyeda/easyeda-schematic-review-skill/pull/2) |
| C | R013 只在 LED 的信号网络上找串联电阻 | 原实现接受 LED 任一网络上的任一电阻，LED 总有一端在电源或地上，轨上随便一颗上拉、CC 下拉，就让「LED 直跨电源」「GPIO 直驱 LED」判为有限流 | [#3](https://github.com/easyeda/easyeda-schematic-review-skill/pull/3) |
| E | R050 只比较显式 `Value` / `值` | 网表侧 `Value` 为空时回退成 LCSC 名称或厂家型号，BOM 侧落到排在 `Value` 前面的 `Comment` 列，同一料号被当成有多个「值」；4 层板上 8 条 R050 全是这类误报 | [#4](https://github.com/easyeda/easyeda-schematic-review-skill/pull/4) |

我们后来发现上游合并 #4 时把 `tests/rules.test.mjs` 弄坏了（三处 `});` 丢失，整个文件跑不起来），修复以 [#5](https://github.com/easyeda/easyeda-schematic-review-skill/pull/5) 提交，2026-12-16 合并（`9e90ea1`），原来的补丁 0001 因此删掉。

它们的回归测试是上游 `tests/rules.test.mjs` 里的 8 项（A 2 项、B 1 项、C 3 项、E 2 项），不再在本目录重复。原先为 A、B、C、E 写的 `bom-utf16`、`classify-switching-frequency`、`r013-led-resistor`、`r050-explicit-value` 四个测试文件已删：断言与上游的相同，只有 E 的「网表侧两个显式值不同仍报 P1」上游没有，它已由 `recall.test.mjs` 的 R050 样例覆盖。

## 基线：跟到上游 `e025efc`（2026-12-22，#300）

可选的两个基线：`9e90ea1`（我们的 PR #5 合并，只多了测试文件里的三处 `});`）和其后的 `e025efc`（上游 2026-12-16 21:26 的「重做 HTML 报告、补审查覆盖缺口」）。选 `e025efc`，理由：

- **规则引擎一行没动。** `e025efc` 相对 `9484359` 改的随包文件只有 `assets/report.{css,js}`、`scripts/render-html.mjs`、`scripts/build-packets.mjs`、`references/messages.{zh,en}.json`、`tests/rules.test.mjs`；`lint.mjs`、`parse-netlist.mjs`、`classify-components.mjs`、`util.mjs`、`review.mjs`、`merge-findings.mjs`、`bom-check.mjs` 的 blob 号与 `9484359` 相同。实测 `ne555.enet` 的 quick 与 standard `--no-ai`：`lint.json`、`findings.final.json`、`model.json` 与旧基线除时间戳和运行目录名外逐字节相同。
- **AI 复核包覆盖更全。** 新增跨器件的 `consistency` 包（无引脚器件表与网络属性表，交 C-BOM / C-NET / C-TST），模拟与传感器件加 C-ANA / C-SEN，高速相关加 C-SI。`ne555` 上多出 `packets/consistency.json`，其余三个包不变。标准 / 严格模式（#233 后续）要用这些包。
- **报告修了一个真 bug**：空状态占位文字因 `display:grid` 盖过 `hidden` 一直显示；界面文字全部走 i18n，新增「审查限制」一节。
- 代价是两个补丁要手工重做（见下），以后跟上游会更顺：停在 `9e90ea1` 只会让下次的差距更大。

随基线一起，**`references/review-checklist.md` 改为随插件分发**。审查包的 `checklist.file` 和报告「审查限制」都指向它，上游新测试也读它核对「审查包里的域都在清单里」；不随包的话，这两处指向的是不存在的文件，那条测试也跑不起来。

重做的补丁：
- 原 0001（补三处 `});`）删掉，上游已修。其余依次前移一位编号。
- 0001（原 0002，删采集器）：`tests/rules.test.mjs` 上游加了 4 项新测试，三方合并后删掉的仍是同样 8 个 cli / 采集器测试，新测试全部保留。
- 0004（原 0005，报告首部）：新报告没有原来的 `<header class="report-header">`，页首是工具栏。两句说明（证据来源、规则通过不等于整机可用）放到概览卡里上游那句免责声明下面，和结论、覆盖率在同一屏；测试改为在概览卡里查这两句。`report.json` 里每条发现的 `evidenceSource` 不变。
- 各被改文件顶部的 `Modified by NextEDA from easyeda-schematic-review-skill@…` 改成 `@e025efc`。

复验（2026-12-22，Linux，Node 24.24）：
- `node tools/verify-upstream.mjs` 与 `--online --upstream-dir <上游克隆>` 都通过：上游 `e025efc` + 6 个补丁 = 本目录文件。
- 测试 119 项全过（旧基线 115 项；多出的 4 项是上游新测试：报告结构、i18n 对齐、清单与审查包域引用、`consistency` 包）。
- 补丁变异对照：逐个撤掉补丁里的非测试改动，`tests/` 与 `mcp/` 的测试分别失败：0001 → 10 项，0002 → 1，0003 → 2，0004 → 1，0006 → 1（0005 只加测试）。
- **官方 4 层板对比（#307 合并前由另一个会话在 Windows 11、Node 24.10 上补跑）**：同一份 `design.enet`（SHA-256 `2621ecbd…db61`）和 BOM（`cbf285e8…0edc`），新旧基线各跑 `--mode standard --no-ai`，都是 288 条发现（P1 0、P2 21、P3 267）、待确认 8、跳过 R005，`findings` 与 `openQuestions` 逐字节相同。
- **新报告在浏览器里看过浅色页面**（同一会话，4 层板的报告）：证据来源和限制两段说明在概览卡里，无控制台报错、无外链资源；暗色和窄屏没看。

## 补丁清单

D 是我们自己的校准取舍，其余是本仓库的形态需要，均不提上游。

| 编号 | 内容 | 目的与证据 |
|---|---|---|
| 0001 | 删除 Bridge、`cli`、`live` 采集 | NextEDA 只在宿主隔离副本上操作，不直连用户原工程：实测 `lceda-pro open --headless true` 之后原工程由 CRLF 变 LF，2633 B 变 2538 B（方案 2.3 实测三）。`review.mjs` 只收 `--netlist`，`--source cli` / `live` 直接报错；删去 8 个只测这些采集器的 `test()`；新增 `no-collectors.test.mjs` 守住：脚本里不出现 `bridge`、`run-api-gateway`、`lceda-pro`、`invoke` 等字样 |
| 0002 | 引擎版本写成常量 `0.0.2+nexteda.1` | 上游从 `SKILL.md` 读版本，该文件不随包（它与知识包一起进 Layer 1 数据包）；不改的话报告和清单里的版本是 `unknown`，无法溯源 |
| 0003 | D：R013 加 LED 驱动芯片名单 | 4 层板是 16×16 LED 矩阵，256 颗 LED 的行列线接在 2 颗 HT16K33 上，扫描与限流在芯片内，本来就不串电阻。上游报 256 条 P1 全是误报。名单内芯片驱动的 LED 不报 P1，改为每颗驱动芯片一条待确认问题，不静默放过。名单是原型，**没有逐项对照数据手册**。名单外的芯片、只共用电源脚的芯片仍按上游报 P1。这是严重度校准，不是 bug，不提上游。名单和按描述识别的关键字已由 0013 删掉 |
| 0004 | 报告概览卡写明证据来源与「规则通过不等于整机可用」；`report.json` 的每条发现带 `evidenceSource` | 方案 3.5：规则与 DRC 的发现是 `tool`，模型判断是 `inference`，其余 `unverified`。规则通过只表示网表层面没有触发已知模式。中英文各一份，HTML 无外链有测试 |
| 0005 | 召回样例与「无证据的 AI 结论被拒收」测试 | 只加测试。LED 直跨电源、GPIO 直驱 LED、缺 I2C 上拉、同一料号两种阻值、USB-C CC 缺下拉都仍报 P1，正样例不报 |
| 0006 | `review.mjs` 导出 `commandRun`、`normalizeOpts`、`CliError`；设了 `globalThis.__nextedaReviewEmbedded` 时不跑命令行 `main()` | 宿主经 MCP 调用引擎（`mcp/server.mjs`）。`--permission` 下不给起子进程的权限，所以入口在同一进程里调用上游的流水线，而不是另起 `review.mjs`；上游模块一导入就跑 `main()` 并往 stdout 打印，会混进 MCP 消息。命令行行为不变 |
| 0007 | USB-C CC 终端规则：R061（CC1、CC2 同网）、R062（Rd 阻值）、R063（Rp 阻值）；R048 改为只判插座，控制器的 CC 脚在网上时改为提问，`DNP` 电阻不算终端 | 上游 R048 只看有没有电阻：两脚共用一颗、下拉 56k 或 0Ω 都放行（#255 用例 5 实测）。取值来自 USB Type-C R1.2（2016-03-25）§4.11.1 表 4-15、4-16 原文；两脚独立终端见 §4.5.1.2.1。2.x 各版是否改过这两张表**未核对**。测试 `tests/usb-cc.test.mjs` 与 `recall.test.mjs`。清单 `review-checklist.md` 顶部加一行 HTML 注释写明 NextEDA 改过（Apache-2.0 第 4(b) 条；2026-12-23 审 #383 时补，`tools/verify.test.mjs` 核对每个被补丁改过的上游文件都有这类说明）。可提给上游，提交前要用户同意 |
| 0008 | 电源网络名解析电压合成一个函数 `parseRailVoltage`（导出供测试），0007 里的 `ccRailVoltage` 删掉 | 上游的解析只认开头：`3V3` 得 3.3，`+3V3` 得 3，`VCC_3V3` 得不出（上游 `main` 同样）。R056 的 LED 电流估算、R055 的电源域、R063 的上拉电压都用它。新的写法：名字里任意位置的「数字 V 数字」，`VBUS` 记 5 V；数字两边都贴着字母且 V 后接字母的（`CH1VOUT`）不算电压。R056 给 GPIO 驱动的 LED 找电压时只看驱动芯片的电源脚：名字里能读出电压的不只电源（如 `VIN_12V_SENSE` 这类采样信号），原先任一引脚网络都算，3.3 V 单片机加 330 Ω 会被按 12 V 误报「>20mA」。测试 `tests/rail-voltage.test.mjs`。可提给上游，提交前要用户同意 |
| 0009 | `merge-findings.mjs` 导出 `validateEvidence`；带 `unbackedSeverity` 的待确认问题排到最前（P0 先于 P1），再截到 15 条 | 包装层（`mcp/server.mjs`）要把证据对不上的模型 P0 / P1 转成待确认问题（方案 3.5，#365），判断「证据对不上」必须和引擎拒收用同一个函数，两边才不会各说各的。上游先排规则的问题再截到 15 条，规则问题多时（如每个 NC 名引脚一条）转来的问题会被截掉，所以按这个字段提前；只有包装层会设它（包里模型自己的问题会被去掉这个字段），上游不产生它，规则结果和其余问题的顺序都不变，`ENGINE_VERSION` 不加一 |
| 0010 | 新规则 R064（标签、端口）、R065（电源符号）：一个名字在整张原理图里只落在一片连通的导线上，就是没有对端；`lint.mjs` 收 `wiring`，`review.mjs` 从运行目录读 `wiring.json`；截图能框导线和符号，并按发现自带的页面选图 | 网表看不出这种错：标签贴在本来就直连的导线上，和普通网络名没有区别。判定按 `easyeda/eext-signal-absence-detection` 的 README 规则自写（该仓库是木兰宽松许可证 v2，没有取它的代码），输入是 `jlceda_export_schematic` 写的 `wiring.json`（#365）。名字连着 0 或 1 个引脚、或是端口、电源符号，报 P2；标签贴在已连好两个以上引脚的导线上，报 P3。什么算连着，照编辑器的实际规则：引脚和符号落在导线的端点或拐点上才接上，两根独立的导线只是碰在一起不算（实测见 `docs/PITFALLS/eda.md`「两根线端点重合也可能不连通」）。图和网表对不上、有接口读不出连接的符号、没给 `wiring.json` 时，两条都跳过并写明原因，不拿半张图下结论。同一个网络的 R005、R004、R001 归并到这两条。清单 C-NET-07 一行写上两条规则。测试 `tests/dangling-names.test.mjs` |
| 0011 | `lint.json` 保留全部待确认问题，只由 `merge-findings.mjs` 截到 15 条 | 上游在写 `lint.json` 之前就把问题截到 15 条，合并时只看得到截过的，`coverage.omittedQuestions` 因此总是 0，多出来的问题哪里都没有记录，审查包也拿不到（#457）。测试在 `mcp/server.test.mjs`。可提给上游，提交前要用户同意 |
| 0012 | 新规则 R066（P1）：画着相接、网表里不相连的地方，写明是哪几根线或哪个引脚，截图框出那一点。读图的代码从 `dangling-names.mjs` 移到 `lib/drawing.mjs`，R064、R065、R066 共用；判断在 `lib/false-joins.mjs` | 0010 只在假连接让一个名字落单时才报得出来，两边都有别的引脚时看不见（#458）。同一处引起的 R001、R002、R004、R005、R064、R065 不再另报；电源脚没接上的 R006（P0）照报。十字交叉、标了不连接的引脚、什么都没接的断头线不报。测试 `tests/false-joins.test.mjs`，样例 `tests/fixtures/false-joins.json` 裁自三份真机导出。依赖 `wiring.json`，上游没有这个输入 |
| 0013 | D：R013 不再认芯片型号，只看网表里电流从哪里走；R013、R056 只认串在 LED 回路里的电阻；分类器把「LED 驱动」芯片分成 IC | 见下面「R013 怎么判（0013）」。测试 `tests/r013-led-driver.test.mjs`。另开一号而不改写 0003：0007、0008、0010–0012 都在 0003 之后改过 `lint.mjs`，改写要连它们一起重做。其中下拉电阻和分类器两处可提给上游，提交前要用户同意 |

### R013 怎么判（0013）

原来靠 0003 里的型号名单和描述关键字认驱动芯片，名单外的芯片全部误报 P1；LED 信号网络上随便一颗电阻（含对地下拉）就算限流，漏报。现在只看电流从哪里走：

1. **找两端。** 从 LED 的每个引脚沿电流往外走，走到电阻、IC 或轨为止。0Ω、电感、磁珠、保险丝直接穿过；三极管从 C 到 E、MOS 从 D 到 S（按引脚名认）；别的 LED、二极管、开关、接插件，只在节点上除了它没有别的岔路时穿过（电容、TVS、测试点不算岔路）。标了 `DNP` 的不穿过。
   - 轨：地，以及写明电压的电源名（`5V`、`VCC_3V3`）；没写电压的电源名（`PWR_LED`）要网络上真有东西供电或取电才算，只有 LED 和电阻时是普通网络。
2. **限流电阻。** 在一端上、另一头不是回到这颗 LED、也不是接到和另一端同一类的轨（LED 阴极接地时的对地下拉），才算。排阻的引脚在网表里没有配对关系，仍算串联。
3. **IC 引脚**（不含电源、地、NC 脚）和电阻在同一端时：
   - 引脚是 GPIO：电阻只是旁路，P1。例外是电阻接到对面的轨：可能是开漏口（51 的 P0）靠上拉点灯，也可能是 ADC 在采样，网表分不出，**待确认**。
   - 引脚不是 GPIO：电阻接到轨的算限流（驱动芯片的采样电阻）；接到别的信号的可能只是岔路，待确认。
4. **没有电阻**：接在非 GPIO 引脚上，**待确认**，每颗 IC 一条；其余（跨在两条轨上、经开关直通、GPIO 直驱）报 **P1**。
5. **多于两个网络的 LED**（RGB、双色）：有一端在轨上时，其余每一端都要各自限流，P1 写明缺的是哪几个网络；没有一端在轨上时，有一处限流就算。

IC 指分类为 `ic`、`regulator` 的器件，认不出类别而多于两脚的器件，以及除接插件外自己有电源脚和地脚的器件（描述里的「导通电阻」会让负载开关被分成电阻）。LED 自己有电源脚和地脚的（WS2812 一类）灯珠里就有驱动，不判。

GPIO 按引脚名里的端口写法认，写在哪一段都行：`GPIO18`、`IO0`、`DIO_5`、`GP4`、`PA1`、`PB.5`、`PC13-TAMPER-RTC`、`(PCINT23/AIN1)PD7`、`PTB2`、`RB15`、`P1.0/T2`、`P13`。芯片自己有名叫 `SCL` 或 `SDA` 的专用脚时不看名字：I2C 扩展芯片的输出脚都叫这种名字，AW9523 是恒流输出，PCA9555 不是。不看引脚类型：`.enet` 网表里没有。不看一颗芯片带几颗 LED：驱动芯片可以只带一颗，单片机也可以带很多。

分类器原来让描述优先于 `U` 位号，`LED驱动` 里的 `LED` 把驱动芯片分成了 LED。现在「LED（或发光二极管）… 驱动 / 控制 / 调节 / driver / controller / regulator」是 IC（`驱动电流`、`驱动电压` 是 LED 自己的参数，除外），R008 等 IC 规则因此也会看这些芯片。

R056 估电流用同一个找法，电阻和 LED 相接的网络上还有 IC 引脚时不估：那颗是采样电阻，电流由 IC 定，拿它按欧姆定律算，一颗 0.1Ω 会报成上万毫安。

实测（2027-01-02，Windows，Node 24.10），改前改后 standard 与 strict 结果相同：

| 网表 | LED 数 | R013 P1 | R013 待确认 |
|---|---|---|---|
| `tests/fixtures/projects/ne555.enet` | 0 | 0 → 0 | 0 → 0 |
| `testcases/01-mcu-sht40-board/fixtures/export/board.enet` | 1（串了电阻） | 0 → 0 | 0 → 0 |

这两份网表碰不到新行为，行为由小网表测试守。官方 4 层板没有用新规则重跑；按嘉立创库里 HT16K33 的引脚名造了一块同样大小的矩阵（2 颗芯片、256 颗 LED）：P1 0 条，待确认 2 条。

真实器件的引脚名和描述（2027-01-02，数据来源：嘉立创EDA/EasyEDA官方库，https://lceda.cn/ 、https://easyeda.com ）：每颗芯片的每个信号脚各接一颗不带电阻的 LED，跑整条规则。

| 样本 | 只有名单时（0003） | 现在 |
|---|---|---|
| 206 颗 LED、数码管驱动芯片，有误报 P1 的 | 190 颗（其中 113 颗把芯片自己当成 LED） | 7 颗，都是 `VOUT`、`VIO` 这类电源名的脚被样本接了 LED |
| 40 颗自带驱动的 RGB 灯珠，被报 P1 的 | 33 颗 | 0 颗 |
| 176 颗单片机和无线模块的 4325 个 I/O 脚，报 P1 的 | 4325 个 | 4227 个，其余 98 个待确认 |

### 引擎版本常量

#300 换基线时 `ENGINE_VERSION` 保持 `0.0.2+nexteda.1`；0007 增删了规则，改为 `0.0.2+nexteda.2`；0008 改了电压解析，R056 等规则的结果会变，改为 `0.0.2+nexteda.3`；0010 增加 R064、R065，改为 `0.0.2+nexteda.4`；0012 增加 R066，改为 `0.0.2+nexteda.5`；0013 改了 R013、R056 和分类器，改为 `0.0.2+nexteda.6`。上游 `e025efc` 没有改版本号（`SKILL.md` 仍是 0.0.2，`CHANGELOG.md` 记在 Unreleased 下）；`nexteda.N` 表示本仓库补丁层的修订，那次补丁的行为没变（只是重新落位和编号），所以不加一。以后补丁的行为有变（增删规则、改严重度）才加一。引擎来自上游哪个提交，看 `UPSTREAM.json`，不靠版本号：同一个版本号下，规则结果相同，报告和审查包随上游提交变化。

## 复核「上游 + 补丁 = 当前文件」

```bash
node plugins/review-schematic/tools/verify-upstream.mjs            # 离线：补丁链与磁盘文件的 blob 号逐步对得上（CI 里跑）
node plugins/review-schematic/tools/verify-upstream.mjs --online   # 联网：取上游提交，依次 git apply，再与本目录逐字节比对
node plugins/review-schematic/tools/verify-upstream.mjs --online --upstream-dir <上游克隆>   # 同上，从本地克隆取
```

离线检查不需要网络：每个补丁带完整的 blob 号，从 `UPSTREAM.json` 里的上游 blob 号出发，每一步的改前号必须等于上一步的改后号，最后一步的改后号必须等于磁盘文件的 blob 号；多出来、少掉或被手改过的文件都会报错。`--online` 才能证明起点确实是上游那个提交，所以没有放进 CI：它要访问 GitHub，网络抖动或上游仓库改名、删库会让与本改动无关的 PR 变红。升级上游版本、改补丁时手动跑一次。

## 已知局限

- **R013 的待确认里会有真错误**：74HC595、ULN2003、I2C 扩展芯片这类不限流的芯片直接带 LED，以前报 P1，现在是待确认。引脚按功能、序号命名或连写的单片机（`TXD`、`D13`、`1`、`PA1USART2_RTS`、`AON_GPIO_3`）同样只问不报；自己有专用 `SCL`、`SDA` 脚的单片机（CC2541）也是。
- **R013 看不到位号不是 `LED` 开头、描述里也没写 LED 的灯**：分类成 `diode` 或 `ic`，不判（上游行为）。
- **R013 认不出的开关断了路就当没有电阻**：三极管、MOS 的引脚名不是 C / E、D / S 时走不过去，发射极或源极的电阻看不见，会报 P1。
- **功率灯珠的散热焊盘接地、又在高边经 MOS 供电时**，和缺了一路电阻的共阴双色灯在网表上一样，报 P1。
- **R043（光耦输入侧）仍用原来的找法**：输入网络上的任一电阻都算，下拉电阻也算（没有改）。
- **「开关频率」只排除了这一个词**：`开关电源`、`开关稳压器` 等含「开关」但不是开关器件的描述没有处理。
- 稳压器 CE 脚悬空时，上游本来就不报 R034（引脚名 `CE` 没被识别），与这些补丁无关。

## 上游更新后

1. 在上游新提交的检出里，按 `UPSTREAM.json` 的文件清单取文件，依次 `git apply --3way patches/*.patch`（检出里要有上游的历史，三方合并才找得到旧 blob）；哪个补丁冲突，说明上游改了同一处，要人工对照。
2. 改好后用 `git diff --full-index` 重新生成各补丁，更新 `UPSTREAM.json` 的提交号与 blob 号，以及被改文件顶部 `Modified by NextEDA from …@<提交>` 里的提交号。
3. 改了任何文件，都要重算 `nexteda-plugin.json` 的 `contentSha256`（`cargo run --locked --quiet -p nexteda-host -- plugins plugins` 报错时会给出实际值）。
