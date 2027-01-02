# Linux 与 macOS 系统级沙箱调研与方案（#616）

> 状态：**方案已确认（2027-01-02，用户原话：「2.A、A、允许」）**，按阶段 1 → 2 → 3 推进实现。涉及 #616（Linux / macOS 进程插件 OS 沙箱）、#588/#617（保护 `<data_dir>/evidence-ed25519.key` 与 `.nexteda/dag/`）及 [命令护栏](命令护栏.md) 的跨平台缺口。

## 1. 现状核对（对照 `origin/main` `a4dcd734`，2027-01-02）

动手前先对照当前主干核实，更正原 #616 正文中的三处过时表述：

1. **进程插件已全部断网**：主干没有「本机 `WebProxy` 端口」。声明 `network: "allowlist:..."` 的插件由宿主经 stdio 代发请求（`nexteda-pkg`），**所有进程插件容器内一律无网络权限（含回环）**（见 [进程插件宿主](进程插件宿主.md)「系统容器」）。
2. **容器内不挂载整个项目目录**：启用系统容器后，`filesystem: "project-readonly"` 插件通过 `Inputs::stage` 只拿到调用参数点名文件的隔离副本（`runs/.input/<slug>/<callId>/`，排除 `.nexteda/`、`.git/`、`node_modules/` 与链接），容器本身无法访问工程目录。
3. **当前进程插件盘点**：官方以 `kind: "process"` 运行的插件只剩 **5 个 Node 插件**，全部声明 `network: "none"`、`filesystem: "project-readonly"`、`output: "run-dir"`：`bringup`、`impedance-check`、`mfg-check`、`review-schematic`、`script-check`。其余官方插件均已转为 `wasm` 或 `pack`。
4. **当前跨平台保护缺口**：
   - **Windows**：进程插件（Node / Python / WASM 第二层）统一跑在 AppContainer 中（`crates/sandbox/src/sandbox/windows.rs`）；助手命令经受限令牌与 NTFS 拒绝规则跑在 `guard-exec` 中（`crates/sandbox/src/guard.rs`）。
   - **Linux / macOS**：`LaunchContext::contains()` 用 `cfg!(windows)` 过滤，在这两个系统上恒为 `None`。Node 插件仅靠 `--permission`（Node 官方声明不保证防恶意代码）且开放整个工程目录只读（`.nexteda/dag/` 可读）；Python 插件默认拒绝启动（仅开发开关 `NEXTEDA_ALLOW_UNCONTAINED_PYTHON=1` 放行）；助手命令无 `guard-exec` 保护，可直接读取 `<data_dir>/evidence-ed25519.key`（`0600`）并篡改 `.nexteda/dag/`、`.nexteda/workflow-runs/`。
   - 已经跨平台成立的一层：宿主启动插件前清空环境变量，Unix 上只带回 `HOME`、`LOGNAME`、`PATH`、`SHELL`、`TERM`、`USER`（`plugin_process.rs` 的 `INHERITED_ENV_VARS`），宿主环境里的密钥不会经环境变量进插件。

## 2. 技术调研与实测对比

### 2.1 候选机制对比

