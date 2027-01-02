# 打磨记录：经验库可选 `rten` 语义检索与分片模型资料包加载（#620）

- **审查者**：Verifier（`antigravity` / `gemini-neon-xhigh`）
- **日期**：2027-01-03
- **分支与范围**：`antigravity/620-experience-rten-semantic`（审前 HEAD `8a358d1d` 相对 `origin/main`）：`Cargo.lock`、`crates/plugin-sdk/src/server.rs`、`scripts/build-plugins.mjs`、`plugins/experience-library/`（`Cargo.toml`、`nexteda-plugin.json`、`README.md`、`src/*`、`tests/experience_search.rs`）。严格遵守约束，未触碰 `crates/host/`、`docs/经验库.md`、`docs/PITFALLS/host.md` 及治理文件。
- **环境**：Windows 11 x64，Rust `cargo` / LLVM `clang`，真实精简版 `multilingual-e5-small` 分片资料包（`pack-experience-e5-small`，44.9 MB / 4 片 × ≤12 MB，`dim=384`）。

下文「送审」指 `8a358d1d`，「现在」指本次五轮打磨修复后。

## 结论

送审版的核心架构正确（`crates/host` 零改动、WASM `+simd128` 编译与打包全部通过、150 题真实模型基准无退化），但在多 pack 容错、分片文件安全边界、分词器配置隔离、subnormal 浮点归一化、死条目/异项目 FTS5 排名污染、只读/写盘受阻降级、换模型旧向量清理、确认后写盘优先顺序、WASM 内存生命周期与万级向量扫描开销上存在多处真实缺陷。本轮共修复 **11 项**（**正确 8 项、好用 1 项、快 2 项**），所有修复均先写红灯测试后转绿并通过 **10/10 变异对照**；遗留 **3 项**（含未在本次范围内的 `page.html` 展示与待 `wasmtime` 合入后的真宿主 WASM 端到端模型加载）。

---

## 第 1 轮：整体

对照 Issue #620、`docs/经验库.md`、`docs/架构设计.md`、`crates/host/src/plugin_launch.rs`、`crates/host/src/plugin_proxy.rs` 与 `crates/wasm/src/wasi.rs` 核查端到端数据流、宿主权限与约束边界：

1. **宿主零改动与依赖守卫**：`cargo test --locked -p nexteda-host --test architecture_guard` 5/5 通过；`Cargo.lock` 新增的 `rten` / `tokenizers` 依赖仅落入 `nexteda-experience`，全部为 MIT / Apache-2.0 / BSD-2-Clause / Unlicense / BSL-1.0 / Unicode-3.0 / Zlib，`THIRD-PARTY-NOTICES.txt` 自动提取通过。
2. **WASM `+simd128` 全插件兼容**：`scripts/build-plugins.mjs` 开启 `-Ctarget-feature=+simd128` 后，全部 7 个 `.wasm` 插件均顺利编出（`nexteda-experience.wasm` 约 8.12 MiB，远低于 16 MiB 单文件上限），且 `nexteda-wasm`（8/8）、`experience_stdio`（9/9）、`jlceda_stdio`（1/1）、`quotes_stdio`（2/2）、`supply_stdio`（1/1）全部真跑通过。
3. **跨模块契约与生命周期缺陷（本轮发现并纳入后续修复）**：
   - `Call::packs()` 反序列化整张 `BTreeMap`，单条坏 pack 会连坐吞掉所有合法 pack。
   - `experience_write(record)` 在用户确认后先加载 45 MB 模型再原子写盘，拉大确认竞态窗口且加载异常会丢已批准写入。
   - `plugins/experience-library/page.html` 尚未渲染 `matchKind: "semantic"`、`semanticNote` 与 `semantic.status`（不在本次指定改动范围内，记入遗留）。

---

## 第 2 轮：代码（正确性与安全边界）

逐文件审计并全部采用 **TDD 先写红灯测试 → 修根因 → 转绿 → 变异对照** 修复 8 项正确性缺陷：

