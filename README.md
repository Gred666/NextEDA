# NextEDA

> #嘉立创EDA AI生态热身赛

**每个决定都有出处，从需求对话到通电成板的嘉立创EDA 硬件设计 Agent。**

设计文档和器件手册双重核验 · 插件化：知识包、WASM、子进程

*NextEDA: every decision has a source. The hardware-design agent for EasyEDA Pro, from requirements to a board that powers on.*

> 说明：产品名称为 **NextEDA**，“嘉立创EDA”仅用于功能描述（[D28、D48](docs/决策记录.md)）。

## 项目简介

NextEDA 面向真实硬件工程流程，核心原则是**模型出方案，规则判对错**（[D39](docs/决策记录.md)）。整个系统由三部分构成（详见 [docs/架构设计.md](docs/架构设计.md)）：

- **设计数据**：从嘉立创EDA 工程抽取的只读快照（分块哈希）、基于 SQLite 的事实图（关联器件、网络、带页码的手册事实、踩坑条目与规则），以及结构化设计文档与需求追溯表。
- **核验引擎与规则包**：所有电气、工艺、几何、贴装与安全检查均以纯函数规则包运行，结果严格区分**通过 / 失败 / 数据不足 / 不适用**四态（缺数据不得当作通过），统一经签核闸门输出报告；模型复查最高只到警告，不替代确定性规则（[D39](docs/决策记录.md)、[D46](docs/决策记录.md)）。
- **出方案的模型**：采用 Electron 桌面端 + Rust 核心 + Python 侧车架构，支持 Claude、OpenAI、Gemini 多模型按角色协作与跨厂商互审，分歧按核验结果与手册页码证据裁决（[D15](docs/决策记录.md)、[D46](docs/决策记录.md)、[D47](docs/决策记录.md)）。嘉立创接入只走桌面客户端官方 CLI（`lceda-pro` / `easyeda-pro`，目标最低版本 4.1.118），每次写入均回读核对（[D15](docs/决策记录.md)、[D19](docs/决策记录.md)、[D34](docs/决策记录.md)）。

### 目标与边界

**目标**
- 先与用户对话理清需求并生成可核验的结构化设计文档（`design.md`）和需求追溯表，全流程以其为锚。
- 按立创料号与器件手册选型，提取的关键参数保留最小/典型/最大值、条件与页码出处，经用户确认后落图。
- 通过嘉立创EDA 官方 CLI 读写工程，绘制原理图和 PCB，并叠加官方 ERC/DRC、嘉立创工艺包与自有几何规则核验。
- 在本机通过 `ngspice` 独立进程开展电源与关键电路的角点/瞬态仿真，模型分级标注，不用理想模型冒充核验。
- 备好 PCB 与 SMT 生产文件及下单参数依据，输出极性件对照图与首次上电测试计划；登录、领券与付款始终由用户完成。
- 积累可复用的电工踩坑知识库（支持单向镜像到 Obsidian）与三层可核验插件体系（知识包 / WASM / 独立进程）。

**边界**
- 射频、高速（8 层以上/DDR/HDI）、精密模拟前端，以及 PCB 级 SI/PI/EM 场求解不写入核心，作为外部插件扩展。
- 不追求“一句话出板”，原理图冻结、布局冻结、豁免审批与下单前必须人工确认。
- 绝不替用户登录、领券、付款或提交任何订单（[D10](docs/决策记录.md)、[D21](docs/决策记录.md)）。
- 不生成产品业务固件，仅基于最终网表生成引脚表与上电自检固件。

## 当前状态

**开发中。M0（嘉立创官方 CLI 操作链路）已完成，M1（核心与插件宿主）进行中。** 桌面安装包能装、能启动；对话界面目前只能接 mock 核心演示，真核心还不处理对话，所以还没有面向用户的端到端设计功能。

- 已完成架构设计（[docs/架构设计.md](docs/架构设计.md)）、决策记录（[docs/决策记录.md](docs/决策记录.md)）与工程约定（[docs/ENGINEERING.md](docs/ENGINEERING.md)）。
- M0 的官方 CLI 链路已实测打通，正在推进 M1：
  - 核验引擎骨架已用手写快照验证；
  - 工程数据模型（IR）、EDA 端口、内存假适配器的一致性测试已合入，推导器接口在审；
  - 事件日志、权限代理、调度器和模型路由还没开工（#134）。
  - 各里程碑的实测进展与证据见 [docs/验收表.md](docs/验收表.md)。
- 桌面端界面 2026-12-10 按 Material 3 重新设计（「石墨 · 沉金」，见 [design/设计.md](design/设计.md)）：对话页和图标已合入，核验面板在收尾。
- 本文件只记录已实测的能力，不虚构尚未实现的功能或指标。

## 安装步骤与运行命令

现状（2026-12-11 更新，命令均在 Windows 11 上实测）：

