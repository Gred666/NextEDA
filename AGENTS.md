# NextEDA

每个决定都有出处：从需求对话到通电成板的嘉立创EDA 硬件设计 Agent。模型出方案，规则判对错。

本文件是 Claude Code（经 `CLAUDE.md` 的 `@AGENTS.md`）、Codex、Antigravity 共用的唯一常驻地图；工程细则、验证命令与协作背景放 `docs/`。改本文件须用户点头。

## 谁负责哪块

按目录单写者分工；跨块配合开 issue 或在 PR 里请主人改（CI 检查目录越界）。

| 谁 | 负责 | 目录 |
|---|---|---|
| Claude Code | 前端（Electron/渲染/mock/打包） | `apps/desktop/`、根 `package.json`、`pnpm-*`、`.github/workflows/ci-desktop.yml` |
| Codex | 后端（Rust 核心与 CLI 适配器） | `crates/`、根 `Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`.github/workflows/ci-core.yml` |
| Antigravity | 侧车、包内容、测试用例、README/验收表 | `sidecar/`、`packs/`、`testcases/`、`README.md`、`docs/验收表.md`、`.github/workflows/ci-sidecar.yml` |
| 用户 | 决策、裁决、契约与治理放行 | `AGENTS.md`、`CLAUDE.md`、`.agents/`、`.claude/`、`docs/ENGINEERING.md`、`docs/决策记录.md`、`docs/架构设计.md`、`docs/协作.md`、`.github/` 公共脚本 |

- `README.md`、`docs/验收表.md`、`docs/VERIFICATION.md` 各家可改自己段落，不删改别家；`.gitignore` 只增不删；`docs/<功能>.md` 和 `docs/PITFALLS/<模块>.md` 归对应写者。
- 禁止在本机启动或操控另一家 AI 客户端传话；协作只走 GitHub Issue / PR 与用户转达。

## 契约

- **桌面 ↔ 核心**：stdio JSON-RPC，真源在协议 crate（Codex），`ts-rs` 生成至 `apps/desktop/src/protocol/generated/`（不手改，CI 校验）。
- **核心 ↔ 侧车**：stdio JSON-RPC，`schemars` 导出至 `sidecar/schema/`（不手改，CI 校验）。
- **包格式**：JSON Schema 由 Codex 定，Antigravity 写 `packs/` 内容，CI 校验。
- **改契约**：单开带 `contract` 标签 PR（只改契约与生成物），消费端审过且 CI 全绿后**由用户合并**。未定前先 mock / 夹具并行推进。

## 铁律（违反即缺陷）

- 嘉立创只走官方 CLI（`lceda-pro` / `easyeda-pro`），不用扩展桥、WebSocket 桥等旧路线，不留后备（D15、D34）。
- 模型出方案，规则判对错：过关只看纯函数规则包（不联网、不调模型、不读时钟/随机数，同输入同输出）；结果分四态（通过、失败、数据不足、不适用），缺数据严禁当通过；模型复查最高到警告（D39、D46）。
- 每个循环都有次数上限、预算、「连续两轮没进展就停」与交还终点，不原地重试，多轮不过直接问用户（D20）。
- 手册每个数必带页码出处，没读过该页的数作废（D05、D18）。
- 下单只到生成链接：登录、领券、付款永远由用户做（D10、D21）。
- 插件权限默认全关；设计读写经核心代理，除内置 CLI 适配器外插件碰不到 CLI（D23、D33）。
- 坏数据、故障注入只在临时目录和临时工程上做，绝不碰用户真实嘉立创工程。

## 硬性要求

- 保持真实、连续的小步提交与 PR 记录，每次收工前推送。
- 中文 `README.md` 保留 `#嘉立创EDA AI生态热身赛`，写清安装步骤与运行命令。
- `docs/验收表.md` 逐项写清状态、验证方法与实测证据；不虚构未实测的功能或效果。
- `testcases/` 至少 5 个可运行用例（对应用例 1–7），写清命令与预期结果；产品用到的每家模型都有同版本、同样例的可复现运行记录。

