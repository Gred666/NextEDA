# 本机经验库（`nexteda.experience`）

记住哪些器件在真板上验证过、在什么条件下验证的，和用户明确说过的偏好，跨项目查。写入前逐条给用户看，点了同意才写。

- `experience_query`：查，不改任何东西。
- `experience_write`：记录、作废、导出备份、挑几条做成经验包。
- 数据只在本机：宿主给插件的文件夹 `<数据目录>/plugin-data/nexteda_experience/`。插件不联网。

用 Rust 写，编成 WebAssembly 发布（`node scripts/build-plugins.mjs`，要装 clang）。设计和实测见 `docs/经验库.md`。
