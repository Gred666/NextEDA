# review-gate

三家继续使用本地 Desktop 独立评审。门禁验证签核、当前集成树和检查结果，只发布一个 GitHub Check。用户或有资格的独立评审者执行 Squash。#27 已由 Antigravity 在 `9234e2d` 上通过并合入，本功能在 #29 单独建设，产品开发并行推进。

## 怎么验

在根目录运行以下命令。需要 Python 3.12、Git（支持 `merge-tree --write-tree`）与支持 SSH 签名的 OpenSSH。单测在临时 Git 仓库生成临时密钥，不用账号或生产凭据。

```powershell
python -B -m unittest discover -s .github/review-gate -p 'test_*.py' -v
python -B -X utf8 .github/review-gate/replay.py .
```

历史回放需要本地有对应 Git 对象。浅检出先补全历史；已删除分支的 head 可按 PR 号取，例如 `git fetch origin refs/pull/22/head`。#20 与 #22 重建的树分别为 `e6aa60e383fec5ab2baa4ffb244623fd890548c3` 与 `19912156362a566734e5272aba947f8a8c859625`，均与实际 Squash 树相同。#15、#19、#24、#25 分别需实机、侧车、包消费端和手册原页证据。旧记录仍按当时的评审机制解释。[#22 的复验](https://github.com/Gred666/NextEDA/pull/22#issuecomment-7460868789)

## 一次签核

1. 确认目标仓库 ID `1483844788`、PR、完整 head、当前 main 和 GitHub 测试合并提交。用用户批准的控制版本运行 `python .github/review-gate/packet.py draft <Git目录> <trust.json> <PR号> <分支名> <head> <测试合并SHA>`，将 UTF-8 JSON 保存为 `statement.json`。所有参与者审阅同一份最终文本。
2. 填入需求/决策出处、全体写者、分派席位、模型及会话来源、风险、缺陷及处置、是否保持测试强度、每项证据的命令/预期/实测和已脱敏原始记录的 SHA-256。现场记录注明官方 CLI、客户端版本、临时工程、读回及产物哈希；手册记录绑定文档哈希和已读页。初稿的 pending 和空字段须由实际负责者核实。
3. 每位必需签核人在各自受隔离的设备或用户身份下运行 `python .github/review-gate/packet.py sign statement.json <自己的签名密钥>`。把标准输出中的 SSH 签名按席位填入最终 JSON 的 `signatures` 对象；同文件的 `statement` 放原始 JSON 对象。独立签核绑定仓库、PR、提交、集成树、策略和数据。共享账号下的标签、评论、trailer 只用于定位。未经签名的历史提交还需用户签名见证写者来源。
4. 受信任的控制仓库维护者接收签核包和证据，仅追加已登记的材料，负责登记所有实质性未决项。无缺陷时显式提供空对象。每个已登记的缺陷须结案并在签核中给出修复证据。撤回通过时，在控制仓库提交未决项或移除对应签核包；检查发布方先撤掉旧绿灯，再重新判定。撤回以对应 App 在 GitHub 上写入失败状态为生效点，紧急撤销时先暂停人工合并。

约定目录如下，真实私钥仅由签核人保管。

```text
trust.json                           公钥、已验证的专业能力、按 PR/head 预授权的候补分派
receipts/<PR>/<head>.json             statement 与 signatures
findings/<PR>.json                   键为缺陷编号，值为 open 或 resolved
evidence/<小写 SHA-256>               已脱敏的实际证据文件，单件最多 8 MiB
.github/review-gate/                 独立验收的策略、脚本、CI 目录及模板
.github/workflows/review-gate.yml    publisher.yml 的受保护副本
.github/workflows/on-evidence.yml    on-evidence.yml 的受保护副本
```

公钥字段见 [trust.example.json](../.github/review-gate/trust.example.json)，完整临时签核样例见 [test_gate.py](../.github/review-gate/test_gate.py)。重复密钥指纹、缺席位或自己审自己的决定均被拒绝。专业能力（例如 desktop、sidecar、packs、core、hardware、source-pages）由用户登记。候补映射的键是 `PR号/完整head`，值是席位到签核人的映射。重大决策、受保护文件、跨所有者范围和影响测试的变更需要用户签名。程序给出风险下限，复杂语义、硬件结论及实际资格由签核者判断并承担责任。

## 保护与运行

控制仓库使用用户单独控制的 main。使用不同 OS 用户、独立设备或由用户核对摘要后确认签名的硬件，隔离各 Desktop 的私钥。目标仓库共享的 GitHub 凭据不得拥有控制仓库写入、修改规则集或读取发布凭据的权限。审过的候选门禁代码先经用户批准，才可提升到控制仓库。生产审批人需能检查控制仓库的差异和工作流环境。

配置控制仓库后，提交签核和缺陷变更会自动触发确定性检查。策略、公钥或既有证据变更会重新评估已登记的开放 PR。目标基线单独推进、外部 CI 由等待转绿或 GitHub 暂未生成合并提交时，可在控制仓库重新运行同一 PR 的工作流。候选分支始终需要符合当前集成版本的通过状态。

- 从受保护代码计算变更权限、风险、所需席位和证据；对照真实 Git 对象与 UTC 无关的确定性签名内容。验证独立 App 身份的发布 job 与执行候选代码的 Windows/Linux runner 分开。候选 runner 只拿公开源码和已审 CI 配方，不检出控制仓库，不持有发布凭据。
- 按目标工作流路径、注册的 blob、PR head、最新运行及尝试号核对适用 CI，再用受保护配方在准确测试合并提交上复跑。未登记的变更、缺少作业、跳过或未通过都会暂停。新增/变更模块工作流时，先独立审查并登记其配方。当前已登记 Rust、协议生成物、已知包格式、已知侧车和门禁自测；桌面模块 CI 首次接入时需登记其真实配方。
- head 不变时，只有签核者明确同意的无关基线路径才可复用证据，首版候选范围为根 README 与验收表。新旧 PR 差异必须一致且无重叠；重新计算当前集成树并执行适用 CI。纯 rebase 额外要求签核允许等价重放、补丁原始对象相同、写者来源满足可信要求。其他变化需新签核。
- 专用 GitHub App 限定目标仓库，Checks 写、Contents 和 Pull requests 读。私钥仅放控制仓库限制到 main 的发布环境。生产 ruleset 需指定该 App 为 `review-gate` 唯一认可的来源，要求 PR、分支最新、Squash 和禁止绕过。发布方只向 **测试合并提交** 写状态，绝不向相同 head 给出可在另一基线沿用的绿灯。共享登录上的绿色检查无法区分最后点击合并的人。要在 GitHub 层限制执行人，使用独立的维护者登录并在单独的更新限制规则中授权，质量规则仍须无绕过。[GitHub 规则集](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets) · [测试合并提交上的检查](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks)

## 启用前的验收

仓库里的自动作业目前只运行无凭据自测。发布工作流以模板交付。启用前由另一家 Desktop 在准确 SHA 上独立复审，由用户批准控制仓库、公钥登记、App 权限及 Ruleset。在用户批准的隔离仓库验证正确发布方可通过、其他来源同名状态无效、写入未决缺陷能撤回旧结果、同时推进 main 会拦旧结果、允许的人工 Squash 得到审过的树。隔离验收采用单独的测试目标及其仓库 ID，不向产品 PR 写测试结果。以上实测齐备后再强制，验收完成即停止扩建。