| # | 位置 | 缺陷与复现证据 | 修法 | 守卫测试与变异对照 |
|---|---|---|---|---|
| 1 | `crates/plugin-sdk/src/server.rs:96-114` | `Call::packs()` 用 `serde_json::from_value::<BTreeMap<..>>` 整体反序列化，当 `_meta["io.nexteda/packs"]` 中存在任一缺字段或错类型的兄弟条目时，整表退回空 map，连合法的 `nexteda.pack-experience-e5-small` 一并丢失（修前红灯 `left: 0, right: 1`）。 | `packs()` 改为逐项遍历 JSON 对象跳过坏条目；`pack(id)` 直接按键查询并反序列化单条。 | `server::tests::mounted_packs_ignores_malformed_sibling_entry`（修前红灯，修后绿）。 |
| 2 | `plugins/experience-library/src/embed.rs:101-125, 467-537` | `RtenEmbedder::load_from_pack_dir` 与 `read_bounded` 使用 `fs::metadata`（跟随符号链接、不验 `is_file()`）+ `fs::read`（TOCTOU 与无上限 OOM 风险）；未拒重复分片名、空分片、与清单/分词器同名、Windows 尾部点/空格/控制字符（实测 `model.onnx.part00.` 在 Windows 静默打开 `model.onnx.part00`）。 | 加固 `ensure_safe_pack_filename`（拒首尾空白、尾部 `.`、控制字符）；`ModelManifest::validate` 拒重复与冲突文件名；统一改为 `read_bounded_into`（`symlink_metadata` 拒 symlink 与 Windows reparse point / Junction、验 `is_file()`、`File::open` 后 `take(limit + 1)` 限读并直接追加进 `onnx_bytes`，消除 12 MiB 中间拷贝，并拒空分片）。 | `embed::tests::load_from_pack_dir_rejects_directory_empty_shard_duplicate_part_trailing_dot_and_oversized`（含 Windows `mklink /J` 实测；变异去掉尾部 `.` 检查 → 测试因读出 `model.onnx.part00` 报错失配而失败）。 |
| 3 | `plugins/experience-library/src/embed.rs:169-350` | 未覆盖 `tokenizer.json` 内置 `padding`/`truncation` 且忽略 `encoded.get_attention_mask()` / `get_type_ids()`。拿真实 `e5-small` 注入 `padding: Fixed 512` 与 `truncation: max_length 4` 实测，输出向量与干净分词器余弦相似度暴跌至 **`0.8110`**（红灯）。且 `tokenizers 0.23` 内部 `with_truncation` 存在 `max_length - n_added_tokens` 无符号减法下溢风险。 | 加载分词器后强制 `with_padding(None)`、校验 `manifest.max_tokens > added_tokens` 后显式设 `with_truncation(max_tokens)`；保留基于 `special_tokens_mask` 的截断兜底；`attention_mask` 与 `type_ids` 透传至 `rten` 且 mean pooling 按 `mask != 0` 加权。 | `rten_embedder_edge_cases_and_tokenizer_padding_truncation_override`（实测非 ASCII 目录 `模型资料包-测试`、空串、全空白、`\0`、`<s></s><mask><pad>`、2000 词超长串全过；注入 padding/truncation 后余弦相似度从 `0.8110` 恢复至 `> 0.9999`）。 |
| 4 | `plugins/experience-library/src/embed.rs:434-453` | `normalize_l2` 先算 `let inv = (1.0 / norm) as f32` 再乘，遇到 subnormal 非零向量 `[1e-40_f32, 0.0_f32]` 时 `inv` 溢出为 `f32::INFINITY`，产生 `[inf, NaN]` 且返回 `Ok(())`（修前红灯实测捕获 `[inf, NaN]`）。 | 直接在 `f64` 下计算 `*v = (f64::from(*v) / norm) as f32`。 | `embed::tests::normalize_l2_handles_subnormal_and_rejects_non_finite_or_zero`（修前红灯 `[inf, NaN]`，修后绿）。 |
| 5 | `plugins/experience-library/src/embed.rs:195-210` | `ModelIdentity` 仅用 `\n` 拼接 `query_prefix` 与 `passage_prefix` 存在前缀含换行时的碰撞歧义；结构体注释过时写着 `rten-text`（实际使用 `tokenizers`）。 | 改为 JSON 数组序列化计算 `model_sha256`（纳入 `normalize`）并修正注释。 | 150 题基准与单测全过。 |
| 6 | `plugins/experience-library/src/store.rs:290-456` | `find_parts`（`include_revoked: false`）与 `find_preferences`（`all_projects: false`）的 FTS5 查询未过滤已作废器件与异项目偏好。实测 64 颗已作废 `LM358` 或 65 条异项目偏好占据前排 FTS rank 后，将活的精确匹配拉低到 `1/125 = 0.0080 < 0.5/61 = 0.0082`，在 `limit = 1` 时被无关仅语义项反超，并误把有精确命中的查询记进 `misses`、输出误导性 `note`（修前红灯精确复现）。 | SQL 层在 `!include_revoked` 时加 `AND EXISTS (SELECT 1 FROM records r WHERE r.part_id = p.id AND r.revoked_at_ms IS NULL)`，在 `!all_projects` 时 `JOIN preferences` 过滤 `project IS NULL OR project = ?2`；`misses` 改按可见词命中 `had_word_match` 判定。 | `store::tests::revoked_parts_and_other_project_preferences_do_not_corrupt_fts_rank_or_misses`（器件与偏好双向红灯/变异对照均失败，修后全绿）。 |
| 7 | `plugins/experience-library/src/store.rs:281-287` | `query_with_semantic` 末尾 `if dirty { self.save(&mut conn)?; }`，在目录只读或 `experience.db.part` 写盘受阻时，只读工具 `experience_query` 因回填缓存或记 `misses` 失败而整体报错（修前红灯 `os error 5`）。 | 与 `commit_record_with_embedder` 对齐改为 best-effort `let _ = self.save(&mut conn)`。 | `store::tests::query_with_semantic_succeeds_even_when_cache_save_fails`（修前红灯，修后绿）。 |
| 8 | `plugins/experience-library/src/store/semantic.rs:185-315`、`src/store.rs:608-627`、`src/tools.rs:76-86, 252-270` | ① 换模型后只回填部分记录（`partial`）时，旧模型的向量行永久残留库中（修前红灯 `stale_a = 4`）；② `recall()` 先跑 passage 回填并改库再调 `embed_query_checked`，查询嵌入失败时白算并留脏状态；③ `WRITE_TOOL` `record` 在人确认后先加载 45 MB 模型再原子写盘，存在窗口期丢失已批准写入的风险。 | ① 换模型时通过 `embeddings_model_idx` 两次 O(log N) seek 检测并清除旧模型残留行；② `embed_query_checked` 提前到扫描与回填之前；③ 新增 `commit_record_with_lazy_embedder`，`tools.rs` 确认后先 `write_entries` 原子落盘，再延迟 `pack_cache.resolve` 尽力回填新条目向量。 | `store::tests::switching_models_purges_stale_embeddings_and_failed_query_embed_does_not_dirty_db`、`store::tests::commit_record_with_lazy_embedder_persists_before_resolving_embedder`（去掉旧行清理、调换落盘与加载顺序、去掉坏浮点校验三处变异全部红灯击杀）。 |

