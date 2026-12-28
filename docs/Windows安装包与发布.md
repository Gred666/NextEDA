# Windows 安装包与发布（#259）

> 状态：打包与发布流水线已合入（#293），正式 Release 未发。最近一次预演见第 7 节。对应 [#259](https://github.com/Gred666/NextEDA/issues/259)。
> 用户 2026-12-20 原话：「你调研（文献、官方文档、成熟工程、社区反映，或者你能找到更好的方法），能实测的尽量实测，然后再决定，最后你再派俩subagent（neon high）执行」
> 事实口径：仓库现状对照 `origin/main`（`27a4f44`）；Node 26 LTS (`v26.15.1`) 与 `ngspice-47` 官方二进制包（`ngspice-47_64.7z`）及对应源码包（`ngspice-47.tar.gz`）的 URL、字节数与 SHA-256 均于 2026-12-20 实查实算；暂存与桌面端单测在本机 Windows 11 x64、Node `v24.10.0` 上实跑；因本机 C 盘仅剩 ~17.2 GB，未在本地运行重型 `electron-builder` 出包，最终 NSIS 压缩体积、冷启动耗时与干净 Windows 11 装机行为均如实标为「未验证」。

## 1. 要解决什么

### 1.1 目标

让普通 Windows 11 x64 用户无需安装 Rust、Node.js 或手动配置环境变量，下载并运行单个 NSIS 安装包即可开箱使用完整 NextEDA v2：
1. 安装包完整内置：`nexteda-host.exe`、它用来存取服务密钥的 `nexteda-cred.exe`（#595）、全部宿主同目录原生插件可执行文件（当前 `nexteda-eda-jlceda.exe`，自动兼容后续新增的原生插件 `.exe`）、官方未修改的 **Node 26 LTS** `node.exe`（保留 OpenJS Foundation Authenticode 签名）、精简暂存且通过 `nexteda-host.exe plugins` 校验的全部内置插件目录 `resources/plugins/`、汇总第三方许可证声明 `THIRD-PARTY-NOTICES.txt`；
2. 建立可重复、可审计的 GitHub Actions 发布流水线（`.github/workflows/release.yml`），支持 tag `v*` 自动发布与 `workflow_dispatch` 预演，产出 NSIS 安装包、`SHA256SUMS.txt` 与变更说明，并在干净 Windows Runner 上自动跑安装后烟雾校验。

### 1.2 对照 `origin/main`（`27a4f44`）的事实核实

| # | Issue / 既有假设 | 实际核实结果（`27a4f44`） | 依据 |
|---|---|---|---|
| 1 | `apps/desktop/electron-builder.yml` 打包现状 | 当前仅打包 `out/**`（排除 `out/main/mock-core.js`），**无 `extraResources` 配置**；已正确关闭 `runAsNode`、`enableNodeOptionsEnvironmentVariable`、`enableNodeCliInspectArguments` fuses，开启 `enableEmbeddedAsarIntegrityValidation` 与 `onlyLoadAppFromAsar`，NSIS 为 `perMachine: false`（按用户安装，免管理员权限），`publish: null` | `apps/desktop/electron-builder.yml` L1–L30 |
| 2 | 桌面端查找宿主与插件路径的逻辑是否已适配 `resources/` | **已就绪**：`locateHost()` 在 `packaged === true` 时已写死查找 `join(options.resourcesPath, "nexteda-host.exe")` 与 `join(options.resourcesPath, "plugins")`（优先于仓库路径）；无需修改 `host-locate.ts` 即可承接 `extraResources` | `apps/desktop/src/main/host-locate.ts` L22–L30 |
| 3 | 宿主拉起进程插件与查找 Node 的路径约束 | `crates/host/src/plugin_launch.rs` 绝不搜 `PATH`：裸名称入口解析为 `<host_dir>/<entry>.exe`；Node 脚本入口解析为 `NEXTEDA_NODE` 或 `<host_dir>/node.exe`；且声明 `network: "none"` 的 Node 插件（如 `review-schematic`）在 Node < 25 时直接拒绝启动。因此 `nexteda-host.exe`、`node.exe` 与所有裸名插件 `.exe` **必须全部平铺在同一个 `resources/` 目录下** | `crates/host/src/plugin_launch.rs` L63–L67、L128–L130、L198–L203 |
| 4 | **关键分工边界**：#259 正文提及「首次启动探测嘉立创专业版并给出指引」，但指派评论限定不可改 `apps/desktop/src` | 只读检查 `apps/desktop/src/` 证实：① 渲染层 `App.tsx` 与 `ProjectBar.tsx` 当前**无任何** `lceda`/`jlceda`/`plugins_list` 探测或指引 UI（`docs/桌面端.md` 将其归为 Claude Code 待做的 PR D / PR F）；② `apps/desktop/src/worker/agent-worker.ts` L44 仅在用户**打开项目目录后**才启动 `nexteda-host`，首次启动未开项目时宿主尚未运行。**结论**：本 issue 只交付打包、资源暂存、发布 CI 与装机验收脚本；首次启动探测嘉立创专业版 UI 与应用内「第三方声明」入口需由 Claude Code 在 `apps/desktop/src` 侧承接（将在 #259 评论中明确对接） | `apps/desktop/src/renderer/App.tsx` L18–L98、`apps/desktop/src/worker/agent-worker.ts` L44、`docs/桌面端.md` L14–L16 |
| 5 | GitHub Releases 现状 | `gh release list` 返回空，当前尚无任何 Release 与 `release.yml` 工作流 | 2026-12-20 `gh release list` 实查 |

