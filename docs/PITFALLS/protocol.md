# 协议生成与解码

- #152：写出 JSON 后才量长度已太晚，桌面看到超长行会关闭会话；只限制 `findings` 数量也漏掉 JSON 转义、外层请求 ID 和闸门引用。核心在写 STDOUT 前完整编码到有界缓冲，超限回 `1004`。请求 ID 本身也可能挤爆错误回包（`id: null` 是最后退路）。[复现](../VERIFICATION.md#核心-stdio-响应字节上限152)

## serde 接受的 JSON 可能比生成物宽

#3 的反例测试在 Windows、Rust 1.96.0、serde 1.0.229 上复现了三种差异。

| 消息片段 | 默认解码的结果 | 契约要求 |
| --- | --- | --- |
| `"method":"ping","params":[]` | 空数组可以解成无字段结构体 | `params` 必须是 JSON 对象。 |
| `"method":1` | serde 的内部标签枚举可以按序号选中第二个方法 | 方法和轮次状态必须是字符串字面量。 |
| `"decision":{"allow":null}` | 单键对象可以解成无字段枚举成员 `Allow` | 只接受字符串 `"allow"` 或 `"deny"`。 |

协议库用 `Object<T>` 要求命名对象，用字符串枚举约束线上标签。修改输入类型后运行 `cargo test --locked -p nexteda-protocol --test contract`。侧车还应使用支持 Draft 2020-12 的校验器验证 `sidecar/schema/protocol.json`。

ts-rs 12.0.1 默认将空结构体导出为 `Record<symbol, never>`，允许额外的字符串键。协议库把 `Empty` 导出为 `Record<string, never>`；TypeScript 严格模式下，给 `thread/start` 的空参数加上字段会编译失败。

Draft 2020-12 把 `7777.0` 当作整数，serde_json 解码 `i32` 时会拒收这种浮点字面量。Python 发送方使用 `int` 编码错误码和版本号。

顶层 untagged 枚举的解码错误无法区分未知方法和参数错误。调度器要保留原请求 ID 并分别返回 `METHOD_NOT_FOUND`、`INVALID_PARAMS`，须先读信封，再按方法解析参数。

桌面收到成功响应时，用当前连接上的 `id` 查回待处理请求的方法。结果只约束为 `DesktopResult` 联合时，交换 `thread/start` 和 `turn/start` 的结果也能通过编译。使用 `DesktopResultByMethod` 可按方法检查成功结果。JSON-RPC 错误响应统一走 `Reply` 的 `error` 分支。

## 能力表嵌套的内部标签枚举

#101 在 `CoreMessage` 复现：只有 `#[serde(tag = "state", deny_unknown_fields)]` 时，`["verified","now","pair"]` 也解成了已核。把连接、观测、探针及嵌套行都放进 `Object<T>`，TS 仍用原对象形状。见 `cargo test --locked -p nexteda-protocol --test capabilities`，还覆盖了断连混入已核、重复能力键、失败缺原因和查询夹带写指令。

## 工程通知在同一连接上独立分发

`verification/changed` 只有工程与可用快照的引用。#84 实测中，主进程类型守卫检查的是保存在局部变量里的方法名，TypeScript 7.0.2 无法据此缩窄原报文。把核验通知加入 `FromCore` 会使 `session.ts` 的 `on.event(message)` 报 TS2345，即使 `CoreEvent` 保持原样。生成的完整 `CoreMessage` 含核验通知，但生成类型不等于运行时已订阅。主干 `session.ts` 仍只把 `EVENT_METHODS` 中的对话通知交给 `on.event`；工程通知接入时需单独分发。

## 分页和超大单项

#152：按发现条数切页仍可能有一条超过 16 MiB。按原字节切页时不要逐页转 UTF-8，分界可能落在中文字符内部。先解 Base64、按当前工程和内容 ID 拼原字节并验摘要。概要也有可变长度的修订号，须限编码后的长度；载荷预留 64 KiB 不能替代发送前对含请求 ID 的整帧检查。

## stdio 请求参数的原始字段

把参数读成通用 JSON 对象会覆盖重复字段。真实进程的反例在同一次 `initialize` 里重复发送 `supportedVersions`，前后值分别是 `[2]` 和 `[1]`。核心保留原始参数再按方法解码，重复字段回 `-32602`，随后仍需正常握手。