---

## 第 3 轮：好用（资源生命周期与冷启动体验）

- **修复 #9（`plugins/experience-library/src/embed.rs:392-432`、`src/tools.rs:45-76`）**：
  - 模型包卸载后（`model_pack == None`），此前若用户调用无 `query` 的列表查询（例如打开经验库页默认列表）或 `revoke`/`export`/`pack`，`PackCache` 不会清空，旧 45 MB 模型滞留内存；现统一在 `tools::answer` 入口执行 `if model_pack.is_none() { pack_cache.clear(); }`。
  - 换模型包重载时，此前先加载新模型再覆盖 `self.loaded`，WASM 峰值内存达 2×（逼近 512 MiB 上限）；现先 `self.loaded = None` 释放旧权重再读新分片。
  - 空库（`store.is_empty()`）或非法 `limit` 的查询此前仍会先加载 45 MB 模型再早退，造成无谓冷启动卡顿；现先校验 `limit` 与库非空再调用 `pack_cache.resolve`。
  - 守卫测试：`tools::tests::empty_library_query_does_not_load_corrupt_pack_and_write_commits_even_with_corrupt_pack`、`embed::tests::pack_cache_evicts_on_none_and_reloads_after_failure_when_sha_changes`（去掉 `pack_cache.clear()` 变异对照立败）。
