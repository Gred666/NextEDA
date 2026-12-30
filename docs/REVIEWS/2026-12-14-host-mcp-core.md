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

---

# 第二轮 Verifier 打磨记录：提交 `da2a41d` 增量深查（非阻塞 MCP / `racy-clean` / 范围化转正 / 交付包 / 工具钉住）

- **日期**：2026-12-14
- **模式**：打磨（五轮深查：`整体 -> 代码 -> 体验 -> 性能 -> 回归`）
- **范围**：PR #222 分支 `antigravity/host-mcp-core` 提交 `da2a41d` 的增量改动及其上下游交互，覆盖 `crates/host/src/{workspace.rs,bundle.rs,plugins.rs,mcp.rs,lib.rs}`、`crates/host/tests/mcp_stdio.rs`、`docs/工程宿主.md` 与 `docs/验收表.md`。
- **Verifier**：Antigravity / `gemini-4-neon`

---

## 五轮审查过程与发现

### 第一轮（整体架构、契约边界与文档实测核验）

**看了什么**：对照 `AGENTS.md`、`docs/ENGINEERING.md`、`docs/架构设计.md`、`docs/插件规范.md` 与 `docs/工程宿主.md`，使用 `cargo tree -p nexteda-host --edges normal --prefix none --no-dedupe` 核对依赖数，复跑 `Cargo.lock` 净增统计与 501 文件 / 119.3 MiB Release 基准，检查文档链接与测试数量口径。

- **文档真实性复验**：`Cargo.lock` 净增确为 `42` 包（66 → 108），引入 `zip 4.6.1` 确为 `0` 新包 / `1` 行依赖边；501 文件 / 119.3 MiB 基准独立复测 `workspace_status` 中位数 `22.49 ms`（文档录 `21.04 ms`）、范围副本创建 `71.36 ms`（文档录 `79.93 ms`），数据诚实可复现。
- **发现并修复 1 处文档瑕疵**：`docs/工程宿主.md:3` 链接到不存在的 `[开放工作区调研与设计](../开放工作区.md)`（断链），且第 13 行引入 `zip` 后 `nexteda-host` 正常依赖实为 `80` 个（原注 `76` 为引入 `zip` 前数据）。已修复断链并同步精确依赖与测试计数。

### 第二轮（代码正确性、安全、Windows 边界与并发）

**看了什么**：逐行审查 `workspace.rs`、`bundle.rs`、`plugins.rs` 与 `mcp.rs` 的大小写与重解析点处理、只读隔离、原子写盘、范围工作副本四步事务、`racy-clean` 时钟窗口、ZIP 打包与 MCP 供应链防投毒/防遮蔽逻辑。

确认并修复 6 项正确性与安全缺陷：

1. **【安全】Windows 大小写及尾随点/空格绕过 `.git` 与 `.nexteda` 保留目录保护**（`crates/host/src/workspace.rs` `is_reserved_dir_name` / `collect_fingerprints_incremental` / `collect_listed_files`）
   - **触发**：原实现用大小写敏感的 `matches!(..., ".git" | ".nexteda")`。在 Windows NTFS 下，`read_visible_file(root, ".NEXTEDA/state.json", ...)`、`read_visible_file(root, ".GIT/HEAD", ...)`、`read_visible_file(root, ".git./HEAD", ...)`、`list_visible_files(root, Some(".NEXTEDA"), ...)`、`create_workcopy("bad-scope", Some(".NEXTEDA"))` 均可直接穿透隔离；工作副本中写入 `.NEXTEDA/pwn.txt` 更可通过 `promote_workcopy` 覆写宿主运行态目录。
   - **修法**：新增 `is_reserved_dir_name`（去除尾随 `.`/空格后不区分 ASCII 大小写比对 `.git` 与 `.nexteda`），在目录遍历、文件读写、范围校验与工作副本转正路径上统一拦截。
   - **证据与变异对照**：新增 `reserved_dirs_reject_case_and_trailing_dot_variants`（修前失败，实际泄露 `.NEXTEDA/state.json`）；变异恢复大小写敏感比对后该测试失败（退出码 `101`）。