## 2. 调研与本机实测

### 2.1 官方 Node 26 LTS 分发方式与校验（2026-12-20 实查）

依据 `https://nodejs.org/dist/index.json` 与 `https://nodejs.org/dist/v26.15.1/SHASUMS256.txt`：
- **最新 Active LTS（代号 Lithium，支持至 2029-04-30）**：**`v26.15.1`**（发布日期 2026-12-17）。
- **分发物对比**：

| 候选获取方式 | 官方文件 | 实测字节数（HTTP HEAD） | 官方 SHA-256（`v26.15.1`） | 结论 |
|---|---|---|---|---|
| **直接下载 `win-x64/node.exe`**（推荐） | `https://nodejs.org/dist/v26.15.1/win-x64/node.exe` | **100,523,336 B（95.87 MiB）** | `b1ace379282a421fdd144e7b4b6870bec23daba268f8919e3405b307d7c5500e` | **采用**：免解压 npm/corepack/头文件，单文件直验 SHA-256 与 OpenJS Authenticode 签名，构建更快更干净 |
| 下载 `node-v26.15.1-win-x64.zip` 再拆 `node.exe` | `https://nodejs.org/dist/v26.15.1/node-v26.15.1-win-x64.zip` | 41,382,715 B（39.47 MiB 压缩） | `d2547f11d5f9b9d227c73ae32ce7c47ea9acfdf1fe77421268909c5e0c37de1e` | 仅在需要同时附带官方 `LICENSE` 文本时备用（亦可直接随仓库锁定的 Node 26.15.1 `LICENSE` 副本或从同版本 tag 校验拉取） |

- **安全校验双保险**：暂存脚本固定版本与 SHA-256（拒绝运行时动态抓取「最新版」以防供应链漂移），下载后在 Windows 上同时校验：① SHA-256 精确匹配；② `Get-AuthenticodeSignature` 状态为 `Valid` 且签发对象含 `OpenJS Foundation`；③ `node.exe --version` 返回主版本 `>= 26` 且通过 `--permission` 联网拒绝探针。

### 2.2 插件目录「按清单精简暂存」本机实测

在仓库工作树 `plugins/` 上实测直接复制整个目录 vs 仅按 `nexteda-plugin.json` 的 `files` 清单暂存（脚本按 `crates/host/src/plugins.rs` 逐字节相同的 `SHA256(rel + "\0" + file_sha256 + "\n")` 算法复算校验）：

| 插件目录 | 插件 ID | `kind` | `entry` | 整目录体积 | 按清单暂存体积 | `files` 数 | 实测 SHA-256 校验 |
|---|---|---|---|---|---|---|---|
| `plugins/eda-jlceda` | `nexteda.eda-jlceda` | `process` | `nexteda-eda-jlceda`（裸名 `.exe`） | 426.8 KB（含 Rust 源码/测试） | **68.7 KB**（省 **84%**） | 9 | 通过 |
| `plugins/pack-jlceda-basics` | `nexteda.pack-jlceda-basics` | `pack` | 无 | 2.4 KB | **2.4 KB** | 2 | 通过 |
| `plugins/review-schematic` | `nexteda.review-schematic` | `process` | `mcp/server.mjs`（Node 脚本） | 460.3 KB | **460.3 KB**（全部 38 项均在 `files` 内，须原样保留） | 38 | 通过 |
| **合计（当前 3 个内置插件）** | — | — | 自动识别裸名 `.exe`：`nexteda-eda-jlceda.exe` | 889.5 KB | **531.4 KB** | 49 | 耗时 **135.16 ms**；篡改 1 字节负例 100% 捕获 |

**关键实测教训**：
1. 暂存脚本**绝对不能**用黑名单（例如盲目排除 `tests/`）去删减插件目录——`plugins/review-schematic/nexteda-plugin.json` 的 `files` 明确覆盖了 `tests/*.test.mjs`、`patches/*.patch` 等 38 个文件，删掉任何一项都会导致 `nexteda-host` 启动时 `contentSha256 mismatch` 拒载！正确做法是**白名单复制**（仅复制 `nexteda-plugin.json` + `manifest.files` 所列全部普通文件，拒绝符号链接与路径穿越），再直接调用打包进去的 `nexteda-host.exe plugins <staged>/plugins` 做最终权威核验。
2. 对同时容纳 **Node `.mjs` 插件**（`review-schematic`、#253 `mfg-check`、#257 `impedance-check` 等）与 **宿主同目录原生 `.exe` 插件**（`eda-jlceda`，以及后续 Track A #252/#256 若采用 Rust `.exe`）：暂存脚本扫描 `plugins/*/nexteda-plugin.json`，凡 `kind === "process"` 且 `entry` 匹配 `/^[A-Za-z0-9_-]+$/` 的，自动加入「必带宿主同目录 `.exe` 清单」，从 `target/release/<entry>.exe` 复制到 `resources/<entry>.exe`，缺一即失败终止打包，零手工漏配风险。

