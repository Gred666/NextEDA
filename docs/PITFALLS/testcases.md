# 测试用例踩坑

## T1 适配层样例（#126，2026-12-10）

- **`python -I` 不把脚本所在目录放进 `sys.path`**：隔离模式下 `import check` 找不到同目录的模块。`build.py` 要复用 `check.py` 的素材生成器，用 `importlib.util.spec_from_file_location` 按路径加载。
- **合成 PNG 的哈希不能依赖 `zlib.compress`**：不同 zlib 实现（含 zlib-ng）即使 level 0 切分 stored 块的大小也可能不同，字节变了哈希就漂。`synth_png` 手写单个 stored deflate 块，只靠 `zlib.adler32` 和 `crc32` 这两个确定性函数，Windows 与 Linux 哈希一致。
- **长文本不能提交**：长文本会在每家、每步的历史和期望请求里重复出现，夹具体积随步数成倍增长。夹具里用 `{"$text": {seed, chars, sha256}}`、`{"$png": 素材名}` 标记，加载时由 `check.py` 展开；展开后的哈希对不上直接报错，防生成器漂移。
- **同一轮 30 次循环不能每步都存检查点**：每个检查点的历史随步数线性变长，所有检查点合起来是平方增长。T1-12 取 5 个检查点时单文件 464 KB，改取第 1、16、31 条 assistant 消息后 243 KB；步间前缀稳定性靠这几个检查点之间的 C3 检查。
- **官方文档地址会跳转**：Gemini 文档 `ai.google.dev` 301 到 `aistudio.google.com`，且默认展示新的 Interactions API（`function_call` 步骤、`call_id`），`generateContent` 的 `functionCall`、`thoughtSignature` 要加 `?generate-content=true`。读文档时先确认是哪一套 API。
- **官方文档的模型名和时间会前进**：Anthropic 的手动思考（`type: "enabled"`）已标弃用，较新模型直接 400；样例一律用 `adaptive` 加 `output_config.effort`，模型 ID 全部用 `SYNTH-*-MODEL` 占位，避免把某个型号的行为写成断言。
- **反例必须在「该违反的地方」才算应用**：Gemini 前一轮里的占位签名被丢掉不违反任何规则（只有当前轮强制），所以丢签名的反例只作用于当前轮的首个 `functionCall`；真实签名与占位值的反例也分开（挪动占位值是 G2，挪动真实签名是 G1）。反例写松了会得到「全部抓到」的假象。