2. **【安全】Windows 下 `ReadonlyWorkspace::open_with_cache_dir` 缓存 containment 检查被 `\\?\` 前缀绕过**（`crates/host/src/workspace.rs` `ReadonlyWorkspace::open_with_cache_dir`）
   - **触发**：`root` 经 `canonicalize()` 带 `\\?\C:\...` 前缀，而 `cache_dir` 未规范化（如 `dir.path().join("sneaky-cache")`），导致 `cache_dir.starts_with(&root)` 在 Windows 上恒为 `false`，只读缓存可直接落盘至目标项目内。
   - **修法**：新增 `resolve_path_for_containment`（逐段解析符号链接/相对路径与 `..`）及 `path_is_within`（剥离 `\\?\` 并在 Windows 上按 `/` 边界大小写不敏感比对）。
   - **证据与变异对照**：新增 `readonly_workspace_rejects_cache_dir_inside_project_root`（修前失败）；变异回退为 `!cache_dir.starts_with(&root)` 后测试失败（退出码 `101`）。

3. **【安全 / 正确性】`export_bundle` 只读穿透写目标目录、未禁写 `.git/`、二次导出自包含 ZIP 循环及 `MANIFEST.json` SHA-256 漏算尾换行**（`crates/host/src/bundle.rs` `export_bundle`）
   - **触发**：① `--readonly` 模式下传入项目内路径会向目标仓库写出 ZIP，且受管模式 `UserEditing` 交接期未阻断项目内写盘；② 仅禁 `.nexteda/` 未禁 `.git/`；③ 输出到 `artifacts/delivery.zip` 并二次导出时，旧 ZIP 被打进新 ZIP 形成自包含循环；④ `manifest_sha256` 未包含实际写入 ZIP 的末尾 `\n`，导致解压校验必败。
   - **修法**：用 `path_is_within` 同步封禁 `.nexteda/` 与 `.git/`，并在目标位于项目根内时拒绝只读模式写盘、在受管模式强制 `ensure_host_controlled()`；排除输出文件自身路径防自包含；先 `push(b'\n')` 再计算 `manifest_sha256`。
   - **证据与变异对照**：新增 `export_bundle_protects_readonly_git_self_inclusion_and_exact_manifest_sha`（修前失败）；变异将 `push(b'\n')` 移到哈希之后，测试失败（退出码 `101`）。

4. **【正确性 / 数据安全】`promote_workcopy` 先写后删导致 Windows 大小写改名删丢文件、文件↔目录互换失败，及单文件删 scope 误报 `unknown_outcome` / 缺 `unknown_outcome` 持久化防重放**（`crates/host/src/workspace.rs` `create_workcopy` / `diff_workcopy` / `promote_workcopy` / `load_workcopy`）
   - **触发**：① 先 `added/modified` 后 `removed` 在 Windows 上执行 `p1.esch2 -> P1.esch2` 时会覆写后再删掉新文件，且 `foo -> foo/child.txt` 与 `sub/old.txt -> sub` 均中途失败；② 单文件 `scope` 在副本被删除后，`post_live_fp` 因 `"scope path not found"` 报错并误标 `unknown_outcome`；外部删掉 scope 目录时 `diff_workcopy` 崩溃而非报告 `source_drift.removed`；③ 真实 `unknown_outcome` 后未在 `WorkcopyMeta` 落盘禁重放标记；④ `load_workcopy` 未核对 `meta.run_id` 与 `meta.scope` 合法性；⑤ 空 `scope` 目录未在副本中创建目录，且 `rename` 后落 `.meta.json` 失败会遗留孤立副本目录；⑥ `handover`/`reclaim`/`promote` 先改内存 `self.state` 再写盘。
   - **修法**：`promote_workcopy` 改为先删后写并递归清理空父目录（止于 scope/项目根）；`scan_fingerprints_incremental` 在 diff/promote 阶段允许 `allow_missing_scope` 返回空集；私有 `WorkcopyMeta` 增加 `#[serde(default)] promote_unknown_outcome: bool` 落盘永久阻断重放；`load_workcopy` 校验 `run_id` 与 `scope`；空 scope 预建目录、失败清理 `dest`、先原子写 `next_state` 再提交内存状态。
   - **证据与变异对照**：新增 `promote_handles_case_rename_type_swap_deleted_file_scope_and_unknown_outcome_no_replay`（修前失败）；变异去掉 `!meta.promote_unknown_outcome` 守卫后测试失败（退出码 `101`）。