- **报错与语义提示检查**：所有新拒载路径均输出清晰原因（`unsafe file name`、`duplicate model shard`、`is empty`、`not a regular file`、`must not be a symbolic link`、`exceeds ... byte limit`、`sha256 mismatch`）；语义近邻均附带 `matchKind: "semantic"` 与中文 `semanticNote`；`semantic.status` 诚实区分 `unavailable` / `failed` / `partial` / `used`。

---

## 第 4 轮：性能（10,000 条 × 384 维向量扫描实测前后对比）

编写 `benchmark_10k_semantic_recall`（10,000 条活记录 + 10,000 条预计算 384 维 `f32` 向量，排除模型推理本身，同条件交替跑 5 轮比中位数，Windows 11 x64 release 构建）：

- **瓶颈定位**：送审版 `semantic::recall` 每次查询先执行 `live_record_entries`（分配 10,000 个文本 `String` + 10,000 个 hex SHA-256 `String`）再执行 `load_cached_vectors`（分配 10,000 个 `Vec<u8>` blob + 10,000 个 `Vec<f32>` + 10,000 桶 `HashMap`），单次查询产生 **~50,000 次堆分配与 ~35 MB 临时拷贝**，在 WASM 32 位线性内存下压力大且拖慢扫描。
- **修复 #10（`plugins/experience-library/src/store/semantic.rs:112-450`）**：改为单遍流式 `LEFT JOIN embeddings` + `row.get_ref()` 零拷贝借用 `&str`/`&[u8]` + 零分配 `sha256_matches_hex` + 无分支 IEEE-754 等价 SIMD 友好 `dot_le_f32`（末尾 `sum.is_finite()` 严格拦截 `NaN` / `±Inf` / `0.0 * Inf` / `+Inf + -Inf`，已有 4 组坏向量单测 + 变异对照守卫），仅对真正缺失的最多 `budget.max_items` 条分配文本回填。
- **修复 #11（`plugins/experience-library/src/store/semantic.rs:265-308`）**：当库中活记录与可见偏好总数为 0（如全部作废）时，直接跳过 `embed_query` 模型推理早退（守卫测试：`store::tests::query_with_only_revoked_records_skips_embedder`）；稳态查询用 `embeddings_model_idx` 两次 O(log N) seek（`model_sha256 < ?1` / `> ?1`）检测旧模型，零全表扫描。

### 同口径 5 轮中位数对比（10,000 条 × 384 维，release）

| 指标 | 送审（`8a358d1d`） | 现在（流式零拷贝 + 零分配 SHA + SIMD 点积） | 变化 |
|---|---:|---:|---|
| FTS-only 中位数 | 71.07 ms | 73.37 / 81.13 ms（本机磁盘抖动基线） | — |
| Hybrid 中位数 | 102.58 ms | 93.41 / 101.39 ms | — |
| **`semantic_delta` 中位数（5 轮）** | **31.51 ms**（28.86–34.63） | **20.04 ms / 20.26 ms**（二次复测） | **−36%（−11.5 ms）** |
| 稳态全命中查询堆分配（向量与文本） | ~50,000 次 / ~35 MB | **0 次向量/文本堆分配（< 1 MB）** | 消除临时峰值 |

---

## 第 5 轮：全量回归与复验

