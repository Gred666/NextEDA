# 补丁说明

本目录的引擎是 [`easyeda/easyeda-schematic-review-skill`](https://github.com/easyeda/easyeda-schematic-review-skill) `9484359980a6dd3aecb414023eaea65cf0cb7c18`（Apache-2.0）的修改版：上游文件原样取入，再按序叠加 `patches/` 里的补丁。方案与证据见 [原理图审查规则包](../../docs/原理图审查规则包.md)（#233、#239）。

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

它们的回归测试是上游 `tests/rules.test.mjs` 里的 8 项（A 2 项、B 1 项、C 3 项、E 2 项），不再在本目录重复。原先为 A、B、C、E 写的 `bom-utf16`、`classify-switching-frequency`、`r013-led-resistor`、`r050-explicit-value` 四个测试文件已删：断言与上游的相同，只有 E 的「网表侧两个显式值不同仍报 P1」上游没有，它已由 `recall.test.mjs` 的 R050 样例覆盖。

## 补丁清单

D 是我们自己的校准取舍，其余是本仓库的形态需要，均不提上游。

| 编号 | 内容 | 目的与证据 |
|---|---|---|
| 0001 | 补上 `tests/rules.test.mjs` 里被合并弄丢的三处 `});` | **上游 `9484359` 的这个文件语法错误，`node --test` 直接报 `Unexpected end of input`，83 项测试一项都跑不起来。** 2026-12-16 把 `main` 合进 PR #4 分支的那次合并提交（`502c83c`，作者 EasyEDA@Support，提交者 GitHub，即网页上解决冲突）里，三个相邻测试块丢了结尾，此后的 `1b3b8c8`、`ef98b42`、`39972eb`、`9484359` 都带着它；我们提交的四个原始提交里该文件都能解析。补丁只补三个 `});` 和空行，不改任何断言。上游修好之后删掉本补丁即可 |
| 0002 | 删除 Bridge、`cli`、`live` 采集 | NextEDA 只在宿主隔离副本上操作，不直连用户原工程：实测 `lceda-pro open --headless true` 之后原工程由 CRLF 变 LF，2633 B 变 2538 B（方案 2.3 实测三）。`review.mjs` 只收 `--netlist`，`--source cli` / `live` 直接报错；删去 8 个只测这些采集器的 `test()`；新增 `no-collectors.test.mjs` 守住：脚本里不出现 `bridge`、`run-api-gateway`、`lceda-pro`、`invoke` 等字样 |
| 0003 | 引擎版本写成常量 `0.0.2+nexteda.1` | 上游从 `SKILL.md` 读版本，该文件不随包（它与知识包一起进 Layer 1 数据包）；不改的话报告和清单里的版本是 `unknown`，无法溯源 |
| 0004 | D：R013 加 LED 驱动芯片名单 | 4 层板是 16×16 LED 矩阵，256 颗 LED 的行列线接在 2 颗 HT16K33 上，扫描与限流在芯片内，本来就不串电阻。上游报 256 条 P1 全是误报。名单内芯片驱动的 LED 不报 P1，改为每颗驱动芯片一条待确认问题，不静默放过。名单是原型，**没有逐项对照数据手册**。名单外的芯片、只共用电源脚的芯片仍按上游报 P1。这是严重度校准，不是 bug，不提上游 |
| 0005 | 报告首部写明证据来源与「规则通过不等于整机可用」；`report.json` 的每条发现带 `evidenceSource` | 方案 3.5：规则与 DRC 的发现是 `tool`，模型判断是 `inference`，其余 `unverified`。规则通过只表示网表层面没有触发已知模式。中英文各一份，HTML 无外链有测试 |
| 0006 | 召回样例与「无证据的 AI 结论被拒收」测试 | 只加测试。LED 直跨电源、GPIO 直驱 LED、缺 I2C 上拉、同一料号两种阻值、USB-C CC 缺下拉都仍报 P1，正样例不报 |
| 0007 | `review.mjs` 导出 `commandRun`、`normalizeOpts`、`CliError`；设了 `globalThis.__nextedaReviewEmbedded` 时不跑命令行 `main()` | 宿主经 MCP 调用引擎（`mcp/server.mjs`）。`--permission` 下不给起子进程的权限，所以入口在同一进程里调用上游的流水线，而不是另起 `review.mjs`；上游模块一导入就跑 `main()` 并往 stdout 打印，会混进 MCP 消息。命令行行为不变，111 项原有测试照过 |

### 与上一版（基于 `9158d0e`）的差别

- 补丁由 9 个减到 6 个：A、B、C、E 四个补丁转为上游代码；新增 0001（上游测试文件语法修复）。
- 重新生成的补丁在 4 层板上输出与上一版逐字节相同的 `lint.json`（288 条发现、8 条待确认问题）。
- 上一版 0001 删采集器时，把与之粘在同一行的 `merge: a distinct AI finding sharing only components is not swallowed` 一并删掉了（说明里写删 8 项，实际删了 9 项）。这一版只删 8 个 cli / 采集器测试，该测试保留。
- 0004 多了一项测试：驱动芯片的电源脚接在 LED 信号网络上时不能隐藏 R013（原先去掉 `!isPowerOrGroundPin` 这一判断没有任何测试失败）。

### 引擎版本常量不变

`ENGINE_VERSION` 仍是 `0.0.2+nexteda.1`。上游把 A、B、C、E 合并后没有改版本号（`SKILL.md` 仍是 0.0.2），而对同一输入，本插件现在与上一版输出逐字节相同，行为没变；`nexteda.N` 表示本仓库补丁层的修订，补丁层从未发布过，所以这一版仍是第一版。以后补丁的行为有变（增删规则、改严重度）才加一。引擎来自上游哪个提交，看 `UPSTREAM.json`，不靠版本号。

## 复核「上游 + 补丁 = 当前文件」

```bash
node plugins/review-schematic/tools/verify-upstream.mjs            # 离线：补丁链与磁盘文件的 blob 号逐步对得上（CI 里跑）
node plugins/review-schematic/tools/verify-upstream.mjs --online   # 联网：取上游提交，依次 git apply，再与本目录逐字节比对
node plugins/review-schematic/tools/verify-upstream.mjs --online --upstream-dir <上游克隆>   # 同上，从本地克隆取
```

离线检查不需要网络：每个补丁带完整的 blob 号，从 `UPSTREAM.json` 里的上游 blob 号出发，每一步的改前号必须等于上一步的改后号，最后一步的改后号必须等于磁盘文件的 blob 号；多出来、少掉或被手改过的文件都会报错。`--online` 才能证明起点确实是上游那个提交，所以没有放进 CI：它要访问 GitHub，网络抖动或上游仓库改名、删库会让与本改动无关的 PR 变红。升级上游版本、改补丁时手动跑一次。

## 已知局限

- **0004 的名单未验证**：HT16K33、TM16xx、MAX7219/7221、IS31FL、TLC59xx、LP50xx 等没有逐项对照数据手册。
- **描述里有 `LED驱动` 的 `U` 类器件会被分类器当成 LED**：上游的分类规则里，`U` 前缀的通用 IC 在描述给出具体类别时描述优先，而 `\bled\b` 会匹配 `LED驱动`，该芯片自己就被 R013 当成一颗没有电阻的 LED（用小网表复现过）。没有修，它不在 A–E 范围，也没有对应的上游 issue。0004 里按描述识别驱动芯片的分支，对这种写法也无效，对 `点阵驱动`、`数码管驱动` 有效。
- **R013 仍把对地的下拉电阻当串联电阻**：LED 信号网络上有下拉电阻时会被当成限流电阻，没有修，也没有量它的影响。
- **「开关频率」只排除了这一个词**：`开关电源`、`开关稳压器` 等含「开关」但不是开关器件的描述没有处理。
- 稳压器 CE 脚悬空时，上游本来就不报 R034（引脚名 `CE` 没被识别），与这些补丁无关。

## 上游更新后

1. 在上游新提交的检出里，按 `UPSTREAM.json` 的文件清单取文件，依次 `git apply --3way patches/*.patch`；哪个补丁冲突，说明上游改了同一处，要人工对照。上游若修了 `tests/rules.test.mjs` 的语法，0001 会冲突或变成空补丁，删掉它并重新编号。
2. 改好后用 `git diff --full-index` 重新生成各补丁，更新 `UPSTREAM.json` 的提交号与 blob 号。
3. 改了任何文件，都要重算 `nexteda-plugin.json` 的 `contentSha256`（`cargo run --locked --quiet -p nexteda-host -- plugins plugins` 报错时会给出实际值）。