5. **【安全】`plugins.rs` Tool Shadowing slug 碰撞、分隔符注入 `__`、`mcp-pins.json` 断链符号链接与版本校验缺失**（`crates/host/src/plugins.rs` `plugin_tool_slug` / `load_plugins` / `verify_or_pin_plugin_tools` / `ensure_safe_relative`）
   - **触发**：① `nexteda.a-b` 与 `nexteda-a.b` 产生相同 slug `nexteda_a_b`，可同时通过 `load_plugins` 与 `verify_or_pin_plugin_tools` 造成 Tool Shadowing；`nexteda..evil` / `nexteda.` 会在 slug 中产生 `__` 或尾 `_`；② `verify_or_pin_plugin_tools` 用 `pin_path.is_file()` 跟随符号链接，放过断链或指向目录的 junction；未校验 `version == 1`；父目录不存在时未建目录；③ `ensure_safe_relative` 未拒 `\` 导致 Windows 清单哈希与 Unix 不一致。
   - **修法**：抽取 `plugin_tool_slug` 禁止首尾与连续分隔符，在 `load_plugins` 与 `verify_or_pin_plugin_tools` 双端拦截 slug 碰撞；改用 `fs::symlink_metadata` 严拒非普通文件与链接、强制 `version == 1`、按需安全建父目录；拒绝 `\` 路径。
   - **证据与变异对照**：新增 `plugin_namespace_blocks_slug_collisions_separator_smuggling_and_bad_pins`（修前失败）；变异移除 `verify_or_pin_plugin_tools` 中的 slug 碰撞检查后测试失败（退出码 `101`）。

6. **【安全 / 正确性】固定临时文件名并发踩踏/符号链接跟随、整秒文件系统 `racy-clean` 窗口不足与 `.nexteda/` 内部运行态文件符号链接校验缺失**（`crates/host/src/workspace.rs` `create_unique_temp_file` / `visit_file_for_fingerprint` / `ensure_regular_file_or_absent`）
   - **触发**：① 固定 `.{name}.nexteda.tmp` + `File::create` 在只读多进程共享 `cache_dir` 时互相截断并可跟随预置符号链接；② 整秒截断时间戳（`mtime_ns % 1_000_000_000 == 0`，如 1s/2s 文件系统）在 40 ms 后即突破 25 ms 窗口漏检同秒覆写；③ `.nexteda/{state,fingerprints,baseline}.json` 与 `audit/evidence.jsonl` 读写未检查重解析点。
   - **修法**：新增 `create_unique_temp_file`（PID + 原子序号 + `create_new(true)`）统一替换全部原子写盘路径；整秒 `mtime` 自动采用 2 s 守卫窗口（亚秒级 NTFS/ext4/APFS 保持 25 ms）；对全部运行态文件统一 `ensure_regular_file_or_absent`。
   - **证据与变异对照**：新增 `legacy_v1_fingerprints_migrate_and_whole_second_racy_guard_catches_overwrite` 及 `workspace_rejects_linked_nexteda_and_linked_project_doc` 内 `.nexteda/state.json` junction 用例（修前失败）；变异撤掉 `WHOLE_SECOND_RACY_WINDOW_NS` 后测试失败（退出码 `101`）。

### 第三轮（体验与 MCP 协议契约可读性）

**看了什么**：以真实 MCP 客户端（`mcp_stdio` 跨进程测试）检查 `tools/list` 标注、非法/错类型参数反馈、`resources/subscribe` / `unsubscribe` 边界与错误文案。

确认并修复 3 项体验与协议瑕疵（合入 `crates/host/src/mcp.rs` 与 `workspace.rs`）：

7. **【好用 / 安全】`resources/subscribe` 放行任意不存在 URI（可无界占用内存并推送幽灵通知）**（`crates/host/src/mcp.rs:510-560`）
   - **修法**：新增 `is_known_resource_uri` 校验 `subscribe` 目标必须为已声明的 `workspace/state`、项目文档或已加载 `pack` 文件，未知 URI 立即返回 `resource_not_found`；按变更类型区分是否通知文档订阅者。
   - **证据与变异对照**：新增 `mcp_stdio_validates_args_subscriptions_and_destructive_annotations`（覆盖非法 URI 拒绝与 `unsubscribe` 后停推）；变异移除 `is_known_resource_uri` 拦截后测试失败（退出码 `101`）。

8. **【好用】MCP 可选参数类型错误静默退回默认值 & `EvidenceInput` 吞掉拼写错误字段**（`crates/host/src/mcp.rs`、`crates/host/src/workspace.rs:196`）
   - **触发**：传入 `scope: ["hardware"]` 静默退回全盘拷贝、`maxBytes: 0` / `maxEntries: "ten"` / `includeReferences: "true"` 静默忽略、`file: "project.md"`（误写单数）静默丢弃文件绑定。
   - **修法**：新增 `optional_str` / `optional_bool` / `optional_usize_in_range` 严格校验类型与范围，并为 `EvidenceInput` 加上 `#[serde(deny_unknown_fields)]` 与 JSON Schema `additionalProperties: false` 对齐。

