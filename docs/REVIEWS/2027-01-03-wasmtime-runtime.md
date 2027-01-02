# `nexteda-wasm` 升级 `wasmtime 48.0.12` LTS：打磨记录（2027-01-03）

范围：`antigravity/620-wasmtime-runtime` 分支（审前基线 `origin/main..8c07658a`）——`Cargo.toml`、`Cargo.lock`、`crates/wasm/`（`Cargo.toml`、`src/main.rs`、`src/wasi.rs`、`tests/run.rs`）、上下游调用与守卫（`crates/host/src/plugin_launch.rs`、`crates/host/tests/architecture_guard.rs`、`apps/desktop/scripts/third-party.test.mjs`、`crates/pkg/tests/wasm_plugin.rs`、`crates/plugin-sdk/src/lib.rs`）及关联文档（[进程插件宿主.md](../进程插件宿主.md)、[工程宿主.md](../工程宿主.md)、[架构设计.md](../架构设计.md)、[PITFALLS/host.md](../PITFALLS/host.md)）。审查：antigravity / gemini-neon-xhigh。

## 查出并修好的

| # | 类别 | 位置 | 问题与实测证据 | 修法 |
|---|---|---|---|---|
| 1 | 正确 / 安全 | `crates/wasm/src/wasi.rs:375-406` | **`transfer()` 在 `charge()` 之前解析 `iovs` 与 `moved`，报错路径完全绕过 fuel；且 `total as u32` 在多段重叠 iovec 总长超 4 GiB 时静默截断。** 实测（Release `nexteda-wasm.exe`，`--fuel 5000000`）：恶意模块循环调用 `fd_write(1, 0, 1024, -1)` 每次分配并扫描 1024 条 iovec 后报 `EFAULT` 返回，烧掉 **6,986.6 ms**（正常扣费循环仅 **21.9 ms**，**319× CPU 放大**；按默认 `4e12` fuel 换算约 65 天）；1024 × 5 MiB（5 GiB）重叠 iovec 在扣完 fuel 前未按 WASI `u32` `size` 拒绝。 | 入口先扣 `CALL_FUEL + count.min(MAX_IOVS) * 16`；先校验 `moved` 边界，再在 `iovs()` 里一次性校验整张 iovec 表界（`count * 8`）；总字节数做 `u32::try_from` 校验超限返 `EINVAL`；实测同恶意循环降至 **25.3 ms**（5 次中位，降 **276×**）。 |
| 2 | 正确 / 安全 | `crates/wasm/src/main.rs:67-73` | **`wasmtime 48` 关掉 `gc` Cargo 特性仍默认启用 `WasmFeatures::GC` 与 `WasmFeatures::FUNCTION_REFERENCES`。** 读 `wasmtime-48.0.12/src/config.rs:2537-2548`：`Config::features()` 先并入 `WasmFeatures::WASM3` 再仅清 `GC_TYPES`/`EXCEPTIONS`。实测 `nexteda-wasm` 直接放行并执行 `(call_ref $t (ref.func $f))`（退出码 `0`）与 `(rec (type (func)))`（退出码 `0`），同时使 `wasmparser` 退出 `FAST_VALIDATION_FEATURES` 快路径。 | 显式 `config.wasm_gc(false)` 与 `config.wasm_features(WasmFeatures::FUNCTION_REFERENCES, false)`；验证全部 7 个真实 `.wasm` 插件通过，并补测 10 类禁用提案全部在 `load the module` 校验期拒绝。 |
| 3 | 正确 / 守卫 | `crates/host/tests/architecture_guard.rs:112`、`apps/desktop/scripts/third-party.test.mjs:320` | **两处架构/合规守卫仍只写 `"wasmi"` 漏掉 `"wasmtime"`。** `architecture_guard.rs` 的 `FORBIDDEN_USE_PREFIXES` 漏 `"wasmtime"`；`third-party.test.mjs` 的 `hostOnly` 排除清单仅断言不含已不在锁文件里的 `"wasmi"`，未断言 `nexteda-host` 不含 `"wasmtime"` 且 staged 二进制覆盖 `"wasmtime"` 许可证。 | 两处均补齐 `"wasmtime"`，并在 `third-party.test.mjs` 断言 `HOST_PROGRAMS` 许可证采集包含 `"wasmtime"`。 |
| 4 | 正确 / 文档 | `docs/进程插件宿主.md:166,170`、`docs/工程宿主.md:17,214`、`docs/PITFALLS/host.md:321` | **数字与引用不准：** `Cargo.lock` 实测唯一 crate 名 `358 → 402`（新增 50、移除 6，**净增 44**，总 `[[package]]` 条目 `376 → 421` 净增 45），两份文档误写「净增 50」；`工程宿主.md` 回流列表漏 `wasmtime`；`PITFALLS/host.md` 声称 `simd128_executes_and_disallowed_proposals_are_refused` 守 dev Cranelift 10 s 握手超时（它只跑百字节 WAT），实际守它的是 8.57 MB 的 `quotes_stdio`。 | 全部按实测数字和真实测试名更正，并追加本次查出的 `WASM3` 提案漏放与 `transfer` 扣费踩坑条目。 |
| 5 | 好用 / 对齐 | `crates/host/src/plugin_launch.rs:446`、`crates/pkg/tests/wasm_plugin.rs:18`、`crates/plugin-sdk/src/lib.rs:76` | 注释仍称 `nexteda-wasm` 为 `interpreter` / `interprets`，与已升级为 Cranelift JIT 运行时的事实不符。 | 统一改为 `runtime` / `WASM runtime` / `runs`。 |
| 6 | 快 | `crates/wasm/src/wasi.rs:382-395`、`crates/wasm/src/main.rs:77` | ① `transfer()` 每次正常 `fd_read`/`fd_write`/`fd_pread`/`fd_pwrite` 都调用两次 `iovs()`（双倍 `Vec<Range<usize>>` 分配与遍历）；② `Config` 默认 `debug_symbols(true)` 为内存态 JIT 产物的每个 Wasm 函数构建无用的 ELF 符号表（`wasmtime-internal-cranelift/src/obj.rs:131`）。 | ① `transfer()` 复用首次解析的 `buffers`（`charge()` 不会改变线性内存大小），单次分配、单次遍历；② 设置 `config.debug_symbols(false)`（`WasmBacktrace` 走地址映射，不依赖 ELF 符号表；5 轮交替 A/B 实测 4 个真实插件冷编译中位数全部改善 **-0.2% 至 -6.4%**，且 trap 栈回溯逐字节一致）。 |