### 2.3 安装包体积与构建方案调研

| 组成项 | 未压缩体积（来源说明） | NSIS LZMA 压缩估算 | 依据 |
|---|---|---|---|
| Electron 45.6.1 运行时 + `app.asar`（含 4.6 MB `agent-worker.js`） | ~280–310 MB（估算，本机未装 Electron dist） | ~95–110 MB | `docs/桌面端.md` 实测 `agent-worker.js` 4.6 MB；Electron 45 x64 典型体量（**实测待 CI 出包**） |
| 官方 Node 26.15.1 `node.exe` | **95.87 MiB（实测 HTTP HEAD）** | ~25 MB（`docs/原理图审查规则包.md` §2.4 LZMA 估算） | `nodejs.org/dist/v26.15.1/win-x64/node.exe` |
| Rust Release 二进制（`nexteda-host.exe` + `nexteda-eda-jlceda.exe` + Track A 新增 `nexteda-datasheet.exe` ~3.32 MB、`nexteda-ngspice.exe` ~2–3 MB） | 约 15–22 MB（`nexteda-datasheet.exe` 实测 3.32 MB，其余待 release 编译实测；建议 Cargo release 开 `strip = "symbols"` 减重） | ~5–8 MB | #252 实测 3.32 MB，其余待 CI release 编译实测 |
| 伴随原生运行库（与最终架构对齐）：**零 `pdfium.dll`**（#252 已改为纯 Rust PDF 解析，免 C++ DLL）；#256 随包精简 `ngspice-47` 批处理运行库（仅保留 `bin/ngspice_con.exe` + 3 个运行 DLL + `lib/ngspice/*.cm` + `share/ngspice/scripts/` + `docs/COPYING`，显式排除 CC-BY-SA 手册 PDF 与 `examples/`） | `pdfium.dll` **0 B（已取消）**；`ngspice-47_64.7z` 官方压缩包实测 **13,814,879 B**，精简展开约 19.23 MB；对应源码 `ngspice-47.tar.gz` 实测 **13,105,136 B**（随同 Release 单独上传，不进安装包） | `ngspice-47` ~6 MB | 2026-12-20 SourceForge 实测 SHA-256 锁定 |
| 精简暂存的 `resources/plugins/`（含 #254/#253/#257 纯包与零依赖 Node `.mjs` 插件） | **0.53 MB**（当前 3 插件实测；含 #254/#253/#257 预计 < 1.5 MB） | < 0.4 MB | 2.2 节实测 |
| **预期 NSIS 单文件安装包总计** | ~395–450 MB 安装后占用（零 `pdfium.dll`，含精简 `ngspice-47`） | **约 125–150 MB（估算，未验证）** | 实测精确体积将在首次 CI `release.yml` 预演后回填 `docs/验收表.md` |

关于安装器技术选型：仓库 `apps/desktop/electron-builder.yml` 与 `package.json` 已选定 `electron-builder` 26.18.0 + NSIS（`perMachine: false`，用户级静默/向导安装，见决策 D25/D26），成熟度高且无需引入 WiX/MSI 工具链，**沿用现有 NSIS 方案**，仅补齐 `extraResources`、压缩级别（`compression: maximum`）与自定义卸载/安装体验选项。

## 3. 方案设计

### 3.1 安装目录最终布局（与 `host-locate.ts`、`plugin_launch.rs` 100% 对齐）

```text
%LOCALAPPDATA%\Programs\nexteda\
├── NextEDA.exe
├── resources/
│   ├── app.asar                       # Electron Main / Preload / Renderer / Agent Worker
│   ├── nexteda-host.exe               # Rust 工程宿主（--release）
│   ├── nexteda-cred.exe               # 存取服务密钥（#595），只由同目录的宿主启动
│   ├── node.exe                       # 官方 Node 26 LTS（保留 OpenJS 签名，SHA-256 钉死）
│   ├── nexteda-eda-jlceda.exe         # 嘉立创 CLI 适配器（自动按 manifest bare entry 收集）
│   ├── nexteda-datasheet.exe          # #252 手册参数抽取插件（纯 Rust，零 pdfium.dll，合入后自动收集）
│   ├── nexteda-ngspice.exe            # #256 ngspice 仿真插件（Rust，合入后自动按 manifest bare entry 收集）
│   ├── ngspice/                       # 精简 ngspice-47 批处理运行库（含 docs/COPYING，无手册 PDF 与 examples）
│   ├── THIRD-PARTY-NOTICES.txt        # 汇总 NextEDA / Node / Electron / ngspice-47（含对应源码包指引）/ 全部暂存插件声明 / 打进应用的 npm 包与编进可执行文件的 Rust crate
│   └── plugins/
│       ├── eda-jlceda/                # 仅 nexteda-plugin.json + templates/v1/* (68.7 KB)
│       ├── pack-jlceda-basics/        # 仅 nexteda-plugin.json + files (2.4 KB)
│       ├── review-schematic/          # nexteda-plugin.json + 全部 38 项 files (460.3 KB)
│       └── <mfg-check / impedance-check / ...>/
└── Uninstall NextEDA.exe
```