9. **【好用】破坏性工具误标 `destructiveHint = false`**（`crates/host/src/mcp.rs:141-164,671`）
   - **修法**：为会覆写/删除工作区文件的 `workspace_promote_workcopy` 与永久删除副本目录的 `workspace_discard_workcopy` 设置 `destructive(true)`，使 MCP 客户端准确呈现风险提示。

### 第四轮（性能测量与热路径优化）

**量了什么**：在 Windows x64 Release 模式使用 501 文件 / 119.3 MiB 模拟硬件工程（`hardware/board1` 60 文件 1.76 MiB + `artifacts/` 40 文件 10 MiB + `references/` 399 文件 107.5 MiB + `project.md`）与 40 MiB 全盘工程，定位到三处真实 I/O 浪费：
- `promote_workcopy` 在 `scope` 模式下已对范围目录做完强制全量复核，尾部又调用 `fingerprints_forced()` 重算全部 107.5 MiB 未改动 `references/`；全盘模式下更是连扫 2 遍全库；
- `export_bundle` 连扫 3 遍全工程指纹（`status()` + `fingerprints()` + `list_evidence()`），且每个打包文件先独立哈希读一遍、再打开压缩读第二遍（同时存在哈希与打包间的 TOCTOU）；
- `create_workcopy` 预扫哈希 + `fs::copy` + 回读 `staging` + 复核源盘共 4 遍读盘；`read_visible_file` 截断分支存在冗余双遍 `from_utf8`。

**修法**：
- `promote_workcopy`：全盘模式直接复用已验证的 `(post_live_fp, post_live_idx)`；范围模式复用 `racy-clean` 增量索引避免重哈希未改动 `references/`；
- `export_bundle`：合并为单遍 `fingerprints_only()` + `list_evidence_with_fingerprints()`，ZIP 循环改为单次打开流式边更新 `Sha256` 边写入压缩流（消除 TOCTOU 且读盘减半）；
- `create_workcopy`：流式 `copy_tree_hashing` 边拷贝边算源哈希，仍保留 `scan_fingerprints_strict(&staging)` 回读与 `post_source_fp` 复核（零安全降级，省 1 整遍源盘读取）；`read_visible_file` 消除多余 `while` 双遍 UTF-8 扫描。

**同条件 Release 前后实测对比**（Windows x64，`--release`，各连续跑 5 次 / 40 MiB 组 3 次取中位数）：

