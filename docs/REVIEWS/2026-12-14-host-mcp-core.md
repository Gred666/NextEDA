# Verifier 打磨记录：Rust 薄工程宿主（PR #222 / `crates/host`）

- **日期**：2026-12-14
- **模式**：打磨（五轮深查：`整体 -> 代码 -> 体验 -> 性能 -> 回归`）
- **范围**：PR #222（分支 `antigravity/host-mcp-core`，审前基线提交 `03cb8f4`），覆盖 `crates/host`（开放工作区保护、人机交接球权、隔离工作副本、六级证据口径、三层插件加载与 Layer 1 数据包校验、标准 `rmcp` stdio MCP 网关）与 `docs/工程宿主.md`。
- **Verifier**：Antigravity / `gemini-4-neon`

---

## 五轮审查过程与发现

### 第一轮（整体架构与契约边界）

**看了什么**：对照 `docs/架构设计.md` L3、`docs/插件规范.md`、`docs/ENGINEERING.md` 与 `AGENTS.md`，核对治理文件未越界、`docs/工程宿主.md` 调研节数据真实性（`rmcp 3.13.0` / `wasmtime 49.0.7` / `ed25519-dalek 3.0.0` 实测数据），以及 MCP `2025-06-18` `structuredContent` 协议契约。

- 未发现架构越界或治理文件擅改。
- **遗留边界（已在文档标明未实现）**：Layer 2 Wasmtime 沙箱运行器、Layer 3 受控进程插件监管器、官方 Ed25519 公钥验签属于后续 PR 范围。

### 第二轮（代码正确性、安全与异常路径）

**看了什么**：逐行审查 `crates/host/src/workspace.rs`、`plugins.rs`、`mcp.rs`、`main.rs` 与 `crates/plugin-sdk/src/lib.rs` 的文件 I/O、路径规范化、重解析点/符号链接处理、原子落盘与崩溃恢复路径。

确认并修复 6 项正确性与安全缺陷：

1. **【安全】符号链接 / Windows 重解析点逃逸**（`crates/host/src/workspace.rs:208,720-749`、`crates/host/src/plugins.rs:53-135`）
   - **触发**：`read_workspace_doc`、`present_workspace_docs`、`ManagedWorkspace::open_or_init`（`.nexteda` / `.nexteda/workcopy`）以及插件目录与文件哈希（`load_plugins`、`compute_plugin_content_sha256`、`read_pack_file`）原先直接 `Path::is_file()` / `fs::create_dir_all()` / `fs::read()`，会跟随符号链接或 Windows Junction（`FILE_ATTRIBUTE_REPARSE_POINT`）越出工作区或插件目录读/写外部文件。
   - **修法**：引入 `is_link_or_reparse`（跨平台检查 `is_symlink()` + Windows `0x400` 重解析点位）；在 `.nexteda` / `.nexteda/workcopy` 初始化、`read_doc` / `present_docs`、插件根目录遍历与逐段路径校验中统一使用 `fs::symlink_metadata` 拒绝链接。
   - **证据与变异对照**：新增 `plugin_hash_rejects_linked_subdirectories` 与 `workspace_rejects_linked_nexteda_and_linked_project_doc`（真实调用 Windows `mklink /J` / Unix `symlink`）。修改前测试失败（宿主管态直接穿透 `.nexteda` junction 在目录外生成了 `lock`/`state.json`）；变异去掉 `plugins.rs` 重解析点守卫后测试退出码 `101`。

