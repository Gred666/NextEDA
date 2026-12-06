# Resonance

每个决定都有出处：从需求对话到通电成板的嘉立创EDA 硬件设计 Agent。模型出方案，规则判对错。

这是 Claude Code、Codex、Antigravity 三家共用的唯一一份项目规则：Codex 和 Antigravity 直接读它，Claude Code 经 `CLAUDE.md` 里的 `@AGENTS.md` 读它。改这份要用户点头。
细节放进 `docs/`，这里只放每次都要知道的。
怎么加载、一次性设置和每条规矩的依据见 `docs/协作.md`。

**交接记在 GitHub，接收会话回复 ACK 才算接单。** 当前三家均由用户转达本机会话。每次接单请求、候补、修复或复验，在 PR 留证后给用户一条可转发的交接语。仅使用已登记的云端通道；启用、授权、预算及撤销由用户决定。禁止在本机启动或操控另一家的 AI 会话、进程或模型客户端传话。正常 git、gh 操作照常。云端先并行做 Claude Code 和 Codex 的官方订阅渠道预检，再评估 Antigravity。实际安装、凭据及额外支出由用户批准。

## 谁负责哪块

按目录分，一块只有一个写者。跨目录改动在 issue 或 PR 里请目录负责人处理。原作者停工时，用户可在 issue 指定临时写者和接手范围；交接后原作者暂停该范围的写入，接手者按作者回避评审。

| 谁 | 负责 | 目录 |
|---|---|---|
| Claude Code | 前端：Electron 主进程、预加载、渲染层的界面和交互、mock 后端、打包配置（electron-builder） | `apps/desktop/`、根目录的 `package.json`、`pnpm-*` |
| Codex | 后端：Rust 核心。JSON-RPC 协议、调度器和事件日志、模型路由和厂商适配器、核验引擎（快照、推导器、闸门、豁免、签核报告）、几何内核、事实图、嘉立创 CLI 适配器、插件宿主、组件更新器 | `crates/`、根目录的 `Cargo.toml`、`Cargo.lock` |
| Antigravity（Gemini） | Python 侧车（手册解析、ngspice 运行器）；知识包和规则包的内容；测试用例和参考板；中文 README 和验收表 | `sidecar/`、`packs/`、`testcases/`、`README.md`、`docs/验收表.md` |
| 用户 | 决策、争议裁决、仓库设置 | `AGENTS.md`、`CLAUDE.md`、`.agents/`、`.claude/`、`docs/决策记录.md`、`docs/架构设计.md`、`docs/协作.md`、`.github/`（下面三份分块 CI 除外） |

- CI 一块一份：`.github/workflows/ci-desktop.yml`、`ci-core.yml`、`ci-sidecar.yml`，各归各的主人
- `README.md`、`docs/验收表.md` 由 Antigravity 维护结构，别家只改自己那几行；`.gitignore` 谁都可以往里加行，不删别人的
- 功能文档 `docs/<功能>.md`、`docs/PITFALLS/<模块>.md` 归写这块的那家

## 契约：三块之间只靠这些连

- 核心和界面之间是 stdio 上的 JSON-RPC（照 Codex app-server：线程、轮次、条目，核心发起审批）。唯一来源是 `crates/resonance-protocol`（Codex）；TypeScript 类型由 ts-rs 生成到 `apps/desktop/src/protocol/generated/`，不手改，CI 重新生成一遍和提交的比
- 核心和 Python 侧车之间也是 stdio 上的 JSON-RPC，schema 由 schemars 从同一个 crate 导出到 `sidecar/schema/`（生成，不手改）
- 规则包、知识包的格式：JSON Schema 由 Codex 定（引擎是消费方），Antigravity 写内容，CI 用 schema 校验每个包
- 改契约：单独开一个带 `contract` 标签的 PR，只改契约和生成物，用到它的两边分别验收并留证据，由完成最后一侧验收的独立评审者合并。先合契约，再各自实现
- 契约没定的先 mock：前端照协议写 mock 后端，不等后端；后端用测试夹具，不等前端

## 怎么干活