| 场景 | 优化前（`da2a41d`） | 优化后（本轮） | 提升 |
| --- | ---: | ---: | --- |
| 501 文件 / 119.3 MiB 稳态 `workspace_status` | `22.49 ms`（`22.94, 22.12, 22.49, 27.43, 21.41`） | **`20.59 ms`**（`20.59, 19.96, 19.03, 20.65, 21.62`） | 保持高效（`-8.4%`） |
| 范围 `create_workcopy(hardware/board1)` | `71.36 ms`（`80.57, 71.36, 67.54, 71.36, 70.88`） | **`64.80 ms`**（`64.80, 67.04, 64.94, 53.22, 54.05`） | 快 **1.10×**（`-9.2%`） |
| 范围 `promote_workcopy(hardware/board1)` | `182.82 ms`（`182.82, 176.07, 190.75, 184.63, 172.75`） | **`78.43 ms`**（`80.91, 78.43, 81.58, 65.52, 71.76`） | 快 **2.33×**（`-57.1%`） |
| `export_bundle`（11.8 MiB 交付包） | `131.27 ms`（`133.71, 131.27, 125.24, 122.32, 131.63`） | **`75.99 ms`**（`86.06, 75.99, 76.44, 71.07, 69.56`） | 快 **1.73×**（`-42.1%`） |
| 40 MiB 全盘 `create_workcopy` | `158.81 ms`（`160.05, 158.78, 158.81`） | **`149.96 ms`**（`157.68, 149.96, 135.95`） | 快 **1.06×**（`-5.6%`） |
| 40 MiB 全盘 `promote_workcopy` | `161.63 ms`（`161.63, 156.87, 176.13`） | **`111.64 ms`**（`130.77, 111.64, 110.49`） | 快 **1.45×**（`-30.9%`） |

### 第五轮（回归、Diff 复检与全量自验）

**做了什么**：逐文件复检 `git diff`，确认无临时文件、无未授权接口破坏、无治理文件改动，全量运行格式、静态检查、单元/集成测试与 CLI 冒烟，本轮无新发现。

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked --quiet -p nexteda-host -- --version
cargo run --locked --quiet -p nexteda-host -- plugins plugins
```

- **结果**：`nexteda-host` **23/23** 单元测试 + **4/4** 跨进程 `mcp_stdio` 集成测试、`nexteda-plugin-sdk` **2/2**、`nexteda-eda-jlceda` **29/29** 离线测试（6 条依赖本机 JLCEDA CLI / 超时固件的 `#[ignore]` 保持不变），共 **58 passed, 0 failed**；`cargo fmt --check` 与 `cargo clippy -D warnings` 全绿。

---

## 本轮改动文件清单

- `crates/host/src/workspace.rs`
- `crates/host/src/bundle.rs`
- `crates/host/src/plugins.rs`
- `crates/host/src/mcp.rs`
- `crates/host/src/lib.rs`
- `crates/host/tests/mcp_stdio.rs`
- `docs/工程宿主.md`
- `docs/验收表.md`
- `docs/REVIEWS/2026-12-14-host-mcp-core.md`

## 本轮遗留与风险记录

- **MCP `2025-06-18` 工具扩展字段（`title` / `outputSchema`）钉住覆盖（留待 #228 讨论）**：当前公开结构体 `McpToolDescriptor` 包含 `name / description / input_schema / annotations`；后续接入真实 Layer 2 进程插件代理（#228）前，建议由用户确认是否扩展 `McpToolDescriptor`（或对原始 `tools/list` JSON 对象整体规范化哈希），防止恶意外部服务器借 `title` / `outputSchema` 绕过 Tool Poisoning 钉住。
- **只读多进程并发写 `mcp-pins.json` / `audit.jsonl`（未在当前单进程 MCP 会话中复现）**：已通过唯一临时名 + `create_new(true)` 消除只读共享缓存原子替换踩踏，但只读模式按设计无全局文件锁，若外部同时启动两个 `--readonly` 进程并发追加同一项目的 `audit.jsonl` / `evidence.jsonl` 可能产生重复序号（后续若支持多只读并发写入可按需在缓存目录加独立锁）。