### 3.2 资源暂存与核验脚本（`apps/desktop/scripts/stage-resources.mjs`）

单一可测试 Node 脚本，输入 `--target-dir <cargo-release-dir> --out <apps/desktop/.stage/resources> [--node-cache <dir>]`：
1. **锁定 Node 26 LTS**：读取 `apps/desktop/scripts/node-runtime.json`（固定 `{ version: "v26.15.1", url, sha256, minMajor: 26 }`），下载/命中缓存后强制核对 SHA-256、Windows `Get-AuthenticodeSignature`（OpenJS Foundation）以及 `node.exe --permission -e "require('net').connect(9,'127.0.0.1')"` 必报 `ERR_ACCESS_DENIED`；
2. **复制宿主二进制**：复制 `nexteda-host.exe` 和 `nexteda-cred.exe`，并校验非空且 `--version` 退出码为 0；
3. **白名单暂存插件 + 自动发现原生插件 `.exe`**：遍历仓库根 `plugins/*`，只复制 `nexteda-plugin.json` 与 `manifest.files` 声明的普通文件（拒绝符号链接与 `..`），自动识别全部裸名 `entry` 并从 `target/release/<entry>.exe` 复制到暂存根与 `nexteda-host.exe` 同目录；
4. **宿主权威验签**：直接执行 `<staged>/nexteda-host.exe plugins <staged>/plugins`，断言退出码为 0 且输出包含所有预期插件 ID；
5. **生成 `THIRD-PARTY-NOTICES.txt`**：汇总各插件的 `LICENSE`、`NOTICE`、Node.js MIT 许可与 Electron/Chromium 声明入口（满足 `docs/原理图审查规则包.md` §3.6 要求）。另由 `scripts/third-party.mjs` 列出打进 `app.asar` 的 npm 包（`apps/desktop/src` 运行时导入的包、它导入的工作区包的依赖，以及这些包的依赖，按 pnpm 实际装的版本）和编进 `nexteda-host`、`nexteda-cred` 与各裸名插件可执行文件的 Rust crate（`cargo metadata --filter-platform x86_64-pc-windows-msvc`，只算普通依赖；过程宏 crate 是普通依赖，生成的代码编进了程序，连同它的依赖一起列），每个包一行（名称、版本、许可），相同的许可原文只印一次。任何一个包既没写许可、也没带许可文件，暂存直接失败；`--skip-third-party` 只给开发时用，生成的声明会写明「NOT LISTED，不能发布」。

### 3.3 `apps/desktop/electron-builder.yml` 与 `package.json` 改动范围

严格遵守边界，**不修改 `apps/desktop/src/` 任何文件**，仅修改打包配置与脚本：
- `apps/desktop/electron-builder.yml` 新增：
  ```yaml
  compression: maximum
  extraResources:
    - from: .stage/resources
      to: .
  ```
- `apps/desktop/package.json` 新增脚本：
  - `"stage:win"`: `"node scripts/stage-resources.mjs --target-dir ../../target/release --out .stage/resources"`
  - `"dist:win"`: `"pnpm run stage:win && electron-vite build && electron-builder --win nsis --x64 --publish never"`
  - `"verify:stage"`: `"node --test scripts/stage-resources.test.mjs"`
- 补充 `.gitignore` 忽略 `apps/desktop/.stage/`（遵循 `.gitignore` 只增不删规则）。

### 3.4 发布工作流（`.github/workflows/release.yml`）

触发条件：推送语义化标签 `v*`（如 `v0.1.0`）正式发布，或手动 `workflow_dispatch`（带 `dry_run: true` 默认开关，用于 PR 合入后先预演验证安装包而不发正式 Release）：

| 阶段 | 执行动作（`runs-on: windows-latest`） | 门禁 / 产物 |
|---|---|---|
| 1. 工具链与全量编译 | `cargo build --release --locked --workspace`（编译 `nexteda-host`、`nexteda-eda-jlceda` 及工作区所有新增 Rust 插件） | 编译成功 |
| 2. 暂存与供应链核验 | `pnpm -C apps/desktop run stage:win`（含 Node 26 SHA-256 + OpenJS 签名 + `--permission` 断网实测 + `nexteda-host.exe plugins` 全量校验） | 任一校验失败直接中断发布 |
| 3. 桌面构建与打 NSIS 包 | `pnpm -C apps/desktop build` → `electron-builder --win nsis --x64 --publish never` | `NextEDA Setup <ver>.exe` |
| 4. 干净环境安装后烟雾校验 | 在同一干净 Windows Runner 上静默安装（`/S`）到临时目录 → 检查 `resources/` 全部文件存在 → 用安装目录内的 `nexteda-host.exe mcp --project <tmp> --plugins <inst>/resources/plugins` 发起真实 stdio MCP `initialize` + `plugins_list`，断言所有 Node 插件（`review-schematic` 等）的 `process.state == "running"` 且无 `warning`、`eda-jlceda` 的 `process.state == "running"` → 卸载并确认清理干净 | **硬门禁**：任一内置插件非 `running` 则阻断发布 |
| 5. 校验和与 GitHub Release | 生成 `SHA256SUMS.txt`；仅在 `refs/tags/v*` 时通过 `softprops/action-gh-release`（或 `gh release create`）自动发布 Release（附安装包、`SHA256SUMS.txt`、自动生成的变更说明与未签名 SmartScreen 提示） | Release 资产上传；`workflow_dispatch` 仅上传 Actions Artifact |

