# NextEDA

**让每个人都能拥有一支世界一流的 AI 硬件研发团队。**

用户可以带来一个想法、一份已有设计或一件实物，可以只委托一个环节，也可以让团队从设计、打样、调试一直跟进到量产、售后和改版。先弄清用户要解决什么问题、哪些东西不能改。团队主动发现遗漏、提出方案、动手实现，遇到问题就查明原因、改进、复验，不让用户先学会当研发经理。

**画得对、画得好、靠得住、可生产、可使用。** 让模型根据任务选择方法和工具。规则能核对具体条件，不能代替真实使用中的验证。说清做了什么、依据是什么、哪些还没验证。涉及目标、预算和风险的取舍，给出建议，由用户决定。

**从真实交付出发做软件。** 先用现有模型、EDA 和专业工具把事情做成。决定自研什么，看它能否提高交付质量、减少用户的操心和返工。

## 谁负责哪块

按目录单写者分工；跨块配合开 issue 或在 PR 里请主人改（CI 检查目录越界）。例外：审查者可以直接改所审 PR 的分支（见「Git、PR 与审查」）；经用户授权替别家写代码（代写）时，PR 挂 `delegated` 标签，正文写明用户原话和日期，由目录主人审查并合并，用户维护的文件和契约生成物仍照原规则。

| 谁 | 负责 | 目录 |
|---|---|---|
| Claude Code | 前端（Electron/渲染/mock/打包）、Python 侧车、包内容、测试用例、README/验收表 | `apps/desktop/`、根 `package.json`、`pnpm-*`、`.github/workflows/ci-desktop.yml`、`sidecar/`、`.github/workflows/ci-sidecar.yml`、`packs/`、`testcases/`、`design/`、`README.md`、`docs/验收表.md` |
| Codex | 后端（Rust 核心与 CLI 适配器） | `crates/`、根 `Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`.github/workflows/ci-core.yml` |
| Antigravity | 暂无（2026-12-09 起原负责的包内容、测试用例、验收表转给 Claude Code；回来后由用户重新分派） | — |
| 用户 | 决策、裁决、契约与治理放行 | `AGENTS.md`、`CLAUDE.md`、`.agents/`、`.claude/`、`docs/ENGINEERING.md`、`.github/` 里的规则检查（`workflows/pr-rules.yml`、`scripts/check-pr.sh`） |

- `README.md`、`docs/验收表.md`、`docs/VERIFICATION.md`、`docs/决策记录.md`、`docs/架构设计.md`、`.github/pull_request_template.md` 各家改自己相关的段落，不删改别家；D 条记的是用户的决定，新增 D 条或改结论要写明用户原话和日期；`.gitignore` 只增不删；`docs/<功能>.md` 和 `docs/PITFALLS/<模块>.md` 归对应写者。
- 禁止在本机启动或操控另一家 AI 客户端传话；协作只走 GitHub Issue / PR 与用户转达。

## 硬性要求

- 保持真实、连续的小步提交与 PR 记录，每次收工前推送。
- 中文 `README.md` 保留 `#嘉立创EDA AI生态热身赛`，写清安装步骤与运行命令。
- `docs/验收表.md` 逐项写清状态、验证方法与实测证据；不虚构未实测的功能或效果。
- `testcases/` 至少 5 个可运行用例（对应用例 1–7），写清命令与预期结果；产品用到的每家模型都有同版本、同样例的可复现运行记录。

## 怎么干活