2. **【正确性】`create_workcopy` 非原子目录落盘且缺失 `started`/`failed` 审计**（`crates/host/src/workspace.rs:387-464`）
   - **触发**：原先直接向 `.nexteda/workcopy/<runId>` 逐文件复制，复制中途源目录被外部改动或 I/O 失败会留下半截工作副本目录，且只记录了完成后的单条审计日志，未形成可追溯的 `started -> done/failed` 生命周期，也不复核复制后的源目录指纹。
   - **修法**：先追加 `status = "started"` 审计记录；复制到 `.nexteda/workcopy/.staging-<runId>` 暂存目录；同时核对 `copied_fp == source_fp && post_source_fp == source_fp` 后原子 `fs::rename` 到目标目录，失败时清理暂存目录并记录 `status = "failed"`。
   - **证据与变异对照**：在 `managed_workspace_locks_handover_staleness_and_honesty` 中校验 `started` + `done` 审计记录；变异改写 `started` 状态后测试失败（退出码 `101`）。

3. **【正确性】JSONL 追加未单次缓冲、重启序号误用行数、相对路径未规整 `./`**（`crates/host/src/workspace.rs:220-235,492-500,751-787`）
   - **触发**：① `append_jsonl` 原先分两次 `write_all`（JSON + `\n`）易在中途异常时撕裂行；② `open_or_init` 用 `.lines().count()` 估算 `next_seq`/`next_evidence_id`，遇空行会跳号且吞掉坏 JSON 行；③ `record_evidence` 直接拿原始 `files` 键查指纹表，传入 `./project.md` 误报文件不存在。
   - **修法**：单次缓冲后 `write_all` + `sync_data`；启动时严格反序列化 `audit.jsonl` / `evidence.jsonl`（跳过空行、坏行立即报错）并取 `max(seq)+1` / `max(id)+1`；新增 `normalize_rel_path` 规整 `./` 与 `\` 并拒绝 `..` 与绝对路径。
   - **证据与变异对照**：新增 `sequence_recovery_ignores_blank_lines_and_rejects_corrupt_jsonl` 与 `evidence_normalizes_curdir_and_rejects_traversal`；两项变异均导致对应测试失败（退出码 `101`）。

4. **【正确性】重复插件 ID 静默覆盖**（`crates/host/src/plugins.rs:47-86`）
   - **触发**：两个插件目录声明相同 `manifest.id` 时，`load_plugins` 原先无报错同时加载，导致 `pack_read` 按首匹配返回不确定结果。
   - **修法**：维护 `BTreeSet` 检查唯一性，发现重复 `manifest.id` 立即失败；同时在 `plugins_root` 为非目录时附带路径上下文报错。
   - **证据与变异对照**：新增 `duplicate_plugin_ids_and_symlinked_plugin_dirs_are_rejected`；变异移除 `seen_ids.insert` 后测试失败（退出码 `101`）。

### 第三轮（体验与错误信息可读性）

**看了什么**：检查 Windows 路径返回、MCP 错误文案与 CLI 用法报错，以真实 MCP 客户端（含 `mcp_stdio` 集成测试与 Node `@modelcontextprotocol/sdk` 客户端）视角逐项调用。

确认并修复 2 项体验瑕疵：

5. **【好用】Windows `canonicalize()` 泄露 `//?/C:/...` 原始路径前缀**（`crates/host/src/workspace.rs:593,616,435,680-690`）
   - **触发**：在 Windows 上 `Path::canonicalize()` 返回 `\\?\C:\...`，原先简单 `.replace('\\', "/")` 导致 `workspace_status.root` 与 `WorkcopyInfo.path` 输出非标准的 `//?/C:/...`，上游 Agent 拼路径或展示给用户时易错且难以阅读。
   - **修法**：新增 `display_path(&Path)` 剥离 `\\?\UNC\`（转为 `//server/share/...`）与 `\\?\` 前缀。
   - **证据与变异对照**：新增 `display_path_strips_windows_verbatim_prefix` 并在 `mcp_stdio.rs` 断言 `workspace_status.root` 不含 `//?/`；变异去掉前缀剥离后测试失败（退出码 `101`）。

