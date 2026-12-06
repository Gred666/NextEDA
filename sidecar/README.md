# Resonance Python Sidecar

`sidecar/` 是由 `uv` 管理的独立 Python 进程插件宿主骨架（[D15](../docs/决策记录.md)、[D23](../docs/决策记录.md)、[D25](../docs/决策记录.md)、[D33](../docs/决策记录.md)），后续用于承载手册解析与 `ngspice` 仿真运行器。

## 当前协议（草稿）

走 UTF-8 换行分隔的 stdio JSON-RPC 2.0（每行一条 JSON，`stdout` 仅输出协议消息）：

- `initialize`：版本协商，接受 `protocol_version`（当前仅支持 `"0.1"`），遇到不认识字段或不支持版本直接拒绝（D33）。
- `ping`：需先完成 `initialize`，可选回显字符串 `nonce`，返回 `{"pong": true}`。

> 契约说明：`sidecar/schema/` 将由 `crates/resonance-protocol`（#3）经 `schemars` 自动生成，本目录不手改 schema；#3 合入后本模块改为按生成 schema 对齐与校验。

## 隔离运行

按 D25 建议以隔离模式运行解释器，清除宿主 `PYTHON*`、`CONDA_*`、`VIRTUAL_ENV` 后使用 `-I` 启动：

```bash
uv sync --locked
uv run --locked resonance-sidecar --version
```