- **开工**：`git fetch`；**先清 `gh pr list --label review:<自己>`**，再领 `gh issue list --label agent:<自己> --state open`，基于最新 `origin/main` 开分支。
- **动手前必读**：`docs/ENGINEERING.md`、功能文档、对应 `docs/PITFALLS/`、相关 D 条（`docs/架构设计.md` 先搜 `^#` 按节读）。
- **调研与实现**：事实靠源码、官方文档与实测（CLI 未测写「未验证」）；复杂功能先写方案进功能文档等用户确认；严守 `docs/ENGINEERING.md`，问题从根因修：不靠忽略类型错误、吞掉异常、关掉检查、弱化测试让它通过。
- **先用现成，再自研**：实现模块、算法、文件格式或数据结构之前，先查现成的开源库和工具、行业标准，在功能文档里写一节「调研」，列出候选、许可证（核心是 Apache-2.0，GPL 的只能当外部进程用）、维护状态和实测对比；现成的满足不了需求、性能或质量，或者许可证不兼容，才自研，并写明理由。字段命名和格式优先对齐行业标准。
- **issue 和报告不默认是对的**：issue、审查报告、调研记录、分诊决定（包括主会话的）里的事实和结论，采纳或照着动手之前，先对照当时的仓库和官方文档核实；不符的，先在原 issue 上更正，再动手。
- **前端界面**：新做或改动界面、组件、布局之前，先读 `design/设计.md` 和 `.claude/skills/gemini-frontend-design/SKILL.md`，再学 Google 的设计资料（https://design.google 、https://m3.material.io ）；每个界面、组件、布局都要在 `design/设计.md` 留学习记录（学了什么、采用什么、哪里不照搬、为什么）。
- **自验与收尾**：照 `docs/VERIFICATION.md` 实测留证（界面真跑，性能量前后）；收尾更新功能文档实现记录与 `docs/PITFALLS/`；经验写进仓库文档，不写私有记忆。

## Git、PR 与审查

- **工作区与分支**：每家独立工作区，禁 `git stash`，禁跨工作区目录链接共享 `node_modules`/`target`。分支 `<agent>/<issue号>-<短名>`（`claude`/`codex`/`antigravity`）；禁直接推 `main` 与跨分支 cherry-pick，用 `git rebase origin/main` 同步。
- **主干小步，严控堆叠**：单 PR 一件事，尽量 ≤ 400 行（不含生成物和锁文件）。**默认直接基于 `origin/main`**；强依赖时**最多两层（1 个 `contract` 父 PR + 1 个子 PR）**，禁 3 层及以上堆叠。
- **提交与 PR 格式**：标题 Conventional Commits `<type>(<scope>): <summary>`（英文祈使句 ≤ 72 字符；type：`feat|fix|perf|refactor|test|docs|build|ci|chore|revert`；scope：`desktop|protocol|core|verify|geom|eda|plugins|models|sidecar|packs|testcases|docs|ci`）。每个提交末尾及 PR 正文最后两行必带 trailer：
  ```text
  Agent: claude-code | codex | antigravity | human
  Model: <实际的模型 ID>
  ```
- **交付与审查**：首提开草稿 PR，自验完 `gh pr ready`。
  - **Claude**：前端、README 和验收表的 PR 不挂审查，CI 全绿后自己合并，直接向用户汇报；侧车、规则包和测试用例的 PR 挂 `review:codex`。
  - **Codex、Antigravity**：挂 `review:<reviewer>`（Codex → `review:claude`，Antigravity → `review:codex`；缺额度时由用户改挂非作者审），挂上后作者不再往这个分支推。审查者照 `.agents/skills/verifier/SKILL.md`「审 PR」执行：查到问题直接在作者分支上修好、验完，评论只写修法和修后的测试，全部验到就合并，不再改了再审；有没验的挂 `blocked`，交用户定。
- **合并权限**：目标为 `main`、CI 全绿、无冲突时，单模块普通 PR 由审查者合并（Claude 的前端、README 和验收表 PR 由作者自己合），命令 `gh pr merge <号> --squash --match-head-commit <SHA>`（不加 `--delete-branch`：仓库已开合并后自动删远端分支，这个参数只会多删本地分支和检出它的 worktree，见 #55）；**`contract` / `governance` PR** 统一由**用户**合并。

## 文档

| 文档 | 内容 | 怎么维护 |
|---|---|---|
| `docs/ENGINEERING.md` | 工程约定 |  |
| `docs/架构设计.md` / `决策记录.md` | 架构选型（按节读）/ 各条决策（D 条） | 架构变了同步改 |
| `docs/VERIFICATION.md` / `验收表.md` | 各块验证命令 / 立项目标验收表 | 按模块，各家可改自己的行 |
| `docs/PITFALLS/` / `REVIEWS/` / `<功能>.md` | 分模块踩坑 / 打磨记录 / 调研与实现记录 | 对应写者 / Verifier |