### 3.5 与 Claude Code（`apps/desktop/src`）的协同需求

已在 #259 评论中向 Claude Code 说明两项属于 `apps/desktop/src` 的配套 UI 需求（不影响安装包打包本身，但属于 #259 完整用户体验）：
1. **首次启动探测嘉立创专业版并给出指引**：当前 `agent-worker.ts` 仅在打开项目后才连接 `nexteda-host`，建议 Claude Code 在桌面端设置/欢迎区增加嘉立创专业版探测状态与安装指引（提示半离线模式与支持版本）；
2. **第三方开源声明入口**：在桌面端「关于 / 设置」弹窗中增加读取 `resources/THIRD-PARTY-NOTICES.txt` 的只读入口（对应 `docs/原理图审查规则包.md` §3.6）。

### 3.6 PR 拆分（严控单 PR ≤ 400 行）

| 步 | PR 内容 | 估算增量 | 依赖 |
|---|---|---|---|
| 1 | `apps/desktop/scripts/node-runtime.json`、`stage-resources.mjs`、`stage-resources.test.mjs`（含篡改/缺 exe/签名失败/路径穿越负例测试与变异对照）+ 接入 `ci-desktop.yml` | ~320 行 | 无 |
| 2 | `apps/desktop/electron-builder.yml`（`extraResources`、`compression`）、`package.json` 脚本、`.gitignore` 增 `.stage/`、`scripts/verify-installed.mjs`（干净安装后 `plugins_list` 烟雾验收脚本） | ~180 行 | 第 1 步 |
| 3 | `.github/workflows/release.yml`（`v*` + `workflow_dispatch` 预演 + 安装烟雾门禁 + `SHA256SUMS.txt` + GitHub Release）+ 预演实测后回填 `docs/VERIFICATION.md` 与 `docs/验收表.md` | ~220 行 | 第 2 步 |

## 4. 验收标准

- [ ] `stage-resources.test.mjs` 离线单测在 Windows CI 全绿，覆盖：白名单复制剥离非清单文件、裸名 `.exe` 自动发现与缺件拒绝、1 字节篡改被 `contentSha256` 捕获、路径穿越与符号链接拒绝、Node SHA-256 不匹配拒绝，并完成变异对照。
- [x] `release.yml` 的 `workflow_dispatch` 预演在干净 `windows-latest` Runner 全绿：静默安装 → `nexteda-host.exe mcp` 调 `plugins_list` 确认全部内置 `process` 插件 `running`（Node 26 无断网告警）→ 卸载成功。
- [ ] 在干净 Windows 11 真机/VM 上完成人工安装实测：安装 → 填入 API Key → 打开项目文件夹 → 确认 `plugins_list` 全 `running` 并截图留证 → 跑通演示路径；将实测安装包体积、安装后体积、冷启动耗时写入 `docs/验收表.md`。
- [ ] 正式打 tag 触发 GitHub Release，产出 `NextEDA-Setup-<ver>-x64.exe`、`SHA256SUMS.txt` 与完整变更说明。
- [ ] 本机测试打包后及时清理 `dist/`、`.stage/` 与临时目录，不留大体积构建残留。

## 5. 锁定决策

> 决策授权：用户 2026-12-20 原话：「你调研（文献、官方文档、成熟工程、社区反映，或者你能找到更好的方法），能实测的尽量实测，然后再决定，最后你再派俩subagent（neon high）执行」

| # | 取舍项 | 最终决定 | 备选方案 | 关键依据 |
|---|---|---|---|---|
| 1 | Node 26 LTS 获取策略 | **采用：直接下载官方 `win-x64/node.exe`（`v26.15.1`，`100,523,336 B`，SHA-256 + OpenJS 签名 + `--permission` 断网探针三验）** | 下载整包 `.zip` 解压后只取 `node.exe` | 直下免解压 npm/corepack 省 CI 时间且保留官方 OpenJS Authenticode 签名，确保运行时 Node 26 强制拦截 `network: "none"` 插件联网 |
| 2 | 伴随原生运行库与开源合规 | **采用：零 `pdfium.dll` + 精简 `ngspice-47` 批处理运行库（保留 `docs/COPYING`、排除 CC-BY-SA 手册 PDF 与 `examples/`）+ 同 GitHub Release 同步上传官方 `ngspice-47.tar.gz` 对应源码包并写入 `SHA256SUMS.txt`** | 随包附带 `pdfium.dll` 或仅给上游源码链接而不随 Release 提供对应源码包 | 零 `pdfium.dll` 简化供应链与减小体积；同 Release 上传对应源码包满足 GPLv2 §3(a) / LGPLv2.1 §4 同地分发要求 |
| 3 | 代码签名与 SmartScreen（延续决策 D26） | **采用：首版暂不购置 EV 代码签名证书**，在 Release 说明明确提示 SmartScreen 首次运行指引与 `SHA256SUMS.txt` 核验命令 | 接入 Azure Trusted Signing / SignPath | 首版为赛事交付（12-31 前），不阻塞发布；后续可无缝在 `release.yml` 补签 |
| 4 | 「首次启动探测嘉立创专业版并给出指引」归属 | **采用：由 Claude Code 在 `apps/desktop/src` 侧补齐 UI**；#293 严格不修改 `apps/desktop/src/`，聚焦打包、暂存、合规、发布流水线与安装后 `plugins_list` 验收 | 越界修改 `apps/desktop/src` | 严格遵守分工边界，避免与 Claude Code 的桌面端分支冲突 |

