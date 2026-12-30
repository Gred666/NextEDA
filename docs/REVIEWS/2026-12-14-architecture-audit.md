# NextEDA v2 全栈架构与代码深度重审记录

> **日期**：2026-12-14 · **状态**：已确认并同步至 [架构设计](../架构设计.md)、[插件规范](../插件规范.md)、[开放工作区](../开放工作区.md) 与跟进 Issues。
> **用户决策原话（2026-12-14）**：「可以，改吧，按你推荐的来」。
> **方法**：文献与官方文档调研（Anthropic *Effective Context Engineering*、Git `racy-git.txt`、OWASP MCP Top 10、Electron `UtilityProcess`、KiCad 9 IPC API、AllSpice/KiDiff 社区共识）+ 仓库全量源码审读 + Windows x64 本机 8 组真实实验复现与测量。

---

## 一、本机 8 组实测证据汇总（2026-12-14，Windows x64）

| # | 实验对象 | 实测结果 | 揭示的问题或证伪的假设 |
| --- | --- | --- | --- |
| **E1** | 嘉立创专业版 `4.1.123.e61f456f` 外部目录 `.eprj3` 读写 | 移出 `D:\LCEDA\projects` 到任意 `<project>/hardware/custom-board/` 仍可经官方 CLI `open --path`、`invoke` 写入并保存（`p1.esch2` `304 B -> 595 B`），原根目录零残留；`--mcp stdio` 返回空且无保护 | 证实「开放目录即真源」与 `.eprj3` 兼容；锁定嘉立创侧只经官方 CLI（不手写 `.eprj3`、不裸接 `--mcp`） |
| **E2** | `nexteda-host` Release 大目录指纹（500 文件 / `119.3 MiB`） | 全盘 SHA-256 中位数 **`165.6 ms`**（`1 GiB` 将达 `~1.4 s`）；`mtime+size` 增量 **`26.3 ms`**（快 `6.3×`）；仅核心设计 **`7.5 ms`**（快 `22×`） | 百 MB–GB 级硬件工程必须使用增量指纹索引 |
| **E3** | Windows NTFS `racy-mtime` 漏洞复现（对照 Git `racy-git.txt`） | 20 次同长度快速覆写（`R1 -> R2`）：朴素 `(size, mtime_ns)` **静默漏检 `7/20`（35%）**；Git `racy-clean`（`mtime_ns + 20ms >= index_written_at_ns` 强制重算）**检出 `20/20`（100%）** | Windows `GetSystemTimeAsFileTime` ~15.6 ms 粗时钟滴答会让朴素增量指纹漏报改动 |
| **E4** | 开放目录 Git 5 轮改版膨胀（含 PDF / STEP / CSV / Gerber ZIP） | 整目录入 Git：`.git/` 线性暴涨 `28.06 -> 48.07 MiB`（`+5 MiB/版`）；分层 `.gitignore` 恒定 **`0.05 MiB`**（小 `960×`） | 受管初始化必须生成分层 `.gitignore` |
| **E5** | 工作副本粒度 + MCP stdio 往返（`111.8 MiB` 工程，`hardware/` `1.77 MiB`） | 全盘 `workspace_create_workcopy`：**`439.4 ms` / 拷贝 `111.8 MiB`**；按 `hardware/<board>`：**`73.4 ms`（快 `6×`）/ `1.77 MiB`（省 `63×` 磁盘）**；暖态 stdio MCP 往返仅 **`0.092 ms`**（冷启动 `113.5 ms`） | 常驻标准 MCP 进程通信开销可忽略；真正瓶颈是全盘拷贝与双套副本重叠 |
| **E6** | `nexteda-host` 单线程 Tokio + `Mutex` 并发阻塞测试 | 正常 `tools/list` 为 **`0.41 ms`**；紧跟 80 MiB 副本拷贝并发发送时队头阻塞至 **`235.2 ms`**（慢 `570×`） | `crates/host/src/mcp.rs` 在 `new_current_thread()` 内持同步锁做阻塞磁盘 I/O 会卡死整个 MCP 服务 |
| **E7** | `PolicyEngine.classifyCommand` 对抗与误报实测（PR #223 产物） | 8 条基础单行命令（PowerShell `iwr`/`irm`/`ri`/`sc`、`pathlib.unlink()`、`open('w')`、`http.client`、`fs.writeFileSync`）**绕过 `8/8`（100%）**；`print('check payment rail')` **误报 `1/2`** | 正则不能当安全边界，只作防误触护栏；不可信仓库须彻底禁 shell |
| **E8** | `agent-runtime` 经济性/容错实测 + 候选核心真装对照 | ① Anthropic 请求 **`0`** 个 `cache_control` 断点；② 4 家解码器 **`4/4`** 丢弃 `usage`；③ Doom Loop 空转耗尽 **`12/12`** 步；④ `@mariozechner/pi-ai + pi-agent-core` 实装 `128 包 / 85.8 MiB`（锁旧版 SDK + 引入 AWS Bedrock 且不含会话/压缩），自研核心 `140 包 / 91.8 MiB`（最新官方 SDK + T1 42/42 全过）；⑤ Node 24 下 500 轮（`454 KiB`）JSONL 全载 **`2.10 ms`**（无 `node:sqlite` 实验警告） | 保持薄自研 TS 运行时，直接补齐缓存、用量、流式、取消、熔断与 JSONL 会话/压缩 |

