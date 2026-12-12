# #165 后端复审：区分通用实现和签核语义

基线 `origin/main 6dc30a8`，Windows、Rust 1.96.0、Python 3.12。仓库现状与分诊逐帖核查，不背书原报告的外部数据；未改产品、锁文件或 D 条。

1. **范围**：开工时 `agent:codex` 的 38 个 open（含 #165），并集再加 #149。#142–#164 中 #156–#159 是 PR，不是 issue。除汇总帖外，38 个原帖各回一行。#132 已合，#138、#157、#158、#159 不计入 main。
2. **正确性**：[IR](../工程数据模型IR.md#调研)、[协议](../协议.md#调研)、[适配器](../嘉立创CLI适配器.md#调研)、[核验](../核验引擎.md#调研) 分别记录候选与反例。三项另提：#170 数字域与 JCS、#171 制造文件解析、#172 版本范围。发布日期依据 Cargo 本地稀疏索引 `pubtime` 和 PyPI 版本文件，只代表发布活动，不承诺维护期限。
3. **使用者能看到什么**：真实核心 stdio 测试通过，未绑定工程仍回 `noProject`；超长行后的请求能收到独立错误。空顶铜能过 M0 检查，不能把 `exportVerified` 当作可下单。T1 的 47 类反例是模型请求格式，不能用作规则包成绩。
4. **规模与资源**：16 MiB 边界对照见协议；没有改热路径，未做吞吐排名。3 秒子进程配 50 ms 超时不模拟编辑器撤销。未跑实板、真实模型、界面或各架构报告的全部外部实验。
5. **回归与决策**：锁定工作区 80 通过、5 项原有忽略（含子进程夹具）；包样例 2 正、3 料号变体、16 反，仓库没有 `packs/`。#160、#161、#162 挂 `blocked`：D23 已指定 DFM 计算走 WASM、决定关口的插件必须取得资格；不能用分诊代替用户改变结论。#162 的 59 板是零失败单侧统计上界，不是确定性保证。

## 复现

仓库根目录执行。比较器在临时目录复制输入及 Cargo.lock，Cargo 在该副本解析实验依赖，临时项目随运行清理。Python 依赖只装到独立环境。首次运行需联网下载依赖，不下载第三方板子。

```sh
cargo test --locked
python -I docs/experiments/backend-recheck/run.py
python -m venv <临时目录>
# 以下 python 换成该环境的解释器
python -m pip install gerbonara==1.6.3 rfc8785==0.1.4 jsonschema==4.26.0
python -I docs/experiments/backend-recheck/reference.py
python -I crates/nexteda-verify/schema/v1/validate.py packs
python -I testcases/t1-model-adapter/check.py negatives
```

[主比较器](../experiments/backend-recheck/compare.rs) 对照生产 `canonical`、`stdio::serve`、`KnowledgePack::load`。CEL 与 JSON Logic 用和 `engine::checks_the_ten_shared_fixtures_and_keeps_evidence` 相同的十组输入，只比状态。版本实验复现 v1 的等号与范围匹配，不是修改生产加载器。[独立参照](../experiments/backend-recheck/reference.py) 使用同样五个 JSON 向量及 `export.rs` 夹具成员内容，不比较 ZIP 元数据。