## 6. 实现记录

- **锁定运行时元数据（2026-12-20 实查实算）**：
  - `apps/desktop/scripts/node-runtime.json`：锁定官方 Node `v26.15.1`（`https://nodejs.org/dist/v26.15.1/win-x64/node.exe`，`100,523,336 B`，SHA-256 `b1ace379282a421fdd144e7b4b6870bec23daba268f8919e3405b307d7c5500e`，`minMajor: 26`）。
  - `apps/desktop/scripts/ngspice-runtime.json`：锁定官方 SourceForge `ngspice-47_64.7z`（`13,814,879 B`，SHA-256 `59225971bd68cdd1199443649aa4615a9e6d684933f205ab49006a3942518f5a`）与对应源码包 `ngspice-47.tar.gz`（`13,105,136 B`，SHA-256 `894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f`）及最小批处理白名单规则。
- **暂存与安装后验收脚本（零第三方依赖纯 ESM）**：
  - `apps/desktop/scripts/stage-resources.mjs`：流式 256 KiB 分块 SHA-256 校验 Node 26（避免 100 MiB 整文件入堆、缓存命中仅哈希一次）+ Windows `Get-AuthenticodeSignature -LiteralPath` 验签 + `--permission` 断网探针；校验 `nexteda-host.exe` 非空及 `--version`；校验安全 `outDir` 避免误删源/根路径；按 `nexteda-plugin.json` 白名单复制 `files` 并双次核验 `contentSha256`（拒绝符号链接/Junction 与 `..` 穿越、拒绝重复插件 ID 与工具命名空间 slug 冲突、拒绝 `wasm`）；自动发现并复制所有非空裸名 `process` 插件 `.exe`；支持 `--with-ngspice` 精简暂存 `ngspice-47`（必留规范化 `docs/COPYING`，强制排除 `*.pdf` / `examples/` / GUI `ngspice.exe`）；以 `<out>/nexteda-host.exe plugins <out>/plugins` 精确逐行 ID 集合匹配作为硬门禁；生成 `THIRD-PARTY-NOTICES.txt`（含插件 `LICENSE` 路径与 `ngspice-47` 上游源码 URL）。
  - `apps/desktop/scripts/verify-installed.mjs`：校验安装目录必选文件非空与目录类型；读取 `resources/plugins/` 预期内置清单；拉起 `resources/nexteda-host.exe mcp` 在临时工程上调用 `plugins_list`（每步 MCP 请求受剩余超时硬限制，防挂死）并等待启动收敛，断言所有预期内置插件均已上报且每个 `process` 插件均为 `state === "running"`、无告警（`warning == null`）；关闭时等待子进程彻底退出并对临时目录清理重试。
  - `apps/desktop/scripts/stage-resources.test.mjs`（13 项）与 `apps/desktop/scripts/verify-installed.test.mjs`（5 项）：共 **18 项**离线正负测试，覆盖白名单剥离、裸名 `.exe` 自动发现与缺件/空文件拒绝、1 字节篡改拦截、Node SHA-256 拒绝、路径穿越与真实 Windows Junction / POSIX 符号链接拒绝、安全 `outDir` 守卫、重复 ID / slug 冲突、精简 `ngspice-47` 过滤（含小写 `docs/copying` 规范化、嵌套 `.pdf` 排除与缺 `COPYING` 拒绝）、精确宿主输出解析、多块流式 SHA-256、以及假 MCP stdio 宿主驱动的 `starting -> running` 收敛、`failed` / `warning` / 缺失插件 / 挂死超时 / 早退 stderr 诊断。