---

## 二、已拍板的 5 项架构收敛决策（`D1–D5`）

1. **D1 · 插件体系瘦身为两层（`pack` + `process`）**：
   - 首版暂缓 Layer 2 Wasmtime WASM 沙箱（本机缺 `wasm32-wasip2`/WIT 工具链且常驻 MCP 进程往返仅 `0.092 ms`）与 MITM 凭据代理承诺，清单保留 `wasm` 枚举位；
   - 首批官方插件统一 `network: "none"`、`credentials: []`；并将 `crates/plugin-sdk` 中 EDA 领域类型拆回 EDA 插件 crate 保持通用契约纯净。
2. **D2 · 宿主独占按范围工作副本与审批回写闭环**：
   - Rust 宿主统一按 `scope`（如 `hardware/<board>`）管理 `.nexteda/workcopy/<runId>/` 并提供完整 4 步事务：`create_workcopy(scope)` → `diff_workcopy` → `promote_workcopy(runId, expectedEpoch)` / `discard_workcopy`；
   - `plugins/eda-jlceda` 保留为独立 Layer 2 标准 MCP 进程，移除重复的 `adapter.lock`、`dir.parent()` 拷贝与第二份 `transactions.jsonl`，仅操作宿主传入的副本路径，并将 `cli.build != TESTED` 硬拒绝放宽为「新版先过 `drift.rs` 静态签名核对，零破坏时告警放行并强制写后重开回读」。
3. **D3 · 只读审查闭环 + 并发解耦 + 诚实安全与 MCP 防投毒**：
   - 宿主新增路径安全 `workspace_list_files` / `workspace_read_file`，只读审查运行态与证据落应用缓存目录（对目标仓库 100% 零写入）；
   - `crates/host` 改用 `tokio::task::spawn_blocking`（多线程小池）+ Git `racy-clean` 增量指纹索引；
   - 多 MCP 插件聚合强制 `<plugin_id>__<tool>` 命名空间（防 Tool Shadowing）与 `tools/list` 元数据规范化 SHA-256 钉住（防 Tool Poisoning / Rug Pull）；
   - `exec_project_command` 诚实定性正则护栏，启动前查宿主 `user_editing` 球权、Windows 下用 Job Object 回收进程树，只读/不可信模式彻底禁用 shell。
4. **D4 · `packages/agent-runtime` 补齐 4 项核心能力**：
   - 保持薄自研底座，依次补齐：① 4 厂商 `usage` 统计 + 可选 Anthropic Prompt Cache 断点（不破 T1）；② 流式事件 + `AbortSignal` 取消；③ Doom-Loop 熔断；④ `.nexteda/sessions/*.jsonl` 跨天持久化 + Tool-Result Clearing / Compaction。
5. **D5 · 桌面端 L1 隔离拓扑与可视化硬件 Diff**：
   - `apps/desktop` 保持 Electron Main 极薄，以 **`UtilityProcess + MessagePort`** 承载 Agent Worker 并通过 `rmcp` 原生 `notify_resource_updated` 实时驱动看板；
   - 原生改动对照决策卡同时展示**结构语义 Diff**（位号/值/封装/网络）与**渲染图对照**（SVG/PNG）；第二家 EDA（KiCad 9）直接对接 `kicad-cli` + 官方 **IPC API（Protobuf over NNG）**。

---

## 三、落盘文档与后续实现排期

- **规范文档已同步（PR #226）**：[架构设计](../架构设计.md)、[插件规范](../插件规范.md)、[开放工作区](../开放工作区.md)、[架构总图](https://github.com/Gred666/NextEDA/blob/04c9b90/docs/NextEDA-architecture.svg)、[README](../../README.md)。
- **代码实现排期（待现有 PR #222、PR #223 合入 `main` 后按模块分小步 PR 实施，不干扰在审分支）**：

| 跟进 Issue | 覆盖模块 | 对应决策 | 核心交付 |
| --- | --- | --- | --- |
| [#225](https://github.com/Gred666/NextEDA/issues/225) | `crates/host`、`crates/plugin-sdk` | D1、D2、D3 | `spawn_blocking` 并发、`racy-clean` 增量指纹、范围工作副本事务、只读缓存与文件浏览、`.gitignore` 与交付打包、MCP 命名空间与防投毒、SDK 净化 |
| [#227](https://github.com/Gred666/NextEDA/issues/227) | `packages/agent-runtime` | D3、D4 | 4 家 `usage` + Prompt Cache 断点、流式 + `AbortSignal`、Doom-Loop 熔断、JSONL 会话与压缩、脚本球权联动与 Job Object |
| [#228](https://github.com/Gred666/NextEDA/issues/228) | `plugins/eda-jlceda` | D2、D5 | Layer 2 标准 MCP 封装、接入宿主副本并去重锁/账本、`drift.rs` 小版本兼容、语义 + 渲染图 Diff 输出 |
| [#229](https://github.com/Gred666/NextEDA/issues/229) | `apps/desktop` | D5 | Electron `UtilityProcess + MessagePort`、`rmcp` 资源推送看板、双层硬件 Diff 决策卡、原生 EDA 打开与打包入口 |