- 开工：`git fetch`，基于最新的 `origin/main` 开分支；`gh issue view <号>` 读任务。读这个功能的文档、`docs/PITFALLS/` 里对应的那份、`docs/决策记录.md` 里相关的 D 条。`docs/架构设计.md` 约 300 KB，别整篇读：先 `grep -n '^#'` 看目录，再读相关的那几节
- 技术事实靠代码、官方文档、源码、实验、测量确认。嘉立创 CLI 的行为以实测为准，没测过的写「未验证」
- 复杂的功能先调研、写方案（范围、做法、验收标准），记进这个功能的文档，用户确认了再动手；简单、低风险的直接改
- 做的和方案、和已定决策不一样，先问用户。决策只有用户能改，改法写在决策记录开头
- 先找现有的组件、工具函数，能用就用
- 问题从根因修：不靠忽略类型错误、吞掉异常、关掉检查、弱化测试让它通过
- 做完照 `docs/VERIFICATION.md` 验（第一个带代码的 PR 一起建，谁加了检查谁更新）。界面的改动要看渲染结果、实际操作；性能的改动量前后。汇报带证据（命令和输出、截图、数字），没验的写明没验
- 收尾：功能文档的「实现记录」写实际改动、和方案不一样的地方、验证结果、没做的；新踩的坑记进 `docs/PITFALLS/<模块>.md`；架构要变，在 PR 里提出，由用户改 `docs/架构设计.md`
- 经验只写进仓库里的文档，不写各家自己的记忆（Claude 的 memory、Codex 和 Antigravity 的记忆或知识库）：另外两家看不到

## 铁律（违反就是缺陷；括号里是决策记录的出处）

三家都会碰到的才放这里。只管一块的硬约束（比如写入后回读、坐标由算法算，D19）写在那块的功能文档里。

- 嘉立创只走官方 CLI（`lceda-pro` / `easyeda-pro`），不用扩展桥、WebSocket 桥这类旧路线，暂时不需要留后备（D15、D34）
- 模型出方案，规则判对错：判过不过只看规则包的检查，检查是纯函数（不联网、不调模型，同样的输入同样的结果）；结果分四态（通过、失败、数据不足、不适用），缺数据不准当通过；模型复查最高只到警告（D39、D46）
- 每个循环都有次数上限、时间或额度预算、「连续两轮没进展就停」和交还给用户的终点，不原地重试（D20）
- 手册里的每个数都带页码出处，没读过那一页的数作废（D05、D18）
- 下单只到生成链接：登录、领券、付款永远由用户做（D10、D21）
- 插件权限默认全关；对设计的读写都经核心代理，除了内置的嘉立创 CLI 适配器，插件碰不到 CLI（D23、D33）
- 坏数据、故障注入只在临时目录和临时工程上做，不碰用户真实的嘉立创工程

## 硬性要求

- 仓库从立项起要有真实、连续的提交和 PR 记录：小步提交，每次干活结束前都推
- 中文 `README.md` 完整保留话题 `#嘉立创EDA AI生态热身赛`，写清安装步骤和运行命令
- `docs/验收表.md` 对照立项目标逐项写：状态、验证方法、证据
- 至少 5 个可运行的测试用例，各自写清运行命令和预期结果（`testcases/`，对应架构文档的用例 1–7）
- 产品用到的每家模型都要有可复现的运行记录：模型名和版本、测试样例、预期结果、运行命令；同一版本、同一组样例跑不同厂商
- 不虚构功能或效果：README 和验收表只写实测过的

## Git

**工作区**
- 每家一个独立的工作区（`git worktree add` 或单独克隆），只在自己的工作区里写文件，不按绝对路径写到别处；开工前、收工后 `git status`，看有没有不是自己的改动
- 不用 `git stash`（几个工作区共用一个栈）；工作区之间不用目录链接共享 `node_modules`、`target`（Windows 上 `git worktree remove` 会顺着链接删到别处）

**分支**
- 分支名 `<agent>/<issue 号>-<短名>`，agent 是 `claude`、`codex`、`antigravity`：例如 `codex/7-jsonrpc-skeleton`。Claude Code 自动起的 `claude/<随机名>` 推之前用 `git branch -m` 改掉
- 一个分支一个任务；不直接推 `main`；不改、不推别家的分支
- 不跨分支 cherry-pick；要 `main` 上的新东西就 `git rebase origin/main`。自己的分支可以 `git push --force-with-lease`

**提交**
- 格式照 Conventional Commits：`<type>(<scope>): <summary>`，英文祈使句，整行不超过 72 个字符
  - type：`feat` `fix` `perf` `refactor` `test` `docs` `build` `ci` `chore` `revert`
  - scope：`desktop` `protocol` `core` `verify` `geom` `eda` `plugins` `models` `sidecar` `packs` `testcases` `docs` `ci`
- 正文写为什么改、怎么验的；关联 issue 写 `Refs #12` 或 `Closes #12`
- 每个提交末尾的 trailer 块写明是谁、用哪个模型写的（CI 会查）。工具自己加的署名照留，放在这两行后面：
  ```
  Agent: claude-code | codex | antigravity | human
  Model: <实际的模型 ID>
  ```