- **打包配置与 CI/Release 流水线**：
  - `apps/desktop/electron-builder.yml` 增加 `compression: maximum` 与 `extraResources: [{ from: .stage/resources, to: . }]`；`apps/desktop/package.json` 增加 `stage:win`、`dist:win`、`verify:stage`（同时跑 `stage-resources.test.mjs` 与 `verify-installed.test.mjs`）；`apps/desktop/biome.json` 与 `.gitignore` 忽略 `.stage/`；`.github/workflows/ci-desktop.yml` 接入 `pnpm run verify:stage`。
  - `.github/workflows/release.yml` 支持 `v*` 标签正式发布与 `workflow_dispatch`（默认 `dry_run: true`）预演：全局 `pwsh` 步开启 `$PSNativeCommandUseErrorActionPreference = $true`；编译工作区 release → 带重试拉取并校验 `ngspice-47` 双包 → `stage:win --with-ngspice` → 打 NSIS 包 → 静默安装 `/S /D=$instDir`（单参数未加引号遵循 NSIS §3.2.1）+ `verify-installed.mjs --expect-ngspice` 硬门禁 + 同步静默卸载 `/S _?=$instDir`（遵循 NSIS §3.2.2 消除 `Start-Sleep` 竞态并校验 `NextEDA.exe` 与 `resources/` 均清理干净）→ 生成覆盖 NSIS 安装包与 `ngspice-47.tar.gz` 的 `SHA256SUMS.txt` → 仅在 `v*` 标签推送（或 tag 上显式 `dry_run: false`）时加 `--verify-tag` 发 GitHub Release（同 Release 上传安装包、`SHA256SUMS.txt` 与 `ngspice-47.tar.gz`，附 D26 SmartScreen 提示）。
- **本机验证结果（Windows 11 x64，Node `v24.10.0`，未触碰 `apps/desktop/src/`）**：
  - `pnpm -C apps/desktop lint`：78 文件 0 错误。
  - `pnpm -C apps/desktop typecheck`：0 错误。
  - `pnpm -C apps/desktop test`：14 文件 **112/112 通过**。
  - `pnpm -C apps/desktop run verify:stage`：**18/18 通过**（含 `stage-resources.test.mjs` 13 项 + `verify-installed.test.mjs` 5 项）。
  - **Verifier 五轮打磨与变异对照**：详见 [docs/REVIEWS/2026-12-20-windows-installer.md](REVIEWS/2026-12-20-windows-installer.md)（首轮 6 项 + 打磨新增 8 项，共 14 项变异对照全部击杀；100 MiB `sha256File` 实测流式优化峰值 RSS 增量由 +96.08 MiB 降至 +1.04 MiB、中位耗时由 95.00 ms 降至 79.69 ms）。

### 审查时改的（claude-code，2026-12-20）

审查时在 PR 分支上临时加了一条 push 触发，让 `release.yml` 在 `windows-latest` 上真跑预演（合并前已删掉）。前三次失败，每次修一处：

- 第 1 次：`pnpm -C apps/desktop run stage:win -- --node-cache …` 里的 `--` 被 pnpm 原样传给脚本，`parseCliArgs` 把它当未知参数拒掉。去掉 `--`。
- 第 2 次：`node.exe` 验签报 `status=unknown`。工作流的 `pwsh` 7 把自己的 `PSModulePath` 传给子进程，Windows PowerShell 5.1 按它加载不了 `Microsoft.PowerShell.Security`，`Get-AuthenticodeSignature` 根本没跑。新增 `authenticodeEnv()`，给子进程去掉 `PSModulePath`（大小写不论），出错时带上子进程 stderr；单测 1 项。
- 第 3 次：`--permission` 断网探针在官方 Node 26 上打印 `ALLOWED`。Node 25+ 拒绝联网是在 socket 的 `error` 事件里报 `ERR_ACCESS_DENIED`，不是同步抛出，原探针 `connect()` 后立刻打印。改成等 `connect` 或 `error` 的结果（`NET_PROBE_SCRIPT`）；单测 1 项（Node 25+ 上另断言 `--permission` 下得到 `ERR_ACCESS_DENIED`）。
- 第 4 次（run `50659657414`）全绿：Rust release 编译、`ngspice-47` 双包校验、暂存（Node 26 SHA-256 + OpenJS 签名 + 断网探针）、NSIS 出包、静默安装后 `verify-installed` 见 7 个插件、4 个进程插件 `running` 且无告警、静默卸载后 `NextEDA.exe` 与 `resources/` 都已清掉、`SHA256SUMS.txt` 生成（安装包 `NextEDA Setup 0.1.0.exe` SHA-256 `2361bba6…`）。

## 7. 预演实测与未验证

2026-12-24 21:44（UTC）在 `windows-latest` 上跑 `release.yml` 预演（run `51672372784`，全绿；代码是当时的 `main` 加本次计时步骤，不含 UT61E+ 插件 #502）：

| 量 | 实测 |
|---|---|
| 安装包 `NextEDA Setup 0.1.0.exe` | 169,994,587 B（162.1 MiB），SHA-256 `bdba2065…` |
| 安装后目录 | 552,460,162 B（526.9 MiB） |
| `nexteda-host.exe --version` | 76 ms |
| 宿主 `initialize` / 全部进程插件启动完 | 72 ms / 424 ms |
| `NextEDA.exe` 从启动到出现窗口（连续 3 次） | 1240、241、804 ms |
| 静默安装后 `plugins_list` | 14 个插件；9 个进程插件全部 `running`、无告警 |
| 静默卸载 | `NextEDA.exe` 和 `resources/` 都已清掉 |

窗口时间量的是进程第一个窗口句柄出现，不代表界面已经画完；第 1 次是装完首次启动，CI 机器不等于用户的冷启动，三次之间波动大。