- **M0 已完成**：Rust 核心经嘉立创EDA 官方 CLI 建隔离工程、写入后重开回读、导出并核对制造文件，这些都由核心的集成测试驱动，需要本机装好嘉立创EDA 客户端，命令和证据见 `docs/VERIFICATION.md`「Rust 核心」。还没有给最终用户的命令行入口。
- **桌面端**：安装包能装、能启动，见下面的「桌面端」小节。对话只能接 mock 核心演示；安装包不带 mock 核心，演示要从源码跑。
- **Rust 核心**：在仓库根目录跑 `cargo run --locked --quiet -p nexteda-core -- --version`，输出 `nexteda-core 0.1.0`（Rust 1.96.0 实测）。核心已能完成握手，并回答「当前工程」和「核验报告」两种查询，但还不处理对话（对轮次请求回 `-32601`），也还没有工程登记。桌面端用 `--core=<核心可执行文件>` 接真核心时，标题栏显示版本，核验面板显示「还没有工程，没法核验」（2026-12-10 Playwright 实测，见 `docs/验收表.md` 桌面端一行）。
- **Python 侧车**：骨架已合入（[#88](https://github.com/Gred666/NextEDA/pull/88)），能做 stdio 握手和 ping。在 `sidecar/` 下跑 `uv sync --locked`，再跑 `uv run --locked nexteda-sidecar --version`。手册解析服务还没实现（M3，[#89](https://github.com/Gred666/NextEDA/issues/89)）。
- 预编译的安装包还没有对外发布，要自己从源码出包；macOS、Linux 未验证。
- 各模块开发期的检查和测试命令见 `docs/VERIFICATION.md`。

### 桌面端（Claude Code 维护）

下面每条命令都在 Windows 11、Node 24.10.0、pnpm 10.30.3 上实测过（2026-12-09）；没测过的标了「未验证」。现在只有对话界面和 mock 核心，还连不了嘉立创EDA。

从源码跑，用 mock 核心演示对话：

```powershell
pnpm install --frozen-lockfile        # 在仓库根目录
cd apps/desktop
pnpm build
pnpm exec electron . --core=mock      # 标题栏显示「核心 mock-core 0.1.0」，输入「给 R1 加上 10 kΩ 标注」会出审批卡片
```

出 Windows 安装包并安装：

```powershell
cd apps/desktop
pnpm dist                             # 在 dist/ 出「NextEDA Setup 0.1.0.exe」，约 116 MiB，不签名
& "dist/NextEDA Setup 0.1.0.exe" /S   # 静默按用户安装，不要管理员权限；去掉 /S 走图形界面安装（未验证）
```

- 装到 `%LOCALAPPDATA%\Programs\nexteda\NextEDA.exe`，并建开始菜单和桌面快捷方式。卸载：`& "$env:LOCALAPPDATA\Programs\nexteda\Uninstall NextEDA.exe" /currentuser /S`。
- 安装包启动时要用 `--core=<核心可执行文件>` 指定核心。安装包不带 mock 核心，给 `--core=mock` 会显示「核心没连上：安装包不带 mock 核心」，这是设计如此（见 `docs/PITFALLS/desktop.md`）；演示对话请用上面的源码方式。
- 开发模式热更新：`pnpm dev -- --core=mock`（未验证）。
- macOS、Linux 安装包：未验证，目前只出 Windows x64。

## 仓库结构

| 目录 | 职责 | 维护方 |
| --- | --- | --- |
| `apps/desktop/` | Electron 桌面端主进程、预加载、界面交互、mock 后端与打包配置 | Claude Code |
| `crates/` | Rust 核心：JSON-RPC 协议、调度器与事件日志、模型路由、核验引擎、几何内核、事实图、嘉立创 CLI 适配器、插件宿主、组件更新器 | Codex |
| `sidecar/` | Python 侧车：数据手册双解析器与页码溯源、ngspice 仿真运行器与行为模型拟合 | Claude Code |
| `packs/` | 内置规则包与电工知识包内容 | Claude Code |
| `testcases/` | 验收与回归测试用例（用例 1–7）、判据与参考板资料 | Claude Code |
| `design/` | 界面设计语言、设计令牌、logo 与每个界面/组件/布局的学习记录 | Claude Code |
| `docs/` | 架构设计、决策记录、工程约定、验收表、踩坑记录与功能文档 | 见 [AGENTS.md](AGENTS.md) |

## 多智能体协作

本项目由 **Claude Code**、**Codex**、**Antigravity（Gemini）** 与仓库维护者协作开发，共同遵循仓库根目录的 [AGENTS.md](AGENTS.md)：

- **按目录单写者分工**：三家各自在独立工作区和独立分支上维护负责目录，避免写冲突。
- **契约先行**：核心与桌面端、核心与 Python 侧车之间统一通过 stdio JSON-RPC 通信，类型与 JSON Schema 由 `crates/nexteda-protocol` 单点生成，契约变更走 `contract` PR。
- **审查**：Codex 的 PR 由 Claude Code 审；侧车、规则包和测试用例的 PR 由 Codex 审；审查者查到问题直接修好、验完再合并。Claude Code 负责的前端、README 和验收表 PR 自验、CI 全绿后自行合并。Antigravity 2026-12-09 起暂无负责目录，原来的包内容、测试用例和验收表转给 Claude Code。所有提交与 PR 均记录 `Agent:` 与 `Model:` trailer。

工程约定与验证方法见 [docs/ENGINEERING.md](docs/ENGINEERING.md) 与 [docs/VERIFICATION.md](docs/VERIFICATION.md)。

## 开源协议

依据 [D32](docs/决策记录.md)：

- **核心代码、插件 SDK 与接口定义（WIT、JSON Schema、Python SDK）**：Apache-2.0
- **插件脚手架模板**：MIT-0
- **知识包与参考板数据**：CC BY 4.0（使用其生成的硬件设计与制造文件不附带任何协议或署名义务）
- **代码贡献**：采用 DCO 签名，不使用 CLA

> 注：仓库根目录的 `LICENSE` 文本文件尚待维护者补充。
