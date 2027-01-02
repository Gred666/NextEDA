# Linux 与 macOS 系统级沙箱调研与方案（#616）

> 状态：**方案已确认（2027-01-02，用户原话：「2.A、A、允许」）**，按阶段 1 → 2 → 3 推进实现。涉及 #616（Linux / macOS 进程插件 OS 沙箱）、#588/#617（保护 `<data_dir>/evidence-ed25519.key` 与 `.nexteda/dag/`）及 [命令护栏](命令护栏.md) 的跨平台缺口。

## 1. 现状核对（对照 `origin/main` `a4dcd734`，2027-01-02）

动手前先对照当前主干核实，更正原 #616 正文中的三处过时表述：

1. **进程插件已全部断网**：主干没有「本机 `WebProxy` 端口」。声明 `network: "allowlist:..."` 的插件由宿主经 stdio 代发请求（`nexteda-pkg`），**所有进程插件容器内一律无网络权限（含回环）**（见 [进程插件宿主](进程插件宿主.md)「系统容器」）。
2. **容器内不挂载整个项目目录**：启用系统容器后，`filesystem: "project-readonly"` 插件通过 `Inputs::stage` 只拿到调用参数点名文件的隔离副本（`runs/.input/<slug>/<callId>/`，排除 `.nexteda/`、`.git/`、`node_modules/` 与链接），容器本身无法访问工程目录。
3. **当前进程插件盘点**：官方以 `kind: "process"` 运行的插件只剩 **5 个 Node 插件**，全部声明 `network: "none"`、`filesystem: "project-readonly"`、`output: "run-dir"`：`bringup`、`impedance-check`、`mfg-check`、`review-schematic`、`script-check`。其余官方插件均已转为 `wasm` 或 `pack`。
4. **当前跨平台保护缺口**：
   - **Windows**：进程插件（Node / Python / WASM 第二层）统一跑在 AppContainer 中（`crates/sandbox/src/sandbox.rs`）；助手命令经受限令牌与 NTFS 拒绝规则跑在 `guard-exec` 中（`crates/sandbox/src/guard.rs`）。
   - **Linux / macOS**：`LaunchContext::contains()` 硬编码 `cfg!(windows)` 返回 `None`。Node 插件仅靠 `--permission`（Node 官方声明不保证防恶意代码）且开放整个工程目录只读（`.nexteda/dag/` 可读）；Python 插件默认拒绝启动（仅开发开关 `NEXTEDA_ALLOW_UNCONTAINED_PYTHON=1` 放行）；助手命令无 `guard-exec` 保护，可直接读取 `<data_dir>/evidence-ed25519.key`（`0600`）并篡改 `.nexteda/dag/`、`.nexteda/workflow-runs/`。

## 2. 技术调研与实测对比

### 2.1 候选机制对比