| 机制 | 最低系统/内核版本 | 额外权限 / 安装 | 发行版默认状态 | 许可证 | Rust 生态与维护 | 成熟工程参考 | 核心局限 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **Linux Landlock LSM** | 内核 5.13（ABI v1 文件）；5.19（v2 `REFER`）；6.2（v3 `TRUNCATE`）；6.7（v4 TCP）；6.10（v5 设备 `ioctl`）；6.12（v6 抽象 Unix 套接字与信号）；7.1（v9 路径 Unix 套接字）；7.2（UDP，见 crate 文档） | 零特权（仅需 `PR_SET_NO_NEW_PRIVS`）、零外部程序 | [landlock.io](https://landlock.io/integrations/) 列为默认开启：Ubuntu 20.04 起、Fedora 35 起、Arch、Debian Sid（5.18 起）；Debian 12/13 未实机核对 | Linux 内核（GPL-2.0 系统调用边界） | [`landlock`](https://crates.io/crates/landlock) `0.4.8`（MIT OR Apache-2.0，MSRV 1.77，landlock-lsm 官方维护，支持到 ABI v10） | Arch `pacman` 7 的下载沙箱；Codex CLI 的旧后备（现默认改用 `bwrap`，受限文件策略下拒用 Landlock，理由是它隔不开 Unix 套接字，见其 [linux-sandbox README](https://github.com/openai/codex/blob/main/codex-rs/linux-sandbox/README.md)） | **纯白名单模型**（无单条 deny 规则）；`chdir`、`stat`、`chmod`、`chown`、`setxattr`、`utime`、`flock`、`fcntl`、`access` 管不了（[内核头文件](https://github.com/torvalds/linux/blob/master/include/uapi/linux/landlock.h)）；ABI v1–v3 无网络规则，v4–v9 只管 TCP；v9 之前不管连接路径 Unix 套接字 |
| **Linux seccomp-bpf** | 内核 3.5（`SECCOMP_MODE_FILTER` + `PR_SET_NO_NEW_PRIVS`） | 零特权、零外部程序 | 全部主流发行版默认开启（`CONFIG_SECCOMP_FILTER=y`） | Linux 内核 | [`seccompiler`](https://crates.io/crates/seccompiler) `0.5.0`（Apache-2.0 OR BSD-3-Clause，rust-vmm / Firecracker 生态，支持 x86_64/aarch64/riscv64，最近一版 2025-03） | Chromium/Electron、Firecracker、OpenAI Codex CLI | 不能按文件路径过滤（指针参数存在 TOCTOU）；必须与文件系统隔离配合使用；x86_64 上要另外处理 x32 系统调用号（见 4.1） |
| **Linux bubblewrap (`bwrap`)** | 需要无特权 user namespace（内核 3.8 起才有）；0.12.0 起不再支持 setuid 安装 | 零 root，但**依赖无特权 User Namespace 且需外部安装 `bwrap`** | Minimal/标准安装默认**不预装**（装 Flatpak 才带）；**Ubuntu 24.04 默认启用 AppArmor 拦截无特权 userns**（`kernel.apparmor_restrict_unprivileged_userns=1`），无 sudo 配 AppArmor 规则即失败 | LGPL-2.1-or-later | 无须 crate，直接子进程调用 | Flatpak、Claude Code（Linux，另需 `socat`）、Codex CLI（Linux 默认，缺系统版时用随包的） | 外部二进制依赖 + Ubuntu 24.04 AppArmor 开箱即报错；容器/CI 嵌套环境常禁 userns |
| **macOS `sandbox-exec` (Seatbelt)** | macOS 10.5+（SBPL `(version 1)`） | 零特权、系统内置 `/usr/bin/sandbox-exec` | 全部 macOS 内置，man 手册标为 deprecated（从哪个版本起未核实），苹果不承诺稳定；Codex CLI 与 Claude Code 现在仍在用（本文未在任何 macOS 上实测） | Apple 专有系统组件 | 无需第三方 crate，直接执行 `/usr/bin/sandbox-exec -f <profile> -D KEY=VAL ...` | Claude Code、OpenAI Codex CLI、Bazel；Chromium 用同一套 Seatbelt 机制 | 官方标弃用且属未公开内部机制：大版本升级可能新增系统调用需求（第三方问题报告称 Tahoe 上 `zsh` 要读新的 `hw.*` sysctl，严格 profile 下启动失败；未复现），须在 `macos-latest` CI 持续回归 |
| macOS App Sandbox / 轻量虚拟机（对照排除） | macOS 10.7+ / Apple Silicon Virtualization.framework | App Sandbox 需静态签名 entitlement，不能对任意子进程动态授目录；虚拟机需独立 Linux 镜像与数十到数百 MB 内存 | — | — | — | Docker/Lima | App Sandbox 无法动态按每次调用限定 `runs/<slug>`；虚拟机启动与体积不适合每次插件调用 |

### 2.2 本机 Linux 实测（2027-01-01，WSL2 Debian 13 trixie，内核 `6.18.33.2-microsoft-standard-WSL2`，普通用户）

作者（Antigravity）在 `/tmp/nexteda-616-*` 构造与 NextEDA 相同的目录布局（`data/evidence-ed25519.key` 权限 `0600`、`project/.nexteda/dag/node.json`、`runs/.input/demo/board.txt`、`runs/demo/r1/`），**作者用的探针脚本没有提交，下表不能按原样复现**（审查另做的小探针见 2.3）。对比「无沙箱对照」「Landlock (ABI v7) + seccomp-bpf（C 探针与真实 `/usr/bin/python3 -E -s -B`）」「`bwrap --unshare-all --die-with-parent`」：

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
| 启动中位延迟（10 轮，`python3 -c pass`） | 15.4–15.6 ms | — | **14.2 ms**（与对照的差别在波动内） | **16.5 ms**（+0.9 ms） |

**实测中发现的一个关键坑**：Landlock 的 `LANDLOCK_RULE_PATH_BENEATH` 若对**普通文件**（如 `/usr/bin/python3.13`、`/etc/ld.so.cache`、`/dev/null`）传入目录专属位（`READ_DIR`、`MAKE_*`、`REMOVE_*`），内核直接返回 `EINVAL`；放行单个文件前必须按 `S_ISDIR` 裁剪权限位（`landlock` crate 的 `AccessFs::from_file` 已区分）。

### 2.3 审查复测：Landlock 单独挡不住的（2027-01-02）

同一台 WSL2 Debian 13（内核 6.18.33.2，ABI v7，x86_64），用附录的脚本：只上 Landlock（全部文件权限位，不设网络规则和 scope，与原方案一致），白名单是 `/usr/lib`、`python3.13` 和一个运行目录，其余目标都在白名单之外。

| 操作 | 结果 | 对原方案意味着什么 |
|---|---|---|
| 读密钥、`truncate(2)` 密钥 | 拒绝 | 文件内容挡得住（`truncate` 要 ABI ≥ 3） |
| `stat`、`chmod`、`utime` 密钥 | **放行** | 能看元数据、改权限和时间 |
| 连白名单外的 Unix 套接字 | **放行** | 原方案的 seccomp 只拦 `AF_INET` 等，不拦 `AF_UNIX`。这台机器的 `/run/user/<uid>/` 里就有 D-Bus、systemd、ssh 代理、密钥环的套接字；连上 D-Bus 就能让 systemd 在沙箱外起进程（没有实际演示逃逸） |
| 给沙箱外的进程发 `SIGKILL` | **放行** | 能杀宿主、桌面端和用户的其他进程 |
| `fork` 后 `setsid` | **放行** | 子进程脱出进程组，`killpg` 收不掉 |
| 设 `PR_SET_DUMPABLE(0)` 后 `execv` | 变回 1 | 启动前给插件设它没有用 |
| x32 系统调用号的 `socket`（无过滤器时） | 可用（内核 `CONFIG_X86_X32_ABI=y`） | 只按常规调用号拦的过滤器可以绕过；`seccompiler` 生成的过滤器[只核对架构](https://github.com/rust-vmm/seccompiler/blob/main/src/backend/bpf.rs)，不处理 x32 位 |

以上缺口的处理写进了 4.1；处理之后的效果**未验证**。

### 2.4 未验证项（如实标明）

- **内核低于 6.2（ABI v1/v2）上的行为**：没有这样的内核，未验证。
- **seccomp 过滤器本身**：审查没有复测作者那张表里 seccomp 和 `bwrap` 两列（只确认本机装有 `bwrap` 0.12.0 且能起进程）。
- **CI `ubuntu-latest` 实跑**：未验证（尚未改动代码与 workflow；尤其是 Ubuntu 24.04 runner 上 `kernel.apparmor_restrict_unprivileged_userns` 默认值对 `bwrap` 的实际影响，以及 Linux 上 Node 26 在 Landlock + seccomp 下运行 5 个官方插件的实测）。
- **macOS（`macos-latest` / Sequoia / Tahoe）实跑**：**全部未验证**（本机为 Windows + WSL2 Linux，无 macOS 机器；须在方案确认后由阶段 2 PR 接入 `macos-latest` CI 实跑验证读/写越界、断网与 Node/Python 启动）。

## 3. 另一条路值不值：把剩下 5 个官方 Node 插件改成 WASM？

对照主干统计剩余 5 个官方 Node 插件的体量与性质（只数 `.mjs`、`.js`、`.json`，不含 `tests/` 和 `*.test.mjs`）：

| 插件 | 非测试文件数 | 代码行数 | 性质与迁 WASM 评估 |
| --- | ---: | ---: | --- |
| `bringup` | 4 | 614 | 纯 JSON 规则与清单生成，迁 Rust WASM 成本低 |
| `impedance-check` | 9 | 2,948 | 纯数学 2D FVM 求解器，无第三方依赖，迁 Rust WASM 成本中且计算更快 |
| `mfg-check` | 15 | 6,955 | Gerber/Excellon/BOM/DFM/SVG 渲染，零依赖但逻辑庞大，迁 Rust WASM 成本高 |
| `review-schematic` | 23 | 7,158 | **绑定上游 JS 仓库 `easyeda-schematic-review-skill@e025efc` + 12 个补丁**（`verify-upstream.mjs` 逐字节核对）。重写 Rust 会切断上游同步；若打包 QuickJS/Javy 进 WASM 则引入 JS 引擎依赖、体积与 WASI 适配负担 |
| `script-check` | 3 | 292 | 核心功能是执行助手编写的任意 JS（`node:vm`，源码明确注释「what holds a hostile one is the host around this process」）。迁 WASM 需内嵌 JS 解释器 |

**结论：迁 WASM 不能替代 Linux / macOS 的 OS 级沙箱。** 理由有三条：

1. **第三方插件刚需**：用户自装的 Node / Python 社区插件（#447、#579）不能要求全写成 WASM；目前 macOS/Linux 上 Python 插件完全装不了。
2. **纵深防御与命令护栏刚需**：`nexteda-wasm` 自身在 Windows 上也套了一层系统容器（防解释器漏洞）；更重要的是助手命令行 `guard-exec`（保护 `evidence-ed25519.key` 与 `.nexteda/dag/`）无法靠 WASM 替代。
3. **上游同步成本**：`review-schematic`（~7,000 行）强依赖上游 JS 补丁链，硬重写收益为负。

建议：**主线先补齐 Linux / macOS 系统沙箱**；后续若想减少随包 Node 依赖，可另开独立 issue 仅评估将 `bringup` 与 `impedance-check` 迁 Rust WASM。

## 4. 推荐方案与分步路线

### 4.1 架构设计（统一收口在 `crates/sandbox` 与 `nexteda-host sandbox-exec`）

保持 `crates/host` 依赖红线不变（`architecture_guard.rs`），所有 OS 沙箱实现放在 `crates/sandbox`（按 `cfg(target_os = "linux")` / `cfg(target_os = "macos")` 隔离，不增加 Windows 依赖）：

- **Linux 进程插件沙箱：Landlock LSM + seccomp-bpf（不依赖 `bwrap`）**
  - **为什么不选 `bwrap` 作为默认方案**：零外部二进制依赖、免装包、不受 Ubuntu 24.04 的 AppArmor 限制和容器里禁用 userns 影响。代价是下面这些 `bwrap` 用命名空间顺带解决的事，要自己用 seccomp 逐项补。
  - **文件系统（Landlock，要求 ABI ≥ v1，尽量启用 v2/v3 `REFER`/`TRUNCATE`；ABI < 3 时 `truncate(2)` 不受管，seccomp 必须拦掉它和「只读打开加 `O_TRUNC`」（`openat2` 返回 `ENOSYS`））**：
    - 仅放行只读+执行：插件使用的 `node` / `python` / `nexteda-wasm` 二进制及系统共享库目录（`/usr/lib`、`/lib`、`/lib64`、动态链接器与 `/etc/ld.so.cache`）、Python 标准库目录；**不放行 `/bin/sh`、`/usr/bin` 整目录**，直接从内核层阻断启动任意系统命令。
    - 仅放行只读：插件自身目录、`runs/.input/<slug>/`（复用 `Inputs::stage` 副本，工程目录与 `.nexteda/dag/` 完全不放行）、授权的 `packs` 目录、`/dev/null`、`/dev/urandom`（`/dev/null` 需可写）。
    - 仅放行读写：`runs/<slug>/`（声明 `run-dir` 时）、`<data_dir>/plugin-data/<slug>/`（声明 `plugin-data` 时）、`runs/.input/<slug>/`（声明 `workcopy-only` 时）。
    - `<data_dir>/evidence-ed25519.key` 与项目 `.nexteda/` 均在白名单之外，内核直接返回 `EACCES`。
  - **网络与危险系统调用（seccomp-bpf，x86_64 + aarch64）**：
    - **`socket()` 一律返回 `EPERM`，不按协议族挑**（插件只经继承来的标准输入输出通信；`socketpair` 放行）。这样 TCP/UDP/raw、Netlink、Vsock 和上一节的 Unix 套接字（D-Bus、ssh 代理、Docker）一起堵住。Node 26、Python 能否在此限制下启动，阶段 1 实测。
    - x86_64 上同时拒绝带 x32 位（`0x40000000`）的系统调用号。
    - 发信号：ABI ≥ 6 用 `LANDLOCK_SCOPE_SIGNAL`（连同 `LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET`）；更旧的内核用 seccomp 把 `kill`、`tgkill` 等的目标限定为插件自己。
    - 和 Windows 的「不能起任何进程」对齐：拒绝 `fork`、`vfork`、不带 `CLONE_THREAD` 的 `clone`（`clone3` 返回 `ENOSYS`）、`setsid`。只靠不放行 `/bin/sh` 不够：解释器仍能再起自己。
    - 补 Landlock 管不了的改元数据：拒绝 `chmod`、`chown`、`utime`、`setxattr` 各族；5 个官方插件是否受影响阶段 1 实测，放不了的话记进「挡不住什么」。`stat` 拦不了（正常运行要用），白名单外文件的存在、大小和时间看得到。
    - 拒绝 `keyctl`、`add_key`、`request_key`（会话密钥环）和 `ioctl` 的 `TIOCSTI`、`TIOCLINUX`（标准错误是终端时能往里塞输入）。
    - 禁止 `ptrace`、`process_vm_readv`、`process_vm_writev`、`bpf`、`io_uring_setup`（防止经 `io_uring` 绕过或读宿主内存）。
    - `execve` 前把 3 号以上的句柄全部设为关闭（`close_range`），不让宿主从父进程接来的句柄传进插件。
    - 宿主给自己设 `PR_SET_DUMPABLE(0)`（插件启动前设没用，`execve` 会改回 1）。`PR_SET_PDEATHSIG(SIGKILL)` 跟的是起进程的那个**线程**，在 tokio 里要固定从活得和宿主一样长的线程起；另配现有 `process_group(0)` + `killpg`。
- **macOS 进程插件沙箱：`/usr/bin/sandbox-exec`（动态 SBPL）**
  - 动态生成 `(version 1)` 最小权限 `(deny default)` profile，路径全部经 `-D KEY=VALUE` 参数化（避免路径引号/转义注入），并先 `canonicalize()` 消除 `/var` → `/private/var`、`/tmp` → `/private/tmp` 符号链接坑。
  - 规则：`(deny network*)` 全断网；仅允许 `(allow process-exec (literal ...))` 启动解释器本身、禁止派生其他程序；`process-fork`、给别的进程发信号、`mach-lookup`（经 launchd、`open`、钥匙串之类的系统服务绕出去）按 `deny default` 只放行启动所必需的项，逐项实测；只读系统共享库与 `dyld` 缓存、插件目录、`runs/.input/<slug>/`、授权 `packs`；仅允许读写 `runs/<slug>/` 与 `plugin-data/<slug>/`。
- **Unix 命令护栏（`guard-exec`，独立阶段）的技术差异说明**：
  - 命令护栏需要「允许运行任意开发命令，但禁止读取 `<data_dir>`（含 `evidence-ed25519.key`）和修改 `.nexteda/` 非 workcopy 目录」。
  - **macOS Seatbelt** 原生支持「宽放 + 后置精确 `(deny file-read* (subpath ...))` / `(deny file-write* (subpath ...))`」，可直接做 `guard-exec`。
  - **Linux Landlock** 是纯白名单，无法写单条「放行 `/` 但拒 `<data_dir>`」规则；实现 Linux `guard-exec` 需要沿敏感目录祖先逐层放行兄弟项（并在宿主进程设 `PR_SET_DUMPABLE(0)` 防 `/proc/<pid>/mem`；还要挡住经会话 D-Bus、systemd 在沙箱外起进程，macOS 上对应 launchd），或仅在检测到 `bwrap` 且 userns 可用时用挂载遮蔽。因为复杂度和边界情况远高于进程插件沙箱，拆为独立阶段 3，不与插件沙箱混在一个 PR 里。

### 4.2 分步计划与验收标准

| 阶段 | 范围 | 验收标准 |
| --- | --- | --- |
| **阶段 1：Linux 进程插件沙箱** | `crates/sandbox` 新增 Linux `landlock` + `seccomp-bpf` 容器；`plugin_launch.rs` 对 Linux 打开 `contains()` 与 `Inputs::stage`；解除 Linux Python 插件限制（现有 `python_home` 按 Windows 目录布局找标准库，`python_unavailable` 写死了只有 Windows，都要改）；CI `ubuntu-latest` 实跑 | 1. 原生探针对照（容器外全通、容器内全拒）：读 `evidence-ed25519.key`（`0600`）与 `.nexteda/dag/` → `EACCES`；写插件目录/工程/`.nexteda/` → `EACCES`；IPv4/IPv6 TCP/UDP → `EPERM`；起 `/bin/sh` → `EACCES`；连任意 Unix 套接字、x32 号的 `socket`、给宿主发信号、`fork`、`setsid`、`chmod` 白名单外文件、读 `/proc/<宿主 pid>/environ` → 拒绝；读 `runs/.input` 与写 `runs/<slug>` 正常。<br>2. 经真宿主在 `ubuntu-latest` 跑通 5 个官方 Node 插件与 Python 测试插件（含取消、超时、崩溃后无残留进程与副本）。<br>3. 变异对照全杀（去掉 Landlock / 去掉 seccomp / 漏禁 UDP / 漏禁 `AF_UNIX` / 漏掉 x32 判断 / 漏放副本隔离）。 |
| **阶段 2：macOS 进程插件沙箱** | `crates/sandbox` 新增 macOS `sandbox-exec` SBPL 容器（处理 `/private` 规范化与 `-D` 参数化）；`plugin_launch.rs` 对 macOS 打开 `contains()`；CI 新增轻量 `macos-latest` 沙箱测试任务 | 1. `macos-latest` CI 上原生探针 + Node/Python 插件通过与阶段 1 同等的读写越界（含 `evidence-ed25519.key`、`.nexteda/dag/`）、断网、禁起子进程测试。<br>2. 路径含空格/中文/符号链接测试通过。<br>3. 变异对照全杀。 |
| **阶段 3：Linux / macOS 命令护栏（`guard-exec`）** | 把 `docs/命令护栏.md` 扩到 macOS（Seatbelt）与 Linux（Landlock 祖先排除或可选 `bwrap` + `PR_SET_DUMPABLE(0)`），在对应平台实测后再调整 `policy.ts` 的询问策略 | 1. 助手命令读 `<data_dir>/evidence-ed25519.key`、改 `.nexteda/dag/` 与 `.nexteda/workflow-runs/`、读宿主进程内存均被拒绝。<br>2. 常用开发命令（`git`、`python`、`node`、读写普通工程文件与 workcopy）正常通过。 |
| **阶段 4（可选，独立 issue）** | 评估将 `bringup`、`impedance-check` 迁 Rust WASM | 不阻塞阶段 1–3；若立项需与现行 Node 版本输出逐项对照。 |

## 5. 用户已确认的 3 项决定（2027-01-02）

用户 2027-01-02 原话：「2.A、A、允许」（方案作者 Antigravity 记录）。

1. **电脑上做不了沙箱时怎么办（#616 必答）→ 定案：不启动插件**。
   - 意思是：内核太旧（低于 5.13 或没开 Landlock）的 Linux、`sandbox-exec` 用不了的 macOS 上，插件直接不能用，界面写明原因和要求，和 Windows 一样。代价是这类电脑上连 5 个官方插件也用不了。开发时可设环境变量（如 `NEXTEDA_ALLOW_UNCONTAINED_PLUGINS=1`，尚未实现）放行并告警。
   - ~~不采用~~：旧 Linux 上退回只靠 Node `--permission`，带警告运行。
2. **Linux 上用现成的库还是自己写 → 实测修订定案（2027-01-02，用户原话：「那就B」）：纯 `libc` 实现 Landlock + 统一单过滤器 seccomp-bpf**。
   - **三方案 WSL2 实测对比（2027-01-02，Debian 13，Linux `6.18.33.2`，x86_64，Landlock ABI v7，`CONFIG_X86_X32_ABI=y`，Rust `1.96.0`）**：
     - **方案 C（`landlock 0.4.8` + `seccompiler 0.5.0`）实测淘汰**：传递依赖到 `116 / 115` 破架构红线；源码证实且真核实测默认 `seccompiler` **被 x32 `syscall(0x40000000 + SYS_socket)` 直接绕过**（24/25 失败）；单过滤器仅支持一种匹配动作导致必须叠装 2 条共 207 条 BPF 指令（2.35×）；clean release `3.74 s`、strip 体积 `+68 KB`。
     - **方案 A（`landlock 0.4.8` + `libc` seccomp-bpf）**：依赖顶满 `115 / 115`（0 余量，且多编译一份 `syn 2.0.119` 与 `enumflags2_derive` proc-macro），clean release `3.03 s`、strip `+36 KB`；且 `RulesetStatus::PartiallyEnforced` 不给具体 ABI 号，为 seccomp 决定 `<3`/`<6` 补洞时仍要手调一次原始 `SYS_landlock_create_ruleset`。
     - **方案 B（纯 `libc`，最终采用）**：`111 / 115`（**+0 依赖**，保留全部 4 槽余量），clean release `1.32 s`、strip 基准 388 KB，1 条统一 BPF 仅 88–130 指令、原生拦截 x32 与 `ABI < 3` / `< 6` 降级，25/25 真核探针全过，配合内存 BPF 解释器单测与变异对照把关。
3. **要不要在 CI 里加 macOS 机器 → 定案：允许**。
   - 阶段 2 在 `ci-core.yml` 加一个只跑沙箱测试的 `macos-latest` 任务。这是目前唯一能实测 macOS 的办法，代价是每个 PR 多一个任务。

## 6. 阶段 1 实现记录与实测证据（2027-01-02，Linux 进程插件沙箱）

- **核心实现**：
  - `crates/sandbox/src/sandbox/linux.rs`：纯 `libc` Landlock（ABI v1–v6+ 自适应、`O_PATH` 文件/目录掩码、最小系统只读/只执行白名单含 `/etc/ssl/openssl.cnf`、显式白名单失败即拒）+ 单条统一 seccomp-bpf 过滤器（架构校验、`x86_64` x32 拒、`clone3 -> ENOSYS` + `clone(CLONE_THREAD)` 且禁 `CLONE_NEW*`、`socket`/`connect`/`bind`/`listen`/`accept*` 全拒并放行 `socketpair`、按路径元数据写 `chmod`/`fchmodat`/`fchmodat2`/`chown*`/`utime*`/`*xattr` 全拒、按句柄 `fchmod` 仅放行无 `S_ISUID|S_ISGID` 位以支持 Node `fs.copyFileSync`/libuv 与 Rust `std::fs::copy`、`keyctl`/`ptrace`/`process_vm_*`/`bpf`/`io_uring*`/`pidfd_*`/`unshare`/`mount`/`chroot` 拒、`ioctl` `TIOCSTI`/`TIOCLINUX` 拒、继承句柄 `close_range(3, MAX, CLOSE_RANGE_CLOEXEC)` 清理、ABI `< 3` `truncate`/`openat(O_TRUNC)`/`openat2 -> ENOSYS` 补洞、ABI `< 6` `kill`/`tgkill` 限本进程 PID）。
    - **残余边界（实测记录）**：白名单外文件（`evidence-ed25519.key`、`.nexteda/dag/`、工程文件）既无法打开（Landlock `EACCES`），在 `O_PATH` 句柄上调 `fchmod` 也由内核拒绝（`EBADF`），按路径 `chmod`/`fchmodat`/`fchmodat2` 被 seccomp 拒绝（`EPERM`），完全改不了权限；但同 UID 插件仍可对自己能以 `O_RDONLY` 打开的白名单内只读文件（插件自身目录与临时副本 `runs/.input/<slug>`）调无 setuid/setgid 位的 `fchmod`（改不了内容）。
  - `crates/host/src/main.rs`：Linux `sandbox-exec` 直接走 `env::args_os()` 支持任意字节路径；`run_mcp` 启动时设 `PR_SET_DUMPABLE(0)` 防 `/proc/<host_pid>/environ` 与 `/proc/<host_pid>/mem`。
  - `crates/host/src/plugin_process.rs`：Linux 插件子进程改由单条进程级常驻线程 `nexteda-linux-spawner` 拉起并在 `pre_exec` 设 `PR_SET_PDEATHSIG(SIGKILL)` + 核 `getppid()`，避免 Tokio 线程退出误杀。
  - `crates/host/src/plugin_launch.rs`：Linux 打开 `LaunchContext::contains()` 与 `Inputs::stage` 副本隔离；缺 Landlock 默认强拒绝（开发开关 `NEXTEDA_ALLOW_UNCONTAINED_PLUGINS=1`）；补全 Unix `python_home()`（仅授 `lib/`/`lib64/`，绝不放行 `/usr/bin`）与 `python_unavailable()`，解除 Linux Python 插件安装与运行限制。
- **实测证据（WSL2 Debian 13，Linux `6.18.33.2`，x86_64，Landlock ABI v7，Rust `1.96.0`，Python `3.13.5`，官方 Linux Node `v26.15.1`）**：
  - `cargo clippy --locked -p nexteda-sandbox -p nexteda-host -p nexteda-pkg --all-targets -- -D warnings`（Windows 与 Linux 双平台）：0 告警。
  - `nexteda-sandbox` 单测 6/6（含内存 BPF 解释器覆盖 ABI 2/5/7 全部跳转分支）；`architecture_guard` 5/5（传递正常依赖保持 **111 / 115**）。
  - `crates/host/tests/sandbox_linux.rs` 4/4：
    - 原生探针对照（容器外基线放行 → 容器内全部拦截，路径含中文和空格「带 空格」）：读 `evidence-ed25519.key`（`0600`）、读 `.nexteda/dag/`、写插件目录/数据目录、`truncate`/`chmod`/`fchmodat`/`fchmod(O_PATH)`/`fchmod(setuid)`/`utimensat`/`setxattr`、IPv4 TCP、IPv6 UDP、未绑定原生 `socket(AF_INET, SOCK_DGRAM)+sendto`、路径 Unix 套接字、x86_64 x32 `socket`、`fork`、`/bin/sh`、`setsid`、`kill` 外部进程、继承 FD ≥ 3、读宿主 `/proc/<pid>/environ` 全部被拒；读暂存输入、`fs::copy` 到 `run-dir`、写/截断 `run-dir`、读 `/proc/self/stat`、`socketpair`、`std::thread::spawn`、自发信号 0 全部正常。
    - 经真实 `nexteda-host mcp` 钉住并实调全部 5 个官方 Node 插件（`bringup_checklist`、`imp_solve`、`mfg_inspect_pack`、`schreview_run` 含 `fs.copyFileSync`、`script_check`），均通过且退出后无残留副本；在仅装有 Node 24 的环境（如 CI `core`）自动设 `NEXTEDA_ALLOW_NODE_NETWORK=1` 由 Linux 沙箱兜底实跑。
  - `crates/host/tests/python_plugins.rs` 2/2（0.24 s）：真实 Python 3.13 插件经 `nexteda-host mcp` 完成暂存读、原路径还原、`run-dir` 写、`threading.Thread` 与 `OPENBLAS_NUM_THREADS=1`，14 项越权攻击全部被内核拦截。
  - 真实 WASM 插件（`nexteda-datasheet.wasm`）经 `nexteda-host sandbox-exec -- nexteda-wasm` 在 ext4 上握手并列出全部 5 个工具。
  - `crates/host` 全量库单测（255 项）与其余非 clang 集成测试（`mcp_stdio`、`workcopy_stdio`、`user_plugins`、`folder_plugins`、`plugin_primitives_stdio`、`programs_stdio`、`instrument_stdio` 等）全部通过。
  - **启动开销**（7 次中位数）：Python 3.13 `13.87 ms → 14.61 ms`（**+0.75 ms**）；Node 26 `19.31 ms → 21.74 ms`（**+2.42 ms**）。
  - **变异对照 6/6 全杀**：去掉 Landlock、去掉 seccomp、仅漏禁 `SYS_socket`（触发补强未绑定原生 UDP 探针）、漏禁 `AF_UNIX`、去掉 x32 检查、关闭 Linux 副本隔离，均被对应测试击杀。
- **阶段 1 仍未验证项**：
  - Linux 内核 `< 6.2`（Landlock ABI v1/v2）真机运行（ABI 2/5 的 BPF 分支已由内存 BPF 解释器单测覆盖，但无旧内核实机）；
  - Linux `aarch64` 真机运行（无 ARM64 Linux 机器）；
  - CI `ubuntu-latest` 实跑（随本 PR 的 CI 任务验证）；
  - 阶段 2（macOS `sandbox-exec`）与阶段 3（Linux / macOS `guard-exec` 命令护栏）待后续 PR。

## 附录：2.3 的复测脚本

在 x86_64、Landlock ABI ≥ 3、装有 `/usr/bin/python3.13` 的 Linux 上存成 `probe.py`，`python3 probe.py`。只在 `/tmp/nx-*` 下建文件，跑完可删。

```python
import ctypes, os, signal, socket, struct, subprocess, sys, tempfile, time

libc = ctypes.CDLL(None, use_errno=True)
libc.syscall.restype = ctypes.c_long
base = tempfile.mkdtemp(prefix="nx-")
allowed, outside = f"{base}/run", f"{base}/data"
os.mkdir(allowed)
os.mkdir(outside)
key = f"{outside}/key"
open(key, "w").write("secret")
os.chmod(key, 0o600)
server = socket.socket(socket.AF_UNIX)
server.bind(f"{outside}/agent.sock")
server.listen(4)
victim = subprocess.Popen(["sleep", "60"])  # 下面会被杀掉


def check(call):
    if call < 0:
        raise OSError(ctypes.get_errno(), os.strerror(ctypes.get_errno()))
    return call


abi = check(libc.syscall(444, None, 0, 1))
print("landlock abi", abi)
ALL_FS = (1 << 15) - 1  # the file rights of ABI 1-3 plus IOCTL_DEV; no net, no scope
ruleset = check(libc.syscall(444, ctypes.byref(ctypes.c_uint64(ALL_FS)), 8, 0))


def allow(path, access):
    fd = os.open(path, os.O_PATH)
    rule = ctypes.create_string_buffer(struct.pack("=Qi", access, fd))
    check(libc.syscall(445, ruleset, 1, rule, 0))
    os.close(fd)


EXEC, WRITE, READ, READDIR, MAKE_REG = 1, 2, 4, 8, 1 << 8
for p in ("/usr/lib", "/usr/bin/python3.13"):
    allow(p, (EXEC | READ | READDIR) if os.path.isdir(p) else (EXEC | READ))
allow(allowed, WRITE | READ | READDIR | MAKE_REG)
check(libc.prctl(38, 1, 0, 0, 0))
check(libc.syscall(446, ruleset, 0))


def attempt(name, action):
    try:
        action()
        print(f"ALLOW  {name}")
    except OSError as e:
        print(f"DENY   {name} ({e.strerror})")


attempt("read key outside", lambda: open(key).read())
attempt("truncate(2) outside", lambda: os.truncate(key, 6))
attempt("stat outside", lambda: os.stat(key))
attempt("chmod outside", lambda: os.chmod(key, 0o644))
attempt("utime outside", lambda: os.utime(key, (0, 0)))
attempt("connect unix socket outside", lambda: socket.socket(socket.AF_UNIX).connect(f"{outside}/agent.sock"))
attempt("signal a process outside", lambda: os.kill(victim.pid, signal.SIGKILL))


def fork_child():
    pid = os.fork()
    if pid == 0:
        os.setsid()
        os._exit(0)
    assert os.waitpid(pid, 0)[1] == 0


attempt("fork + setsid", fork_child)

# DUMPABLE 对照：设 0 后 execv，新程序里读到的值
subprocess.run([sys.executable, "-c", 'import ctypes,os,sys;ctypes.CDLL(None).prctl(4,0,0,0,0);os.execv(sys.executable,["python3","-c","import ctypes;print(ctypes.CDLL(None).prctl(3,0,0,0,0))"])'])
```

x32 那一项单独跑（不上任何过滤器）：`python3 -c 'import ctypes;print(ctypes.CDLL(None).syscall(0x40000000+41,2,1,0))'`，返回非负数即可用。