统计：正确 4 条、好用 1 条、快 1 条（含 `transfer` 去重解析 + `debug_symbols(false)`）；遗留 1 条（范围外既有代码风险，见「没改的」）。

## 五轮看了什么

- **第 1 轮（整体）**：通读 `git diff origin/main...HEAD`、`crates/wasm` 源码、`Cargo.toml`、`Cargo.lock` 增减包集合（核对为何 `addr2line`/`wasmtime-internal-fiber` 因 Cargo 弱依赖特性 `foo?/std` 留在 `Cargo.lock` 而不进 `nexteda-wasm` 编译图，Windows x64 实际正常依赖 81 个包 / 79 个唯一 crate 名）、`architecture_guard.rs`、`third-party.test.mjs`、`plugin_launch.rs` 与四份文档；查出守卫漏项、文档数字偏差及旧「解释器」注释。
- **第 2 轮（代码）**：逐行核读 `wasmtime-48.0.12/src/config.rs`、`wasmtime-environ-48.0.12/src/tunables.rs`、`wasmtime-48.0.12/src/runtime/{store,limits,instance,trap}.rs`、`wasmtime-internal-core-48.0.12/src/error/error.rs`、`wasmparser-0.254.2/src/features.rs` 与 `crates/wasm/src/{main,wasi}.rs`；手工构造 16 组 Wasm 二进制探针实测 `Config` 默认提案面、`ProcExit`（`0`/`255`/`256`/`u32::MAX`）、`proc_raise`、`(start $f)` 内 `proc_exit`/`OutOfFuel`/`fd_write`、`--fuel 0`/`u64::MAX`/非法值、`StoreLimits`（精确 512 MiB、512 MiB + 1 页、9 表、1,000,001 表项）、无限递归栈溢出（`Trap::StackOverflow` 干净捕获不触发 Windows 进程中止）与 `transfer()` fuel 绕过。核实 `StoreOpaque::set_fuel` 用 `fuel_reserve` 完整支持 `u64::MAX`，`wasmtime::Error::downcast_ref` 遍历整条错误链在 `instantiate` 与 `call` 均能正确解包 `ProcExit` 与 `Trap::OutOfFuel`。
- **第 3 轮（体验）**：核对所有失败路径 stderr 与退出码（缺参数、非法 `--fuel`、超大 `.wasm`、畸形模块、禁用提案、缺 `_start`、越限内存/表、`OutOfFuel`、`unreachable`、`StackOverflow`），确认 `WasmBacktrace`（20 帧上限）和根因同时输出、干净可读；确认 `debug_symbols(false)` 对 `unreachable` 和 `stack_overflow` 的 stderr 逐字节无变化。
- **第 4 轮（性能）**：
  - 验证根 `Cargo.toml` 10 个 `[profile.dev.package.*]` crate 在 `x86_64-pc-windows-msvc`、`x86_64-unknown-linux-gnu`、`aarch64-apple-darwin` 三个目标上全部为无条件正常依赖（跨架构零 Cargo warning），且 4 个小数据/编码 crate 源码仅 32–136 KB、无编译负担，dev 下 7 个真实插件冷编译 `133–1143 ms`；
  - 核读 `wasmtime-environ/src/types.rs:2363` 确认 64 位下 32 位线性内存 `max (4 GiB) <= memory_reservation (4 GiB)` 已自动视为不可搬迁，无需画蛇添足设 `memory_may_move(false)`；
  - 实测 Release `nexteda-wasm.exe` 紧循环 `1e9` fuel 耗时 `0.306 s`（`3.27 Gfuel/s`，`4e12` ≈ `20.4 min`）、`guest.rs spin` 耗时 `0.384 s`（`2.61 Gfuel/s`，`4e12` ≈ `25.6 min`），与文档「约 20 分钟」一致；
  - 5 轮交替 A/B 实测 `debug_symbols(false)`（B）vs `debug_symbols(true)`（A），Windows 11 x64 Release，冷编译 + MCP `initialize` 中位数：
    - `nexteda-datasheet.wasm`（8.57 MB）：`1071.2 → 1055.1 ms`（`-1.5%`）
    - `nexteda-experience.wasm`（2.57 MB）：`520.5 → 505.3 ms`（`-2.9%`）
    - `nexteda-eda-jlceda.wasm`（2.68 MB）：`478.1 → 477.3 ms`（`-0.2%`）
    - `nexteda-dev-ut61eplus.wasm`（384 KB）：`132.2 → 123.8 ms`（`-6.4%`）
  - 实测最终 Release 产物裸体积 `12,071,936 B`（`11.51 MiB`）、LZMA `2,679,116 B`（`2.56 MiB`），与文档一致。