- 一个提交只做一件事；格式化、改名这类不改逻辑的单独一个提交，并记进 `.git-blame-ignore-revs`
- 能编过、测试能过的最小一步就提交

## PR

- 第一个提交推上去就开草稿 PR（`gh pr create --draft`），做完再转成待审（`gh pr ready`），加上审的那家的标签 `review:<agent>`
- PR 标题和正文就是合进 `main` 后那个提交的标题和正文：标题格式同上；正文照 `.github/pull_request_template.md` 填，最后两行是 `Agent:`、`Model:`（CI 会查）
- 一个 PR 一件事，改动尽量不超过 400 行（生成文件和锁文件不算）；新链最多两层（根 + 一个子 PR），已超限的链只排空。每家同时最多 1 个开发任务、1 个送审任务、1 个在手评审。草稿和同任务的拆分计入在制，例外须用户记明原因及期限
- 普通 PR 由一位未参与编写、具备验证能力的独立评审者审查。以下是首选分工（D46）：
  - Claude Code 的 PR 由 Antigravity 审（它能开浏览器看界面）
  - Codex 的 PR 由 Claude Code 审
  - Antigravity 的 PR 由 Codex 审（包和侧车的消费方）
- `contract` PR 按受影响的消费端分别记录通过结论。涉及核验闸门、豁免、权限或写后回读的改动，评审者还要核对能拦下错误的反例
- 按错误后果选快速、标准或专项评审。关键 PR 在第 10 至 15 个活跃分钟核查响应，普通 PR 为 30 分钟，缺额度或确认满载可立即按表转派。未决阻断或必需证据缺失时暂停；建议由模块主人安排后续任务。契约须逐消费端独立验收，实机相关路径须有对应版本的本机证据
- 派单照 `docs/协作.md` 的资格名单、活跃窗口和顺序。作者及共同写者回避，作者不得自行选审、改派、降级。候补继承轮次，缺合格人选交用户
- 审查照 verifier 的「审 PR」做：只读，不往别家的分支推提交，结论写成 PR 评论，然后去掉自己的 `review:` 标签。需要另一家跟进时在 PR 写清下一步
- 首轮集中列出必须改的问题，第二轮复验改动与影响面。同一问题连续两轮无进展或第二轮仍有实质分歧，就暂停该 PR，把证据和影响交用户裁决。转派评审者沿用原轮次
- 独立评审者在当前会话执行 Squash 合并。合前核对目标为 `main`、审查覆盖当前提交、适用 CI 全绿、无未决阻断或必须改项，且与最新 `main` 的集成已验证。按 `docs/协作.md` 锁定审过的提交合并，无关基线变化可按指南证明等价并复用证据。合入后通知子项作者核对集成结果

## 任务

优先让产品从 main 可运行、可演示、可复验。按已合入的功能与里程碑进展衡量效率。GitHub Issues 是任务板：标签 `agent:claude`、`agent:codex`、`agent:antigravity` 表示分给谁，Milestone 对应架构文档的 M0–M11。开工先看 `gh pr list --label review:<自己>`（有等自己审的先审），再看 `gh issue list --label agent:<自己> --state open`。卡住了加 `blocked` 标签，写清在等谁、等什么。

## Verifier

审查和打磨的规程三家共用一份：`.agents/skills/verifier/SKILL.md`。改审查规矩只改这一份。

- Claude Code：「用 verifier 审一下 X」（`.claude/agents/verifier.md`，在自己的上下文里跑）
- Codex：`$verifier`
- Antigravity：`/verifier`

## 文档

都在 `docs/`，按需读；改之前先看相关的那几节。

| 文档 | 是什么 | 怎么维护 |
|---|---|---|
| `架构设计.md` | 架构和各模块的选型，约 300 KB | 用户定；架构变了由用户改 |
| `决策记录.md` | D01 起的每条决策：定了什么、为什么、放弃了什么 | 只有用户能加和改 |
| `协作.md` | 三家怎么加载规则、一次性设置、日常流程、每条规矩的依据 | 协作方式变了就改 |
| `VERIFICATION.md` | 每块怎么验、跑什么命令 | 加了检查、换了验法就改 |
| `验收表.md` | 比赛要的目标验收表 | Antigravity 维护，各家改自己那几行 |
| `PITFALLS/` | 踩过的坑，按模块一份 | 新踩的坑记进对应的那份 |
| `REVIEWS/` | 打磨记录，一次一份 | Verifier 写 |
| 功能文档 | 一个功能一份，依次是调研、设计、实现记录 | 新功能照这个样子建 |
