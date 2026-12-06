# Resonance Python Sidecar

`sidecar/` 是由 `uv` 管理的独立 Python 进程插件宿主骨架（[D15](../docs/决策记录.md)、[D23](../docs/决策记录.md)、[D25](../docs/决策记录.md)、[D33](../docs/决策记录.md)），后续用于承载手册解析与 `ngspice` 仿真运行器。

## v1 通信协议

遵循 [核心 JSON-RPC 协议](../docs/协议.md) 与由 `crates/resonance-protocol` 自动生成的 Draft 2020-12 Schema（[`sidecar/schema/protocol.json`](schema/protocol.json)，本目录不手改）：

- **传输**：UTF-8 JSONL（每行一个 JSON 对象，支持 LF 与 CRLF，`stdout` 仅输出协议消息，日志走 `stderr`）。
- **请求 ID**：仅接受非空字符串 `id`（数字、布尔、空串或 `null` 均返回 `-32600` 且响应 `id: null`）；省略 `id` 的通知不回复且不改变会话状态。
- **`initialize`**：`params` 为 `{"supportedVersions": [1]}`（正整数数组），返回最大共同版本 `{"version": 1}`；无交集返回 `1001`，重复握手返回 `1002`。
- **`ping`**：必须先完成 `initialize`（否则返回 `1002`），`params` 为 `{}`，返回 `{}`。
- **错误对象**：严格只包含 `code` 与 `message`（不带 `data` 字段），通用错误码 `-32700` / `-32600` / `-32601` / `-32602` / `-32603`，应用状态码 `1001`（无共同版本）/ `1002`（状态冲突）。

## 隔离运行

按 D25 建议以隔离模式运行解释器，清除宿主 `PYTHON*`、`CONDA_*`、`VIRTUAL_ENV` 后使用 `-I` 启动：

```bash
uv sync --locked
uv run --locked resonance-sidecar --version
```
