# NextEDA

> #嘉立创EDA AI生态热身赛

**让每个人都能拥有一支世界一流的 AI 硬件研发团队。**

*NextEDA: a world-class AI hardware engineering team for everyone — from idea, existing design, or physical board to working hardware.*

> 说明：产品名称为 **NextEDA**，“嘉立创EDA”仅用于功能描述。v0 历史代码、旧 M0–M11 路线与决策记录已于 2026-12-14 封存至 Git tag `archive/v0-legacy`，当前主干为清零重启后的 **v2 架构**（[docs/架构设计.md](docs/架构设计.md)）。

## 项目简介

NextEDA 的目标是把一块板子负责到真能用：每个结论都有实测或独立检查作证，以后改版也接得上（做什么、先不做什么见[定位与取舍](docs/架构设计.md#定位与取舍)）。

它面向真实硬件产品交付，采用**无全局 IR**的四层极简桌面架构（详见 [docs/架构设计.md](docs/架构设计.md) 与 [docs/插件规范.md](docs/插件规范.md)）：

- **L1 · Electron 桌面工作台（「石墨 · 沉金」/ Material 3）**：对话是主入口，首页是一个输入框和做过的板子；有图或检查结论时右边分出原理图、PCB、外观、物料、检查五页，项目信任、导出、工程状态和插件收在顶栏的项目菜单里。内置 Agent 运行于独立 `UtilityProcess`，经 `MessagePort` 与渲染进程直连（#229、#331）。
- **L2 · TS / Node Agent 编排运行时**：直接采用 Claude、OpenAI、Gemini 官方 SDK（用户自带密钥），以**主程负责制 + 按需专项/独立复核子 Agent**运作；允许受信任工程内高自由度执行本机脚本复算（只读/不可信模式彻底禁用 shell），写原生 EDA 工程（含可能连工程一起删掉的命令）、联网外发和下单付款强制弹决策卡，macOS、Linux 上删改普通文件也弹。
- **L3 · Rust 薄工程宿主（标准 MCP Server）**：内外 Agent（桌面内置团队与 Claude Code / Antigravity 等外部 Agent）共用同一标准 MCP 入口；负责开放项目目录保护（单写者锁、按范围隔离工作副本、写后重开回读、未知结果不重放、审计日志、防竞态增量 SHA-256 指纹）与**插件宿主**（清单验签 + MCP 防投毒）。
- **L4 · 可插拔生态**：纯数据包 / Skill 包（`pack`）、受控独立进程插件（`process`，标准 MCP）和编译成一个文件、三个系统通用的 `wasm` 插件（#585）。嘉立创 CLI 适配器先行；KiCad 9 第二家，等嘉立创走通再做；各自原生独立工作、不做跨 EDA 互审。用户自己写的、从插件市场装的插件都走同一套清单和权限。

## 当前状态

**v2 四层已接通：桌面端经独立的 Agent Worker 连上运行时，运行时连上工程宿主，宿主拉起并代理 12 个带工具的插件（嘉立创、审图、手册抽取、制造文件对账、阻抗、仿真、上电清单、两个仪器、库存价格、经验库、助手自写的检查），并加载 5 个数据包和一个 3D 预览页。真实云端模型对话尚未实测（还没有用 API Key 跑过），端到端出板尚未跑通。** 本文件只记录已实测的能力，不虚构未实现的功能：

- **Rust 工程宿主与插件 SDK（`crates/host`、`crates/plugin-sdk`）**：已实现非阻塞标准 MCP stdio 服务、零侵入只读模式（运行态落应用缓存）、`.nexteda/` 排他锁与人机交接球权、`racy-clean` 增量指纹、按范围工作副本四步事务、追加审计与证据日志、交付包导出、插件 `nexteda-plugin.json` 权限约束与 SHA-256 内容防篡改校验、插件工具命名空间与 `tools/list` 哈希钉住；信任类操作（转正工作副本、收回交接权、钉住插件工具）经 MCP elicitation 由人确认（#245、#246）；拉起并代理进程插件（#265、#267、#273）：环境变量只留白名单、整棵进程树随插件回收、钉住相符才暴露和转发、每次调用分配新的运行目录、运行文件在打开后的句柄上核对位置（#248、#269）。
- **证据（`crates/evidence`、`crates/host`）**：结论和工具回执各自签名，手写或改过的不算数；结论绑着工具当时读的文件，文件变了就过期；每条需求看得到靠什么、缺什么；交付包离开 NextEDA 也能用 Python 核对（#452、#588，见 [证据体系重构](docs/证据体系架构重构.md)）。
- **插件市场（`crates/pkg`）**：从文件夹、zip 或签了名的目录装插件，装之前出确认卡，Windows 上装来的插件跑在系统容器里；默认带官方目录，可以移除（#447、#449、#579，见 [插件市场](docs/插件市场.md)）。界面还没做。
- **TS Agent 编排运行时（`packages/agent-runtime`）**：已接通 Claude、OpenAI、Gemini 官方 SDK 与自定义兼容端点，统一 `usage` 口径、流式与 `AbortSignal`、Doom-Loop 熔断、本机命令审批与宿主球权联动；上下文与缓存（#237）：提示缓存默认开、请求前缀逐字节稳定（#278），超过 8 KiB 的工具结果落盘只留摘要（#276），按水位折叠成交接单（#283），`project.md` / `decisions.md` / `verification.md` 锚定进系统提示（#284），技能包目录进系统提示、正文按需读（#303）；离线测试通过，已跑在桌面端的 Agent Worker 里；真实云端调用待补。
- **嘉立创 CLI 原生适配器（`plugins/eda-jlceda`）**：编成 WebAssembly，由宿主替它起官方命令行，和别人的插件一样（#579）。读板、选型搜索、画原理图和 PCB、规则检查、渲染、导出制造文件；改动在副本上做，重开回读对得上才交，语义 Diff 随结果返回。工具清单见 [`tool-surface/eda-jlceda.json`](tool-surface/eda-jlceda.json)。新版客户端按用到的接口逐个比对，变了的只停用用到它的工具（#232）。改成 WebAssembly 之前在 Windows 国内版 `4.1.123.e61f456f` 与 `4.1.128.eafc08c8` 真机实测过；这一版还没在真机上跑过。
- **Electron 桌面工作台（`apps/desktop`）**：已清理旧 v0 mock 核心与孤立核验/能力页，保留「石墨 · 沉金」视觉系统与安全边界（`contextIsolation`、`sandbox`、严格 CSP），落地 v2 外壳（对话为主，右侧图和检查结果），`packages/agent-runtime` 已接入独立的 Agent Worker 进程（崩溃不拖垮窗口、可一键重启）；右侧对话栏能流式对话、停止、崩溃后恢复（#268）；模型与密钥设置，密钥用系统加密保存在本机（#270）；打开项目文件夹，默认只读、显式信任才可写，连接工程宿主，需要人确认的操作出决策卡（#274）。界面显示宿主给的工程状态、证据和插件，助手记证据后推送刷新（#280）；助手回复按 Markdown 渲染，工具调用显示一句话摘要（#285）。转正决策卡附上嘉立创改图的语义 Diff 和改前改后渲染图（#309，用假嘉立创插件验证）；第一次打开时有「开始之前」指引（缺模型密钥、没开项目、嘉立创专业版没装或版本不认识，各给下一步；嘉立创要打开项目后才检查），设置里能看第三方许可声明（#321，用假嘉立创插件验证）。
- **原理图审查引擎（`plugins/review-schematic`）**：引入嘉立创官方 `easyeda-schematic-review-skill`（`e025efc`，已含我们提交并被合并的 5 项修复）的离线网表审查引擎，叠加本仓库的 11 个补丁（见该目录 `PATCHES.md`）；已封装为 MCP 服务：`schreview_run`（可以直接收嘉立创导出的整个文件夹；默认 `rules` 模式跑标准规则集的全部确定性规则，不要模型；`quick` 是其中 14 条的子集；标准 / 严格模式另出 AI 审查包）与 `schreview_merge`（按运行编号接上一次的运行，合并模型的发现并出报告），在 Node 权限模式下由宿主拉起和代理（#272、#273、#233）；模型逐包审查的真实质量还没有用真实模型跑过。
- **其他进程插件（`plugins/`）**：器件手册参数抽取 `datasheet-extract`（WebAssembly，SHA-256 锁定的 PDF，双引擎抽表，#292）、制造文件独立对账 `mfg-check`（Gerber / 钻孔 / BOM / CPL / 网表，#290；从 Gerber 还原铜皮查短路、断路，#234）、受控阻抗 `impedance-check`（2D 场求解与嘉立创 4 层叠层，#291）、ngspice 仿真 `sim-ngspice`（静态预检后批处理运行，#294）、首次上电清单与实测比对 `bringup`（#378，见 [上电与实测回填](docs/上电与实测回填.md)）、SCPI 仪器 `dev-scpi`（WebAssembly，网口万用表、电源和示波器，**真机未验证**，#297，见 [SCPI 仪器插件](docs/SCPI仪器插件.md)）、UT61E+ 万用表 `dev-ut61eplus`（WebAssembly，**真机未验证**，#298，见 [UT61E+ 仪器插件](docs/UT61E+仪器插件.md)）、库存和价格 `supply-jlcpcb`（WebAssembly，**没有接口密钥，联网调用未验证**，见 [库存价格](docs/库存价格.md)）、运行助手自己写的检查 `script-check`（#627，见 [证据链](docs/证据链.md)）。2026-12-22 在 Linux（Node 26）上经真实宿主钉住并各调用一次，4 个插件都经宿主返回了自己的结果；`sim-ngspice` 在没装 ngspice 的机器上报「找不到 ngspice」，仿真本身在 CI 的真 ngspice 任务里跑。
- **数据包（`plugins/pack-*`）**：`pack-jlceda-basics`、`pack-mcu-hardware-skills`（6 份小型 MCU 工程技能、12 条反例）、`pack-stackup-jlcpcb`（嘉立创 4/6 层标准叠层与 DFM 限值）、`pack-schematic-review`（原理图审查方法与上游规则目录、审查清单、提示词，#365）、`pack-scpi-instruments`（SCPI 仪器档案，未经真机验证），经宿主校验加载、`pack_read` 读取（#254、#257）。试用中的经验包放在 `packs-trial/`（`pack-jlceda-behaviors`，嘉立创实际行为），默认不加载，有包/无包对照证明有用后才移进 `plugins/`，见 [经验包](docs/经验包.md)。
- **Windows 安装包（`apps/desktop/scripts`、`release.yml`）**：NSIS 出包、随带宿主、插件与 Node 26，`windows-latest` 上预演过出包、静默安装与卸载（#293、#295）；干净 Windows 11 真机走查未做。
- **测试用例（`testcases/`）**：统一运行器 `node testcases/run.mjs` 经真实宿主调用插件，输出逐项对照表与 `result.json`（#302）；7 个真实硬件评测用例（`01`–`07`）的离线部分均已接进运行器、在 CI 跑：用例 1（MCU 温湿度小板，合成板，画图一步未验证，#311）、用例 2（降压模块 `ngspice` 仿真，#320）、用例 3（LDO 过热隐患，#304）、用例 4（上电清单与模拟读数比对，实板部分未做，#378）、用例 5（注入错误，#306）、用例 6（四层板受控阻抗，#319）、用例 7（六层 ESP32-P4 USB 2.0 HS 受控阻抗、回流与厂方改线宽回读复核，含过孔按时间等长、TDR 与实板枚举标 `unverified`，#690）；多厂商运行记录的格式与对照命令已就绪，还没有真实模型记录（#316）；离线多模型适配回归样例 `t1-model-adapter` 在 CI 运行。

详细状态与实测证据见 [docs/验收表.md](docs/验收表.md)。对照赛事官方要求逐条核对的结果与提交前待办见 [docs/参赛提交核对清单.md](docs/参赛提交核对清单.md)。

## 安装步骤与运行命令

以下基础命令在 Windows 11 上实测通过；macOS、Linux 与最终用户预编译安装包均未验证。

### Rust 工程宿主与嘉立创适配器测试

```powershell
cargo test --locked
cargo run --locked --quiet -p nexteda-host -- --version
node scripts/build-plugins.mjs          # 把我们自己的插件拼到 target/plugins
cargo run --locked --quiet -p nexteda-host -- plugins target/plugins
node --test plugins/eda-jlceda/tests/single_units.cjs
```

### Electron 桌面外壳

```powershell
pnpm install --frozen-lockfile
pnpm -C apps/desktop lint
pnpm -C apps/desktop typecheck
pnpm -C apps/desktop test
pnpm -C apps/desktop build
pnpm -C apps/desktop exec playwright test
```

从源码启动桌面窗口（编插件要装 [LLVM](https://releases.llvm.org) 并把 `clang` 放进 PATH，经验库里的 SQLite 是 C 写的；用安装包的人不需要）：

```powershell
node scripts/build-plugins.mjs
pnpm -C apps/desktop build
pnpm -C apps/desktop exec electron .
```

Agent 跑在独立的 `UtilityProcess` 里（#229）。模型和密钥在顶栏右侧的齿轮「模型与密钥」里设置，密钥用系统加密保存（Windows 是 DPAPI），渲染层拿不到。开发和测试时这些环境变量能覆盖设置页（项目平时点顶栏的「打开项目文件夹」，默认只读，信任后助手才能运行本机命令；要连工程宿主，先 `cargo build -p nexteda-host`）：

```powershell
$env:ANTHROPIC_API_KEY = "<你的密钥>"                    # 其他厂商用各自的变量名，见 docs/Agent运行时.md
$env:NEXTEDA_MODEL = "anthropic/claude-sonnet-5-6"      # provider/model#effort，默认即此
$env:NEXTEDA_PROJECT_DIR = "D:\my-board"                 # 可选：项目目录（平时点顶栏的「打开项目文件夹」）
$env:NEXTEDA_TRUST = "1"                                # 可选：信任这个项目，放开本机命令、会话落到 .nexteda/sessions
$env:NEXTEDA_BASE_URL = "http://127.0.0.1:3425"         # 可选：网关
$env:NEXTEDA_DATA_DIR = "D:\nexteda-data"               # 可选：经验库、装的插件、手册缓存放哪，默认 %USERPROFILE%\.nexteda-data
```

### 原理图审查引擎

```powershell
node --test "plugins/review-schematic/tests/*.test.mjs" "plugins/review-schematic/tools/*.test.mjs"
node plugins/review-schematic/tools/verify-upstream.mjs
```

### 其他插件、数据包与 Agent 运行时

```powershell
cargo test --locked -p nexteda-datasheet
cargo test --locked -p nexteda-sim-ngspice --test offline_tests
node --test "plugins/mfg-check/tests/*.test.mjs" "plugins/mfg-check/mcp/*.test.mjs"
node --test "plugins/impedance-check/tests/*.test.mjs" "plugins/impedance-check/mcp/*.test.mjs"
node --test "plugins/pack-mcu-hardware-skills/tests/*.test.mjs"
node --test "plugins/pack-schematic-review/tests/*.test.mjs"
pnpm -C packages/agent-runtime test
```

### 测试用例运行器

```powershell
cargo build --locked -p nexteda-host -p nexteda-wasm -p nexteda-run  # 运行器经真实宿主调用插件，插件由它自己编
node --test "testcases/lib/*.test.mjs"
node testcases/run.mjs all --offline          # 跑已接入用例的离线部分；有失败项退出码为 1，未验证项不算通过
```

### 离线模型适配回归样例（T1）

```powershell
python -I testcases/t1-model-adapter/build.py --check
python -I testcases/t1-model-adapter/check.py all
```

## 仓库结构

| 目录 | 职责 |
| --- | --- |
| `crates/` | Rust 薄工程宿主（`nexteda-host`）、存取服务密钥的独立程序（`nexteda-cred`，由宿主启动）、安装和检查插件的独立程序（`nexteda-pkg`，由宿主启动）、共用的 Ed25519 和 DSSE 签名库（`nexteda-crypto-ed25519`）、结论和回执的签名存取（`nexteda-evidence`）、命令护栏和插件隔离（`nexteda-sandbox`）、运行 WASM 插件的独立程序（`nexteda-wasm`，由宿主启动）、代插件起电脑上程序的独立程序（`nexteda-run`，由宿主启动）、代插件连仪器的独立程序（`nexteda-device`，由宿主启动）与插件 SDK（`nexteda-plugin-sdk`） |
| `plugins/` | 数据包 `pack-jlceda-basics`、`pack-mcu-hardware-skills`、`pack-stackup-jlcpcb`、`pack-schematic-review`、`pack-scpi-instruments`；页面 `view-3d`；进程插件 `eda-jlceda`、`review-schematic`、`datasheet-extract`、`mfg-check`、`impedance-check`、`sim-ngspice`、`bringup`、`dev-scpi`、`dev-ut61eplus`、`supply-jlcpcb`、`experience-library`、`script-check` |
| `packs-trial/` | 试用中的经验包（`pack-jlceda-behaviors`）：宿主和安装包默认不加载，对照证明有用后移进 `plugins/`（#373） |
| `packages/` | TS / Node Agent 编排运行时（`agent-runtime`） |
| `testcases/` | 用例运行器（`run.mjs`）、验收与回归硬件用例（用例 1–7）及多模型适配样例（T1） |
| `apps/desktop/` | Electron 桌面工作台（主程对话 + 图和检查结果） |
| `design/` | 视觉设计语言、设计令牌与 Logo |
| `docs/` | v2 架构设计、插件规范、工程约定、验证命令、验收表、[插件开发指南](docs/怎么写一个插件.md)、[插件市场](docs/插件市场.md)与模块踩坑 |

## 多智能体协作

本项目由 **Antigravity**、**Claude Code** 与仓库维护者协作开发，具体任务与模块归属由维护者按需指定，共同遵循 [AGENTS.md](AGENTS.md) 与 [docs/ENGINEERING.md](docs/ENGINEERING.md)。所有提交与 PR 均记录 `Agent:` 与 `Model:` trailer。

## 开源协议

- **核心代码、插件 SDK 与接口规范**：Apache-2.0
- **插件脚手架模板**：MIT-0
- **知识包与参考板数据**：CC BY 4.0（使用其生成的硬件设计与制造文件不附带协议或署名义务）

Apache-2.0 全文见根目录 [LICENSE](LICENSE)。知识包（`plugins/pack-jlceda-basics`、`plugins/pack-mcu-hardware-skills`、`plugins/pack-stackup-jlcpcb`、`packs-trial/pack-jlceda-behaviors`）在清单里声明 `CC-BY-4.0`；引入的嘉立创审图引擎和它的方法数据包保留上游的 `LICENSE` 与 `NOTICE`，在清单里声明 `Apache-2.0`（`plugins/review-schematic/`、`plugins/pack-schematic-review/`）；Node 插件脚手架样例见 [`examples/plugins/minimal-node/`](examples/plugins/minimal-node/)（MIT-0），开发与上架流程见 [docs/怎么写一个插件.md](docs/怎么写一个插件.md) 与 [docs/插件市场.md](docs/插件市场.md)。