- **安装包体积与启动耗时已在 CI 上量过**（见下表）；干净 Windows 11 真机上的人工安装还没做，真机冷启动耗时没有量。
- **干净 Windows 11 真机上的杀毒软件与 Windows SmartScreen 反应**：未签名 `NextEDA Setup.exe` 与内置已签名 `node.exe`、未签名 `nexteda-host.exe` 组合的 Defender/SmartScreen 实际弹窗行为未验证。
- **ARM64 Windows 安装包**：本阶段仅覆盖 `x64`（与 `apps/desktop/electron-builder.yml` 现有 `arch: [x64]` 一致），`arm64` 未验证。

## 8. v0.1.0 发布说明草稿（未发布）

正式 Release 要用户点头才发。下面只写测过的；发之前按当时的 `main` 重跑一次预演，对一遍这一节。

> **NextEDA 0.1.0（预览版，Windows x64）**
>
> 能做什么：打开一个项目文件夹（默认只读，信任后才可写）；用自己的模型密钥和助手对话；经嘉立创专业版读原理图和 PCB、在工作副本上改、看过差异后转正；原理图离线审查、手册参数抽取、制造文件对账、4 层板阻抗检查、ngspice 仿真、上电清单与实测比对。
>
> 不能保证什么：真实云端模型的对话和端到端出板还没有实测；仪器插件（SCPI、UT61E+）只在模拟仪器上测过，**真机未验证**；嘉立创只在 Windows 国内版 4.1.123、4.1.128 上测过；不支持 ARM64、macOS、Linux 安装包。
>
> 怎么装：下载 `NextEDA Setup 0.1.0.exe` 和 `SHA256SUMS.txt`；在 PowerShell 里运行 `Get-FileHash -Algorithm SHA256 "NextEDA Setup 0.1.0.exe"`，和 `SHA256SUMS.txt` 里的值对上再运行。安装包没有代码签名，Windows 可能提示“Windows 已保护你的电脑”，点“更多信息”再点“仍要运行”。这一步的实际弹窗没有在干净机器上看过。安装到当前用户目录，不需要管理员权限。
>
> 随包带 Node 26 和 ngspice-47；ngspice 的对应源码 `ngspice-47.tar.gz` 和安装包一起提供。

## 9. 干净 Windows 11 上照着做的安装检查

每一步截一张图，哪一步和预期不一样就记下看到了什么。

1. 从预演的 Actions 运行里下载 `nexteda-windows-x64-installer`，解开。
2. 按第 8 节核对哈希，运行安装包。记下有没有 SmartScreen 或杀毒软件提示。
3. 启动 NextEDA。预期出现首页和「开始之前」指引。
4. 右上角齿轮「模型与密钥」里填自己的 API 密钥（不要截到密钥）。
5. 打开一个新建的空文件夹。预期默认只读。
6. 在项目菜单里看插件状态。预期内置插件都在，进程插件都是运行中。
7. 装了嘉立创专业版的话，看指引有没有认出它和版本。
8. 发一句“列出可用的插件”。预期有回答；这是第一次用真实模型，回答不对也照实记下。
9. 在“应用和功能”里卸载。预期安装目录里不再有 `NextEDA.exe`。

## 10. 待办

- 助手命令护栏（#499，未合入）会加 `--read-only <dir>`。宿主和内置插件放在 `resources/` 后，桌面端要把这个目录传给宿主，否则助手的命令能改自带插件和宿主程序。

## 11. 瘦身零内置模式与离线 `seed-cache/`（2026-12-28，#579）

依据用户 2026-12-28 决策（「不应该内置插件随安装包分发，大家都应该平等，但应该有一个背书机制，比如 [NextEDA 官方]、[嘉立创官方]」），`apps/desktop/scripts/stage-resources.mjs` 新增两项能力（完整单测见 `stage-resources.test.mjs`）：

1. **瘦身零内置模式（`--lean` / `pnpm -C apps/desktop run stage:win:lean`）**：仅暂存 `nexteda-host.exe`、`nexteda-cred.exe`、Node 26 运行时与 `THIRD-PARTY-NOTICES.txt`，**不打入任何 `resources/plugins/`**；所有官方与社区插件平等按需从零服务器签名静态市场（模板随 `#581` 落 `registry/`）安装到用户数据目录 `plugins/store/`。
2. **可选离线首装缓存（`--lean --with-seed-cache --seed-cache-dir <dir>`）**：需要离线开箱体验的发行版可携带只读 `resources/seed-cache/`（白名单复制 `marketplace.json`、可选 `trust-roots.json` 及经 `archiveSha256` 校验的 `.zip` 归档，拒绝符号链接与远端 URL）；首次启动经 `nexteda-host plugin seed` 导入为普通用户插件后同样支持禁用、卸载且不复活（`seeded_ids` 记账，见 PR #583）。
3. **多语言插件暂存兼容**：保留旧版非 `--lean` 模式以兼容现有 `release.yml` 预演，同时放开对 Python（`.py` + `externalBinary: ["python"]`）和纯计算 WASI WASM（`kind: "wasm"` + `.wasm` + 权限全 `none`）插件的暂存校验。
4. **未验证**：`--lean` 模式跑完整 `electron-builder` NSIS 打包后的精确安装体积待首次 `release.yml` 预演回填。
