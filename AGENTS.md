# NextEDA

**让每个人都能拥有一支世界一流的 AI 硬件研发团队。**

用户可以带来一个想法、一份已有设计或一件实物，可以只委托一个环节，也可以让团队从设计、打样、调试一直跟进到量产、售后和改版。先弄清用户要解决什么问题、哪些东西不能改。团队主动发现遗漏、提出方案、动手实现，遇到问题就查明原因、改进、复验。

**画得对、画得好、靠得住、可生产、可使用。** 让模型根据任务选择方法和工具。规则能核对具体条件，不能代替真实使用中的验证。说清做了什么、依据是什么、哪些还没验证。涉及目标、预算和风险的取舍，给出建议，由用户决定。

**从真实交付出发做软件。** 先用现有模型、EDA 和专业工具把事情做成。决定自研什么，看它能否提高交付质量、减少用户的操心和返工。

## 分工与权限

**不固定划分谁做前端、谁做后端，具体任务与模块归属由用户按需指定。** 参与协作的 Agent（Antigravity、Claude Code）各自在独立工作区和独立分支上工作，不直接推 `main`。

| 谁 | 角色 | 权限边界 |
|---|---|---|
| Antigravity / Claude Code | 研发与互审 | 按用户指定的任务范围开发与审查，不擅改治理文件 |
| 用户 | 决策、派工与治理放行 | 独占维护 `AGENTS.md`、`CLAUDE.md`、`.agents/`、`.claude/`、`docs/ENGINEERING.md` |

- `README.md`、`docs/验收表.md`、`docs/VERIFICATION.md`、`docs/架构设计.md`、`.github/pull_request_template.md` 随对应改动同步更新；涉及产品方向或重要取舍的决策须注明用户原话和日期；`.gitignore` 只增不删。
- 禁止在本机启动或操控另一家 AI 客户端传话；协作只走 GitHub Issue / PR 与用户转达。

## 硬性要求

- 保持真实、连续的小步提交与 PR 记录，每次收工前推送。
- 中文 `README.md` 保留 `#嘉立创EDA AI生态热身赛`，写清安装步骤与运行命令。
- `docs/验收表.md` 逐项写清状态、验证方法与实测证据；不虚构未实测的功能或效果。
- `testcases/` 至少 5 个可运行用例（对应用例 1–7），写清命令与预期结果；产品用到的每家模型都有同版本、同样例的可复现运行记录。

## 怎么干活

- **开工**：`git fetch`；**先清 `gh pr list --label review:<自己>`**，再领 `gh issue list --label agent:<自己> --state open`，基于最新 `origin/main` 开分支。
- **动手前必读**：`docs/ENGINEERING.md`、`docs/架构设计.md`、这个功能的那份、`docs/PITFALLS/` 里对应的那份。
- **调研与实现**：事实靠源码、官方文档与实测（未实测写「未验证」）；复杂的功能先调研、写方案（范围、做法、验收标准），记进这个功能的文档，用户确认了再动手；严守 `docs/ENGINEERING.md`，问题从根因修：不靠忽略类型错误、吞掉异常、关掉检查、弱化测试让它通过。
- **先用现成，再自研**：实现模块、算法、文件格式或数据结构之前，先查现成的开源库和工具、行业标准，在功能文档里写一节「调研」，列出候选、维护状态和实测对比；现成的满足不了需求、性能或质量才自研，并写明理由。
- **issue 和报告不默认是对的**：issue、审查报告、调研记录、分诊决定里的事实和结论，采纳或照着动手之前，先对照当时的仓库和官方文档核实；不符的，先在原 issue 上更正，再动手。一定要自己再去调研、实测一下。
- **前端界面**：新做或改动界面、组件、布局之前，先读 `design/设计.md` 和 `.claude/skills/gemini-frontend-design/SKILL.md`，再学 Google 的设计资料（https://design.google 、https://m3.material.io ）；每个界面、组件、布局都要在 `design/设计.md` 留学习记录（学了什么、采用什么、哪里不照搬、为什么）。
- **自验与收尾**：照 `docs/VERIFICATION.md` 实测留证（界面真跑，性能量前后）；收尾更新功能文档实现记录与 `docs/PITFALLS/`；经验写进仓库文档，不写私有记忆。写完一个功能：「用 verifier 审一下 X」（`.agents\skills\verifier\SKILL.md`，它在自己的上下文里找问题、修、复验）。它用的是同一个工作区，它干活的时候别改代码；交给它之前说清范围，最好先提交一次
- **调研与实测：**必须查文献、官方文档、成熟工程、社区反映，能实测的尽量实测，然后再做决定。现成的满足不了需求、性能或质量才自研，并写明理由。
- 保证项目对齐，不要有过时的东西

## Git、PR 与审查

- **工作区与分支**：每家独立工作区，禁 `git stash`，禁跨工作区目录链接共享 `node_modules`/`target`。分支 `<agent>/<issue号或主题>-<短名>`；禁直接推 `main` 与跨分支 cherry-pick，用 `git rebase origin/main` 同步。
- **主干小步，严控堆叠**：单 PR 一件事，尽量 ≤ 400 行（不含生成物、锁文件与整库清零类迁移）。**默认直接基于 `origin/main`**；强依赖时**最多两层（1 个 `contract` 父 PR + 1 个子 PR）**，禁 3 层及以上堆叠。
- **提交与 PR 格式**：标题 Conventional Commits `<type>(<scope>): <summary>`（英文祈使句 ≤ 72 字符；type：`feat|fix|perf|refactor|test|docs|build|ci|chore|revert`；scope：`desktop|agent|host|plugins|eda|testcases|docs|ci|core`）。每个提交末尾及 PR 正文最后两行必带 trailer：
  ```text
  Agent: claude-code | antigravity | human
  Model: <实际的模型 ID>
  ```
- **交付与审查**：首提开草稿 PR，自验完 `gh pr ready`。普通 PR 默认由另一家互审（Antigravity 的 PR 挂 `review:claude`，Claude Code 的 PR 挂 `review:antigravity`；用户另有指定时按用户指示办），挂上后作者不再往这个分支推。审查者照 `.agents/skills/verifier/SKILL.md`「审 PR」执行：查到问题直接在作者分支上修好、验完，评论只写修法和修后的测试，全部验到就合并，不再改了再审；有没验的挂 `blocked`，交用户定。
- **合并权限**：目标为 `main`、CI 全绿、无冲突时，普通 PR 由审查者合并（用户指定免审或自合的按指示办），命令 `gh pr merge <号> --squash --match-head-commit <SHA>`（不加 `--delete-branch`：仓库已开合并后自动删远端分支，这个参数只会多删本地分支和检出它的 worktree）；**`contract` / `governance` PR** 统一由**用户**合并或者用户指定。

## 文档

| 文档 | 内容 | 怎么维护 |
|---|---|---|
| `docs/ENGINEERING.md` | 工程约定 |  |
| `docs/架构设计.md` | 架构 | 架构变了同步改 |
| 功能文档 | 一个功能一份，依次是调研、设计、实现记录 | 新功能照这个样子新建一份 |
| `docs/VERIFICATION.md` / `docs/验收表.md` | 各块验证命令 / 交付能力与硬性要求验收表 | 随实测更新 |
| `docs/PITFALLS/` / `docs/REVIEWS/` / `<功能>.md` | 分模块踩坑 / 打磨记录 / 调研与实现记录 | 任务执行者 / Verifier |
