# 侧车踩坑

## PDF 页码须取自解析结果

解析器可能只返回部分目标页。对裁切后的 PDF，使用引擎给出的有效局部页码，再按 `target_pages` 映射到原始手册页。按输出顺序补页码会把后页的表记到前页并产生错误命中。对缺页码、类型不符和越界的记录保留丢弃原因。回归用例见 [基准测试](../../sidecar/tests/test_benchmark_scoring.py)。

## Python 的 `json.loads` 比 JSON 宽，对一行输入要先收紧（2026-12-09）

三种输入能让侧车退出或误判，Codex 审查 #88 时发现，子进程回归在 `sidecar/tests/test_rpc_stdio.py`：

- `"\ud800"` 这类转义解出孤立的 UTF-16 代理码位，它没有 UTF-8 编码，侧车回显 ID、方法名或字段名时 `UnicodeEncodeError` 退出。解析后用迭代遍历（不递归）查所有字符串和键，有就回 `-32700`、ID 记 `null`，不回显。重复键的报错也不回显键名，键可能就是代理码位。
- 嵌套超过解释器递归上限的 JSON 抛 `RecursionError`，不是 `JSONDecodeError`；要单独接，回 `-32700` 继续读下一行。
- `NaN`、`Infinity`、`-Infinity` 默认被接受，要用 `parse_constant` 拒掉；超过 4300 位的整数字面量抛的是裸 `ValueError`，以前被当成「重复键」误报 `-32600`。重复键、非 JSON 常量各用自己的异常类，剩下的 `ValueError` 归 `-32700`。