6. **【好用】MCP 工具/资源报错吞掉 `anyhow` 根因链**（`crates/host/src/mcp.rs:257,315,333`）
   - **触发**：`call_tool` 与 `read_resource` 原先用 `err.to_string()`，当参数校验失败（如 `workspace_record_evidence` 传入非法 `source: "bogus_source"`）时，MCP 客户端只收到 `"invalid workspace_record_evidence args"`，看不到具体哪个字段/枚举出错。
   - **修法**：改为 `format!("{err:#}")` 输出完整单行根因链。
   - **证据与变异对照**：在 `mcp_stdio_managed_handover_staleness_and_workcopy` 中先写断言要求错误文本包含 `bogus_source`，修前复现失败（实际返回 `"invalid workspace_record_evidence args"`），修后转绿。

### 第四轮（性能测量与瓶颈定位）

**量了什么**：定位 `WorkspaceSession::status()` 与文件指纹扫描的热路径。发现两处明显浪费：
- `status()`（`crates/host/src/workspace.rs:587-626`）先全盘扫一遍 `ws.fingerprints()`，再调 `ws.list_evidence()` 在内部又全盘扫了第二遍（2× 磁盘 I/O + 2× SHA-256）；
- `hash_file` 原先用 `fs::read(path)` 将整个文件一次读入堆内存，大工程/大二进制制品（如 Gerber/3D STEP/PDF Datasheet）存在内存峰值放大；
- `HostMcpServer`（`crates/host/src/mcp.rs:29,41,234-239`）原先每次 `list_tools` / `call_tool` 都重新分配并构造 10 份 JSON Schema。

**修法**：
- 引入 64 KiB 流式分块 `hash_file_streaming`；
- 新增 `list_evidence_with_fingerprints(&self, current_fp)`（空证据时直接短路返回），让 `WorkspaceSession::status()` 单遍扫描复用指纹；
- 在 `HostMcpServer::open` 预构建并缓存 `Arc<Vec<Tool>>`。

**同条件前后实测**（201 个工程文件、总计 32.7 MiB 合成项目，Windows x64 debug 二进制，`nexteda-host mcp` 真实跨进程 stdio 往返调用 `workspace_status`，各连续测 5 次取中位数）：

| 版本 | 5 次测量（ms） | 中位数（ms） | 对比 |
| --- | --- | --- | --- |
| 优化前（双遍扫描 + `fs::read`） | `1019.2, 1021.1, 996.0, 1014.2, 1105.3` | **1019.2** | 基线 |
| 优化后（单遍复用 + 64 KiB 流式） | `509.3, 506.2, 530.1, 507.9, 531.5` | **509.3** | **提速 ~2.00×（耗时 -50.0%）**，单文件哈希缓冲恒定 64 KiB |

### 第五轮（回归与全量自验）

**做了什么**：重新通读 `git diff origin/main...HEAD` 全量改动，确认零临时文件、零 `CRLF` 混入、零 clippy 警告，全量重跑 Rust 测试套件，无新发现。

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

- **结果**：`nexteda-host` 10/10 单元测试 + 2/2 跨进程 `mcp_stdio` 集成测试、`nexteda-plugin-sdk` 2/2、`nexteda-eda-jlceda` 29/29（5 条依赖本机 JLCEDA CLI 的 `#[ignore]` 保持不变），共 **43 passed, 0 failed**。

---

## 改动文件清单

- `crates/host/src/workspace.rs`
- `crates/host/src/plugins.rs`
- `crates/host/src/mcp.rs`
- `crates/host/src/lib.rs`
- `crates/host/tests/mcp_stdio.rs`
- `docs/工程宿主.md`
- `docs/REVIEWS/2026-12-14-host-mcp-core.md`

## 遗留与未验项

- **后续 PR 范围（非本 PR 缺陷）**：Layer 2 Wasmtime 沙箱与 `wasm-fab-check`、Layer 3 受控进程插件监管器与凭据隔离、官方发布插件 Ed25519 公钥验签。
- **风险（已记录，未在当前单宿主锁模型下复现）**：`.nexteda/lock` 保障同机多宿主实例互斥，但若外部进程在未持锁状态下强行修改 `.nexteda/state.json`，下次打开时反序列化会快速报错而非静默损坏。