## 怎么干活

- **开工**：`git fetch`；**先清 `gh pr list --label review:<自己>`**，再领 `gh issue list --label agent:<自己> --state open`，基于最新 `origin/main` 开分支。
- **动手前必读**：`docs/ENGINEERING.md`、功能文档、对应 `docs/PITFALLS/`、相关 D 条（`docs/架构设计.md` 先搜 `^#` 按节读）。
- **调研与实现**：事实靠源码、官方文档与实测（CLI 未测写「未验证」）；复杂功能先写方案进功能文档等用户确认；严守 `docs/ENGINEERING.md`，修根因不吞异常。
- **自验与收尾**：照 `docs/VERIFICATION.md` 实测留证（界面真跑，性能量前后）；收尾更新功能文档实现记录与 `docs/PITFALLS/`；经验写进仓库文档，不写私有记忆。

## Git、PR 与审查

- **工作区与分支**：每家独立工作区，禁 `git stash`，禁跨工作区目录链接共享 `node_modules`/`target`。分支 `<agent>/<issue号>-<短名>`（`claude`/`codex`/`antigravity`）；禁直接推 `main` 与跨分支 cherry-pick，用 `git rebase origin/main` 同步。
- **主干小步，严控堆叠**：单 PR 一件事，尽量 ≤ 400 行（不含生成物和锁文件）。**默认直接基于 `origin/main`**；强依赖时**最多两层（1 个 `contract` 父 PR + 1 个子 PR）**，禁 3 层及以上堆叠。
- **提交与 PR 格式**：标题 Conventional Commits `<type>(<scope>): <summary>`（英文祈使句 ≤ 72 字符；type：`feat|fix|perf|refactor|test|docs|build|ci|chore|revert`；scope：`desktop|protocol|core|verify|geom|eda|plugins|models|sidecar|packs|testcases|docs|ci`）。每个提交末尾及 PR 正文最后两行必带 trailer：
  ```text
  Agent: claude-code | codex | antigravity | human
  Model: <实际的模型 ID>
  ```
- **双态流转与交叉审查**：首提开草稿 PR；自验完 `gh pr ready` 挂 `review:<reviewer>`（首选：Claude → `review:antigravity`，Codex → `review:claude`，Antigravity → `review:codex`；缺额度时由用户改挂非作者审）。照 `.agents/skills/verifier/SKILL.md`「审 PR」只读执行：要改则摘 `review:<自己>`、挂 `waiting-on-author`；修完反切。最多 **2 轮**，僵持挂 `blocked` 交用户裁决。
- **合并权限**：**单模块普通 PR** 在目标为 `main`、CI 全绿、独立 Reviewer「通过」且无冲突后，由 Reviewer 直接 `gh pr merge <号> --squash --delete-branch --match-head-commit <已审SHA>`；**`contract` / `governance` PR** 统一由**用户**合并。

## Verifier 与文档地图

三家共用 `.agents/skills/verifier/SKILL.md`（Claude：「用 verifier 审一下 X」经 `.claude/agents/verifier.md`；Codex：`$verifier`；Antigravity：`/verifier`）。

| 文档 | 内容 | 维护者 |
|---|---|---|
| `docs/ENGINEERING.md` | 反过度设计与三栈工程红线（写/审必读） | 用户 |
| `docs/架构设计.md` / `决策记录.md` | 架构选型（300 KB 按节读）/ D01–D48 决策 | 用户 |
| `docs/协作.md` | 加载原理、一次性设置、命令速查与规则依据 | 用户 |
| `docs/VERIFICATION.md` / `验收表.md` | 各块验证命令 / 立项目标验收表 | 按模块 / Antigravity |
| `docs/PITFALLS/` / `REVIEWS/` / `<功能>.md` | 分模块踩坑 / 打磨记录 / 调研与实现记录 | 对应写者 / Verifier |
