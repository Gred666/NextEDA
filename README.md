# NextEDA

> #嘉立创EDA AI生态热身赛

**让每个人都能拥有一支世界一流的 AI 硬件研发团队。**

*NextEDA: a world-class AI hardware engineering team for everyone — from idea, existing design, or physical board to working hardware.*

> 说明：产品名称为 **NextEDA**，“嘉立创EDA”仅用于功能描述。v0 历史代码、旧 M0–M11 路线与决策记录已于 2026-12-14 封存至 Git tag `archive/v0-legacy`，当前主干为清零重启后的 **v2 架构**（[docs/架构设计.md](docs/架构设计.md)）。

## 项目简介

NextEDA 面向真实硬件产品交付，采用**无全局 IR**的四层极简桌面架构（详见 [docs/架构设计.md](docs/架构设计.md) 与 [docs/插件规范.md](docs/插件规范.md)）：

- **L1 · Electron 桌面工作台（「石墨 · 沉金」/ Material 3）**：主画布为**项目交付与工程状态看板**（目标与硬条件、待拍板决策取舍卡、透明操作时间线、改动对照、证据状态、三层插件管理），主程团队对话作为右侧辅助栏驱动工作台。
- **L2 · TS / Node Agent 编排运行时**：直接采用 Claude、OpenAI、Gemini 官方 SDK（用户自带密钥），以**主程负责制 + 按需专项/独立复核子 Agent**运作；允许在项目目录内高自由度执行本机脚本复算，仅对写原生 EDA 工程、联网外发、破坏性删改和下单付款强制弹决策卡。
- **L3 · Rust 薄工程宿主（标准 MCP Server）**：内外 Agent（桌面内置团队与 Claude Code / Antigravity 等外部 Agent）共用同一标准 MCP 入口；负责开放项目目录保护（单写者锁、隔离工作副本、写后重开回读、未知结果不重放、审计日志、文件 SHA-256 指纹）与**三层插件宿主**。
- **L4 · 三层可插拔生态**：纯数据包 / Skill 包（`pack`）、WASM 沙箱插件（`wasm`，Wasmtime 批量计算）、受控独立进程插件（`process`，标准 MCP；嘉立创 CLI 适配器首批内置，KiCad 第二家，各自原生独立工作、不做跨 EDA 互审）。

## 当前状态

**v2 架构清零重启完成，骨架已就绪，尚未接通真实模型对话与端到端出板。** 本文件只记录已实测的能力，不虚构未实现的功能：

- **Rust 工程宿主与插件 SDK（`crates/nexteda-host`、`crates/nexteda-plugin-sdk`）**：已实现只读零侵入目录指纹、`.nexteda/` 排他锁与追加审计日志、三层插件 `nexteda-plugin.json` 权限约束与 SHA-256 内容防篡改校验。
- **嘉立创 CLI 原生适配器原语（`plugins/eda-jlceda`）**：已从 v0 无损迁出并剥离全局 IR 依赖，保留 Windows 国内版 `4.1.123.e61f456f` 实测过的进程探测、会话隔离、副本写后回读、未知写入不重放与制造文件导出核对能力。
- **Electron 桌面工作台（`apps/desktop`）**：已清理旧 v0 mock 核心与孤立核验/能力页，保留「石墨 · 沉金」视觉系统与安全边界（`contextIsolation`、`sandbox`、严格 CSP），落地 v2 看板 + 右侧主程对话外壳，待接入 `packages/agent-runtime` 与 Rust MCP 宿主。
- **测试用例（`testcases/`）**：保留 7 个真实硬件评测用例定义（`01`–`07`，尚未可运行）与离线多模型适配回归样例（`t1-model-adapter`，CI 可运行）。

详细状态与实测证据见 [docs/验收表.md](docs/验收表.md)。

## 安装步骤与运行命令

以下基础命令在 Windows 11 上实测通过；macOS、Linux 与最终用户预编译安装包均未验证。

### Rust 工程宿主与嘉立创适配器测试

```powershell
cargo test --locked
cargo run --locked --quiet -p nexteda-host -- --version
cargo run --locked --quiet -p nexteda-host -- plugins plugins
node --test plugins/eda-jlceda/tests/single_units.cjs
```

### Electron 桌面外壳（Claude Code 维护）

```powershell
pnpm install --frozen-lockfile
pnpm -C apps/desktop lint
pnpm -C apps/desktop typecheck
pnpm -C apps/desktop test
pnpm -C apps/desktop build
pnpm -C apps/desktop exec playwright test
```

从源码启动桌面窗口：

```powershell
pnpm -C apps/desktop build
pnpm -C apps/desktop exec electron .
```

### 离线模型适配回归样例（T1）

```powershell
python -I testcases/t1-model-adapter/build.py --check
python -I testcases/t1-model-adapter/check.py all
```

## 仓库结构

| 目录 | 职责 | 维护方 |
| --- | --- | --- |
| `crates/` | Rust 薄工程宿主（`nexteda-host`）与三层插件 SDK（`nexteda-plugin-sdk`） | Antigravity |
| `plugins/` | 三层插件：`pack-jlceda-basics`（Layer 1）、`eda-jlceda`（Layer 3）及后续 WASM / 工具插件 | Antigravity |
| `packages/` | TS / Node Agent 编排运行时（`agent-runtime`） | Antigravity |
| `testcases/` | 验收与回归硬件用例（用例 1–7）及多模型适配样例（T1） | Antigravity |
| `apps/desktop/` | Electron 桌面工作台（主画布项目交付看板 + 右侧主程对话） | Claude Code |
| `design/` | 「石墨 · 沉金」视觉设计语言、设计令牌与 Logo | Claude Code |
| `docs/` | v2 架构设计、插件规范、工程约定、验证命令、验收表与模块踩坑 | 见 [AGENTS.md](AGENTS.md) |

## 多智能体协作

本项目由 **Antigravity（后端）**、**Claude Code（前端）** 与仓库维护者协作开发，共同遵循 [AGENTS.md](AGENTS.md) 与 [docs/ENGINEERING.md](docs/ENGINEERING.md)。所有提交与 PR 均记录 `Agent:` 与 `Model:` trailer。

## 开源协议

- **核心代码、插件 SDK 与接口规范**：Apache-2.0
- **插件脚手架模板**：MIT-0
- **知识包与参考板数据**：CC BY 4.0（使用其生成的硬件设计与制造文件不附带协议或署名义务）

> 注：仓库根目录的 `LICENSE` 文本文件尚待维护者补充。