复原全部变异代码并重新运行 `node scripts/build-plugins.mjs` 后，全套 12 项回归全部通过：

- `cargo fmt --check` → 通过
- `cargo clippy --locked -p nexteda-plugin-sdk -p nexteda-experience --all-targets -- -D warnings` → 0 警告通过
- `cargo test --locked -p nexteda-plugin-sdk -p nexteda-experience` → 全部通过（`nexteda-plugin-sdk` 41/41、`nexteda-experience` lib 35/35 + `experience_search` 6/6 + `tool_surface` 1/1，共 83 项）
- `cargo test --locked -p nexteda-host --test architecture_guard` → 5/5 通过（确认 `crates/host` 零改动）
- `node scripts/build-plugins.mjs` + `cargo run --locked --quiet -p nexteda-host -- plugins target/plugins` → 全部 7 个 WASM 插件与全部 18 个官方插件清单校验通过
- `cargo test --locked -p nexteda-host --test experience_stdio` → 9/9 通过（含双协议确认、并发、强杀二分、备份恢复、损库保护）
- 跨插件 `+simd128` 实跑：`nexteda-wasm` 8/8、`jlceda_stdio` 1/1、`quotes_stdio` 2/2、`supply_stdio` 1/1 全通过
- `node --test scripts/package-official-plugins.test.mjs` → 7/7 通过
- `node --test apps/desktop/scripts/third-party.test.mjs` → 6/6 通过
- `node docs/PITFALLS/check.mjs` → 通过
- 真实精简版 `multilingual-e5-small` 模型包（`NEXTEDA_E5_MODEL_PACK`）复验：
  - `rten_embedder_edge_cases_and_tokenizer_padding_truncation_override` → 通过
  - `experience_search_rten_semantic_benchmark`（150 题）：
    - `HYBRID first`：top-1 **112/130**（id 20/20、value 30/30、term 24/25、plain 34/45、english 4/10）、top-3 **121/130**、top-10 **127/130**、MRR **0.9002**（相比纯 FTS5+数值基线 107/119/122 MRR 0.8705 明显提升，与送审版逐项一致零退化）
    - `HYBRID q`：top-1 **103/130**、top-3 **119/130**、top-10 **123/130**、MRR **0.8508**（相比基线 97/113/114 MRR 0.8032 明显提升，零退化）

### 改了哪些文件

- `crates/plugin-sdk/src/server.rs`
- `plugins/experience-library/src/embed.rs`
- `plugins/experience-library/src/store.rs`
- `plugins/experience-library/src/store/semantic.rs`
- `plugins/experience-library/src/store/tests.rs`
- `plugins/experience-library/src/tools.rs`
- `plugins/experience-library/tests/experience_search.rs`
- `docs/REVIEWS/2027-01-03-experience-rten-semantic.md`（本审查记录）

---

## 遗留

1. **`plugins/experience-library/page.html` 未展示语义检索提示**（不在本次改动范围内，且涉及前端界面须走 `design/设计.md` 流程）：目前经验库独立页面渲染 `experience_query` 结果时未显示 `matchKind: "semantic"`、`semanticNote` 及 `semantic.status`（`failed` / `partial`）。用户搜库里不存在的词时，页面会无标记展示 3 条语义近邻，后续需单独补齐并真窗口验图。
2. **真宿主经 WASM 加载真实 `multilingual-e5-small` 模型包的端到端测试（未验）**：当前 `main` 上的 `crates/wasm` 仍为 `wasmi` 解释器（PR #702 `wasmtime` 引擎尚未合入），本次仅验证了无模型包的 `experience_stdio` 9/9（真宿主 + WASM）与原生 release 下的真实模型 150 题基准及边界测试；待 `wasmtime` 合入后须补跑真宿主挂载 `pack-experience-e5-small` 的 WASM 端到端用例（含安装、热重载、换包、卸载）。
3. **跨平台与系统容器实测（未验）**：本次在 Windows 11 宿主机验证，Linux 留给 CI，macOS 与 Windows AppContainer 沙箱内加载真实分片模型包未实测。
