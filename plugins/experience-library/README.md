# 本机经验库（`nexteda.experience`）

记住哪些器件在真板上验证过、在什么条件下验证的，和用户明确说过的偏好，跨项目查。写入前逐条给用户看，点了同意才写。

- `experience_query`：查，不改任何东西。
- `experience_write`：记录、作废、导出备份、挑几条做成经验包。
- 数据只在本机：宿主给插件的文件夹 `<数据目录>/plugin-data/nexteda_experience/`。插件不联网。
- 可选语义检索（#620）：声明只读资料包 `nexteda.pack-experience-e5-small`（分片 `<= 12 MiB` ONNX 权重 + `model-manifest.json` + `tokenizer.json`，纯数据无代码）。未安装或模型包异常时自动退回 FTS5 + 数值归一检索并明示 `semantic.status`；装上后由 `rten` 在插件进程内做向量召回，仅语义相近的结果标明 `matchKind: "semantic"`。

用 Rust 写，编成 WebAssembly 发布（`node scripts/build-plugins.mjs`，开启 `+simd128`，要装 clang）。设计和实测见 `docs/经验库.md`。

运行 150 题基准（带真实精简版 `multilingual-e5-small` 资料包）：

```powershell
$env:NEXTEDA_E5_MODEL_PACK = "<pack-experience-e5-small 目录>"
cargo test --locked --release -p nexteda-experience --test experience_search experience_search_rten_semantic_benchmark -- --ignored --nocapture
```