| 机制 | 最低系统/内核版本 | 额外权限 / 安装 | 发行版默认状态 | 许可证 | Rust 生态与维护 | 成熟工程参考 | 核心局限 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **Linux Landlock LSM** | 内核 5.13（ABI v1 文件）；5.19（v2 `REFER`）；6.2（v3 `TRUNCATE`）；6.7（v4 TCP）；6.12（v6 IPC） | 零特权（仅需 `PR_SET_NO_NEW_PRIVS`）、零外部程序 | Ubuntu 22.04/24.04、Debian 12/13、Fedora 35+、Arch 均默认开启（`CONFIG_SECURITY_LANDLOCK=y`） | Linux 内核（GPL-2.0 系统调用边界） | [`landlock`](https://crates.io/crates/landlock) `0.4.8`（MIT OR Apache-2.0，MSRV 1.77，landlock-lsm 官方维护，支持到 ABI v10） | OpenAI Codex CLI（`codex-rs/linux-sandbox`）、Arch `pacman` | **纯白名单模型**（无单条 deny 规则）；ABI v1–v3 无网络规则，v4–v6 仅管 TCP 不管 UDP/raw socket |
| **Linux seccomp-bpf** | 内核 3.5（`SECCOMP_MODE_FILTER` + `PR_SET_NO_NEW_PRIVS`） | 零特权、零外部程序 | 全部主流发行版默认开启（`CONFIG_SECCOMP_FILTER=y`） | Linux 内核 | [`seccompiler`](https://crates.io/crates/seccompiler) `0.5.0`（Apache-2.0 OR BSD-3-Clause，AWS Firecracker 生态维护，支持 x86_64/aarch64/riscv64） | Chromium/Electron、Firecracker、OpenAI Codex CLI | 不能按文件路径过滤（指针参数存在 TOCTOU）；必须与文件系统隔离配合使用 |
| **Linux bubblewrap (`bwrap`)** | 内核 3.8+（`CONFIG_USER_NS`），部分挂载特性需 4.0+/5.12+；0.12.0 起移除 setuid 回退 | 零 root，但**依赖无特权 User Namespace 且需外部安装 `bwrap`** | Minimal/标准安装默认**不预装**（装 Flatpak 才带）；**Ubuntu 24.04 默认启用 AppArmor 拦截无特权 userns**（`kernel.apparmor_restrict_unprivileged_userns=1`），无 sudo 配 AppArmor 规则即失败 | LGPL-2.1-or-later | 无须 crate，直接子进程调用 | Flatpak、Claude Code（Linux）、Codex CLI（可选层） | 外部二进制依赖 + Ubuntu 24.04 AppArmor 开箱即报错；容器/CI 嵌套环境常禁 userns |
| **macOS `sandbox-exec` (Seatbelt)** | macOS 10.5+（SBPL `(version 1)`） | 零特权、系统内置 `/usr/bin/sandbox-exec` | 全部 macOS 内置，在 **macOS 15 Sequoia / macOS 26 Tahoe 上仍实际可用**，但 man 手册自 10.12 起标为 deprecated（苹果官方不承诺稳定） | Apple 专有系统组件 | 无需第三方 crate，直接执行 `/usr/bin/sandbox-exec -f <profile> -D KEY=VAL ...` | Chromium/Electron 渲染进程、Claude Code、OpenAI Codex CLI、Bazel | 官方标弃用且属未公开内部机制：大版本升级可能新增系统调用需求（如 Tahoe 上 `zsh 5.9` 需读新 `hw.*` sysctl 导致严格 profile 初始化失败），须在 `macos-latest` CI 持续回归 |
| macOS App Sandbox / 轻量虚拟机（对照排除） | macOS 10.7+ / Apple Silicon Virtualization.framework | App Sandbox 需静态签名 entitlement，不能对任意子进程动态授目录；虚拟机需独立 Linux 镜像与数十到数百 MB 内存 | — | — | — | Docker/Lima | App Sandbox 无法动态按每次调用限定 `runs/<slug>`；虚拟机启动与体积不适合每次插件调用 |

### 2.2 本机 Linux 实测（2027-01-01，WSL2 Debian 13 trixie，内核 `6.18.33.2-microsoft-standard-WSL2`，普通用户）

在 `/tmp/nexteda-616-*` 构造与 NextEDA 相同的目录布局（`data/evidence-ed25519.key` 权限 `0600`、`project/.nexteda/dag/node.json`、`runs/.input/demo/board.txt`、`runs/demo/r1/`），对比「无沙箱对照」「Landlock (ABI v7) + seccomp-bpf（C 探针与真实 `/usr/bin/python3 -E -s -B`）」「`bwrap --unshare-all --die-with-parent`」：

| 探针操作 | 沙箱外对照 | Landlock + seccomp（C 探针） | Landlock + seccomp（真 Python 3.13） | `bwrap --unshare-all`（真 Python 3.13） |
| --- | --- | --- | --- | --- |
| 读授权的 `runs/.input/demo/board.txt` | ALLOW | ALLOW | ALLOW | ALLOW |
| 写授权的 `runs/demo/r1/` | ALLOW | ALLOW | ALLOW | ALLOW |
| 读 `<data_dir>/evidence-ed25519.key`（`0600`） | ALLOW | **DENY (`EACCES`)** | **DENY (`EACCES`)** | **DENY (`ENOENT`)** |
| 读 `.nexteda/dag/node.json` | ALLOW | **DENY (`EACCES`)** | **DENY (`EACCES`)** | **DENY (`ENOENT`)** |
| 写 `.nexteda/dag/node.json.tamper` | ALLOW | **DENY (`EACCES`)** | **DENY (`EACCES`)** | **DENY (`ENOENT`)** |
| 建 IPv4 TCP socket / 连外网 `1.1.1.1:443` | ALLOW | **DENY (`EPERM`)** | **DENY (`EPERM`)** | **DENY (`ENETUNREACH`)** |
| 建 IPv4 UDP / IPv6 socket | ALLOW | **DENY (`EPERM`)** | **DENY (`EPERM`)** | 未单独测（无网卡） |
| 执行 `/bin/true` 或 `/bin/sh` | ALLOW | **DENY (`EACCES`)** | **DENY (`EACCES`)** | 受只读系统根限制（未单测） |
| 启动中位延迟（10 轮，`python3 -c pass`） | 15.4–15.6 ms | — | **14.2 ms**（开销 ≈ 0 ms） | **16.5 ms**（+0.9 ms） |

**实测中发现的一个关键坑**：Landlock 的 `LANDLOCK_RULE_PATH_BENEATH` 若对**普通文件**（如 `/usr/bin/python3.13`、`/etc/ld.so.cache`、`/dev/null`）传入目录专属位（`READ_DIR`、`MAKE_*`、`REMOVE_*`），内核直接返回 `EINVAL`；放行单个文件前必须按 `S_ISDIR` 裁剪权限位（`landlock` crate 的 `AccessFs::from_file` 已区分）。

### 2.3 未验证项（如实标明）

- **CI `ubuntu-latest` 实跑**：未验证（尚未改动代码与 workflow；尤其是 Ubuntu 24.04 runner 上 `kernel.apparmor_restrict_unprivileged_userns` 默认值对 `bwrap` 的实际影响，以及 Linux 上 Node 26 在 Landlock + seccomp 下运行 5 个官方插件的实测）。
- **macOS（`macos-latest` / Sequoia / Tahoe）实跑**：**全部未验证**（本机为 Windows + WSL2 Linux，无 macOS 机器；须在方案确认后由阶段 2 PR 接入 `macos-latest` CI 实跑验证读/写越界、断网与 Node/Python 启动）。

## 3. 另一条路值不值：把剩下 5 个官方 Node 插件改成 WASM？

对照主干统计剩余 5 个官方 Node 插件的体量与性质（不含 `tests/`）：

| 插件 | 非测试文件数 | 代码行数 | 性质与迁 WASM 评估 |
| --- | ---: | ---: | --- |
| `bringup` | 4 | 614 | 纯 JSON 规则与清单生成，迁 Rust WASM 成本低 |
| `impedance-check` | 10 | 3,231 | 纯数学 2D FVM 求解器，无第三方依赖，迁 Rust WASM 成本中且计算更快 |
| `mfg-check` | 16 | 7,446 | Gerber/Excellon/BOM/DFM/SVG 渲染，零依赖但逻辑庞大，迁 Rust WASM 成本高 |
| `review-schematic` | 25 | 7,996 | **绑定上游 JS 仓库 `easyeda-schematic-review-skill@e025efc` + 12 个补丁**（`verify-upstream.mjs` 逐字节核对）。重写 Rust 会切断上游同步；若打包 QuickJS/Javy 进 WASM 则引入 JS 引擎依赖、体积与 WASI 适配负担 |
| `script-check` | 3 | 292 | 核心功能是执行助手编写的任意 JS（`node:vm`，源码明确注释「what holds a hostile one is the host around this process」）。迁 WASM 需内嵌 JS 解释器 |

**结论：迁 WASM 不能替代 Linux / macOS 的 OS 级沙箱。** 理由有三条：

1. **第三方插件刚需**：用户自装的 Node / Python 社区插件（#447、#579）不能要求全写成 WASM；目前 macOS/Linux 上 Python 插件完全装不了。
2. **纵深防御与命令护栏刚需**：`nexteda-wasm` 自身在 Windows 上也套了一层系统容器（防解释器漏洞）；更重要的是助手命令行 `guard-exec`（保护 `evidence-ed25519.key` 与 `.nexteda/dag/`）无法靠 WASM 替代。
3. **上游同步成本**：`review-schematic`（~8,000 行）强依赖上游 JS 补丁链，硬重写收益为负。

建议：**主线先补齐 Linux / macOS 系统沙箱**；后续若想减少随包 Node 依赖，可另开独立 issue 仅评估将 `bringup` 与 `impedance-check` 迁 Rust WASM。

## 4. 推荐方案与分步路线

### 4.1 架构设计（统一收口在 `crates/sandbox` 与 `nexteda-host sandbox-exec`）

保持 `crates/host` 依赖红线不变（`architecture_guard.rs`），所有 OS 沙箱实现放在 `crates/sandbox`（按 `cfg(target_os = "linux")` / `cfg(target_os = "macos")` 隔离，不增加 Windows 依赖）：

- **Linux 进程插件沙箱：Landlock LSM + seccomp-bpf（不依赖 `bwrap`）**
  - **为什么不选 `bwrap` 作为默认方案**：零外部二进制依赖、免装包、无视 Ubuntu 24.04 AppArmor 限制与容器嵌套禁用 userns，且实测启动延迟几乎为零。
  - **文件系统（Landlock，要求 ABI ≥ v1，尽量启用 v2/v3 `REFER`/`TRUNCATE`）**：
    - 仅放行只读+执行：插件使用的 `node` / `python` / `nexteda-wasm` 二进制及系统共享库目录（`/usr/lib`、`/lib`、`/lib64`、动态链接器与 `/etc/ld.so.cache`）、Python 标准库目录；**不放行 `/bin/sh`、`/usr/bin` 整目录**，直接从内核层阻断启动任意系统命令。
    - 仅放行只读：插件自身目录、`runs/.input/<slug>/`（复用 `Inputs::stage` 副本，工程目录与 `.nexteda/dag/` 完全不放行）、授权的 `packs` 目录、`/dev/null`、`/dev/urandom`（`/dev/null` 需可写）。
    - 仅放行读写：`runs/<slug>/`（声明 `run-dir` 时）、`<data_dir>/plugin-data/<slug>/`（声明 `plugin-data` 时）、`runs/.input/<slug>/`（声明 `workcopy-only` 时）。
    - `<data_dir>/evidence-ed25519.key` 与项目 `.nexteda/` 均在白名单之外，内核直接返回 `EACCES`。
  - **网络与危险系统调用（seccomp-bpf，x86_64 + aarch64）**：
    - 对 `socket(AF_INET / AF_INET6 / AF_NETLINK / AF_PACKET, ...)` 一律返回 `EPERM`（覆盖 TCP/UDP/ICMP/raw socket，不依赖内核 6.7+ 的 Landlock ABI v4，也不漏 UDP）。
    - 禁止 `ptrace`、`process_vm_readv`、`process_vm_writev`、`bpf`、`io_uring_setup`（防止经 `io_uring` 绕过或读宿主内存）。
    - 宿主与插件启动前设置 `PR_SET_DUMPABLE(0)` 与 `PR_SET_PDEATHSIG(SIGKILL)`（配现有 `process_group(0)` + `killpg` 回收进程树）。
- **macOS 进程插件沙箱：`/usr/bin/sandbox-exec`（动态 SBPL）**
  - 动态生成 `(version 1)` 最小权限 `(deny default)` profile，路径全部经 `-D KEY=VALUE` 参数化（避免路径引号/转义注入），并先 `canonicalize()` 消除 `/var` → `/private/var`、`/tmp` → `/private/tmp` 符号链接坑。
  - 规则：`(deny network*)` 全断网；仅允许 `(allow process-exec (literal ...))` 启动解释器本身、禁止派生其他程序；只读系统共享库与 `dyld` 缓存、插件目录、`runs/.input/<slug>/`、授权 `packs`；仅允许读写 `runs/<slug>/` 与 `plugin-data/<slug>/`。
- **Unix 命令护栏（`guard-exec`，独立阶段）的技术差异说明**：
  - 命令护栏需要「允许运行任意开发命令，但禁止读取 `<data_dir>`（含 `evidence-ed25519.key`）和修改 `.nexteda/` 非 workcopy 目录」。
  - **macOS Seatbelt** 原生支持「宽放 + 后置精确 `(deny file-read* (subpath ...))` / `(deny file-write* (subpath ...))`」，可直接做 `guard-exec`。
  - **Linux Landlock** 是纯白名单，无法写单条「放行 `/` 但拒 `<data_dir>`」规则；实现 Linux `guard-exec` 需要沿敏感目录祖先逐层放行兄弟项（并在宿主进程设 `PR_SET_DUMPABLE(0)` 防 `/proc/<pid>/mem`），或仅在检测到 `bwrap` 且 userns 可用时用挂载遮蔽。因为复杂度和边界情况远高于进程插件沙箱，拆为独立阶段 3，不与插件沙箱混在一个 PR 里。

### 4.2 分步计划与验收标准

| 阶段 | 范围 | 验收标准 |
| --- | --- | --- |
| **阶段 1：Linux 进程插件沙箱** | `crates/sandbox` 新增 Linux `landlock` + `seccomp-bpf` 容器；`plugin_launch.rs` 对 Linux 打开 `contains()` 与 `Inputs::stage`；解除 Linux Python 插件限制；CI `ubuntu-latest` 实跑 | 1. 原生探针对照（容器外全通、容器内全拒）：读 `evidence-ed25519.key`（`0600`）与 `.nexteda/dag/` → `EACCES`；写插件目录/工程/`.nexteda/` → `EACCES`；IPv4/IPv6 TCP/UDP → `EPERM`；起 `/bin/sh` → `EACCES`；读 `runs/.input` 与写 `runs/<slug>` 正常。<br>2. 经真宿主在 `ubuntu-latest` 跑通 5 个官方 Node 插件与 Python 测试插件（含取消、超时、崩溃后无残留进程与副本）。<br>3. 变异对照全杀（去掉 Landlock / 去掉 seccomp / 漏禁 UDP / 漏放副本隔离）。 |
| **阶段 2：macOS 进程插件沙箱** | `crates/sandbox` 新增 macOS `sandbox-exec` SBPL 容器（处理 `/private` 规范化与 `-D` 参数化）；`plugin_launch.rs` 对 macOS 打开 `contains()`；CI 新增轻量 `macos-latest` 沙箱测试任务 | 1. `macos-latest` CI 上原生探针 + Node/Python 插件通过与阶段 1 同等的读写越界（含 `evidence-ed25519.key`、`.nexteda/dag/`）、断网、禁起子进程测试。<br>2. 路径含空格/中文/符号链接测试通过。<br>3. 变异对照全杀。 |
| **阶段 3：Linux / macOS 命令护栏（`guard-exec`）** | 把 `docs/命令护栏.md` 扩到 macOS（Seatbelt）与 Linux（Landlock 祖先排除或可选 `bwrap` + `PR_SET_DUMPABLE(0)`），在对应平台实测后再调整 `policy.ts` 的询问策略 | 1. 助手命令读 `<data_dir>/evidence-ed25519.key`、改 `.nexteda/dag/` 与 `.nexteda/workflow-runs/`、读宿主进程内存均被拒绝。<br>2. 常用开发命令（`git`、`python`、`node`、读写普通工程文件与 workcopy）正常通过。 |
| **阶段 4（可选，独立 issue）** | 评估将 `bringup`、`impedance-check` 迁 Rust WASM | 不阻塞阶段 1–3；若立项需与现行 Node 版本输出逐项对照。 |

## 5. 用户已确认的 3 项决定（2027-01-02）

用户 2027-01-02 原话：「2.A、A、允许」，三项均已定案：

1. **系统不支持沙箱时怎么办（#616 必答）→ 定案：选项 A（硬拒绝启动）**：
   - 旧 Linux 内核（< 5.13 或未开 Landlock）或 `sandbox-exec` 不可用时，进程插件拒绝启动并给出清晰原因与系统要求（与 Windows AppContainer 策略一致）；仅在显式设置开发环境变量（如 `NEXTEDA_ALLOW_UNCONTAINED_PLUGINS=1`）时放行并在 `plugins_list` 中告警。
   - ~~选项 B~~（不采用）：Node 25+ 在无 Landlock 的旧 Linux 内核上降级为仅 `--permission` + 告警放行。
2. **Linux 依赖选型 → 定案：选项 A（引入 `landlock` + `seccompiler`）**：
   - 在 `crates/sandbox` 的 `[target.'cfg(target_os = "linux")'.dependencies]` 引入 `landlock`（MIT/Apache-2.0）与 `seccompiler`（Apache-2.0/BSD-3-Clause），降低手写多架构 BPF 与 ABI 兼容的出错面；动手前先实测传递依赖数（`crates/host` 依赖 `nexteda-sandbox`，`architecture_guard.rs` 当前实测 111 / 上限 115，若超上限需评估独立子程序或精简依赖）。
   - ~~选项 B~~（备选，仅在传递依赖突破上限且无法拆离时再评估）：零新增 crate，直接用已有 `libc` 手写封装。
3. **CI 覆盖策略 → 定案：允许**：
   - 阶段 2 在 `ci-core.yml` 增加一个轻量的 `macos-latest` 沙箱专项 job（仅编译并运行 `nexteda-sandbox` 与沙箱相关集成测试，不跑全量测试，控制 Actions 分钟数消耗）。