- **第 5 轮（回归）**：重读全量 `git diff`，修正 Windows 脚本回写产生的 CRLF 行尾警告，完成 5 项变异对照后重新构建并跑通全部 9 项验证命令，未发现新问题。

## 变异对照与复验

先写会失败的测试再修复；全部 5 处变异对照（`cargo test --locked -p nexteda-wasm`）均击杀：

| 变异 | 失败测试 |
|---|---|
| M1：去掉 `config.wasm_gc(false)` | `simd128_executes_and_disallowed_proposals_are_refused`（`gc_rec.wasm` 退出码 0） |
| M2：去掉 `WasmFeatures::FUNCTION_REFERENCES = false` | `simd128_executes_and_disallowed_proposals_are_refused`（`func_ref.wasm` 退出码 0） |
| M3：去掉 `transfer()` 入口前置 `charge()` | `a_hostile_module_gets_errors_and_no_more`（`bad_write_moved.wasm` 退出码 0） |
| M4：去掉 `u32::try_from(wanted)` 的 `EINVAL` 校验 | `a_hostile_module_gets_errors_and_no_more`（`iov_overflow.wasm` 返回 1 而非 28） |
| M5：去掉 `count.min(MAX_IOVS) * 16` 逐 iovec 扣费 | `a_hostile_module_gets_errors_and_no_more`（`bad_write_last_iov.wasm` 退出码 0） |

全部复验命令（Windows 11 x64，Rust `1.96.0`）：

- `node docs/PITFALLS/check.mjs` → 通过
- `node --test apps/desktop/scripts/third-party.test.mjs` → 6/6 通过
- `cargo fmt --check` → 通过
- `cargo clippy --locked --all-targets -- -D warnings` → 通过（0 警告）
- `cargo test --locked -p nexteda-wasm` → 10/10 通过（含新增 `runtime_boundaries_exit_codes_start_and_limits_hold` 与扩充的燃料/提案/溢出断言）
- `cargo test --locked -p nexteda-host --test architecture_guard` → 5/5 通过
- `cargo test --locked -p nexteda-host --test experience_stdio` → 9/9 通过（含 Windows AppContainer 与多宿主并发）
- `cargo test --locked -p nexteda-host --test quotes_stdio` → 2/2 通过（8.57 MB `nexteda-datasheet.wasm`）
- `cargo test --locked -p nexteda-pkg --test wasm_plugin` → 2/2 通过（真实宿主端到端）
- 7 个真实已构建 `.wasm` 插件（`datasheet`、`dev-scpi`、`dev-ut61eplus`、`eda-jlceda`、`experience`、`sim-ngspice`、`supply-jlcpcb`）全部经新版 Release `nexteda-wasm.exe` 完成冷编译与 MCP `initialize` 握手

## 没改的（遗留风险）

- **`wasi.rs::get_name()` 路径长度未按字节扣 fuel（既有代码，非本次升级引入）**：`path_open` 等路径调用每次只扣固定 `CALL_FUEL = 1000`，而 `get_name()` 会把 guest 传入的整段字节 `.to_vec()` 并做 UTF-8 校验。若恶意模块先涨满 512 MiB 内存再循环传 500 MiB 路径名，会造成类似 CPU/内存带宽放大；属 `wasi.rs` 原有实现，超出本次 `wasmtime` 升级范围，记作后续加固项（可用上限如 `MAX_PATH_BYTES = 64 KiB` 或按长度扣 fuel，并直接借用 `str::from_utf8` 免拷贝）。

## 没验

- **Linux / macOS 实机运行**：本机为 Windows 11 x64；Linux 由 CI 矩阵覆盖，macOS（含 Apple Silicon `aarch64-apple-darwin`）未实测（仅通过 `cargo tree --target aarch64-apple-darwin` 核实了依赖图与 `[profile.dev.package.*]` 匹配无告警）。
