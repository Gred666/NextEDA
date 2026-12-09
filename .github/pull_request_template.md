<!--
标题：<type>(<scope>): <summary>，英文，整行不超过 72 个字符。
Squash 合并后，标题和这份正文就是 main 上那个提交的标题和正文：最后的 Agent、Model 两行会变成它的 trailer，
所以它们必须留在正文最末尾（CI 会查）。工具自己加的署名放在它们前面。
规矩见 AGENTS.md「Git、PR 与审查」。
填完把这些注释都删掉：Squash 时它们可能原样进 main 的提交信息。
-->

## 做了什么

## 为什么

关联：Closes #　　决策：D

## 怎么验的

<!-- 命令和输出、截图、测量数字。照 docs/VERIFICATION.md -->

## 没验的、没做的

## 动到别家了吗

- [ ] 没有，只改了自己负责的目录
- [ ] 改了契约（协议、侧车接口、包格式）：已加 `contract` 标签，生成物已更新，消费端审过后由用户合并
- [ ] 用户授权的仓库规则/治理改动：已加 `governance` 标签，由用户合并
- [ ] 经用户授权替别家写代码（代写）：已加 `delegated` 标签，正文写明用户原话和日期，由目录主人审查并合并

## 审查

<!-- Claude：前端、README、验收表不挂审查，CI 全绿后自己合并；侧车、规则包、测试用例 → review:codex；Codex → review:claude；Antigravity → review:codex；contract / governance → 用户合并。审查者改过代码时，在下面两行 trailer 前面另起一段写「审查修改：<agent> / <model>，<短 SHA>：<一句话>」，和这两行之间空一行 -->

Agent:
Model:
