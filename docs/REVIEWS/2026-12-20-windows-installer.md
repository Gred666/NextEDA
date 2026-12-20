# Verifier 打磨记录：Windows 安装包与发布（PR #293 / #259）

- **日期**：2026-12-20
- **模式**：打磨（五轮深查：`整体 -> 代码 -> 体验 -> 性能 -> 回归`）
- **范围**：PR #293（分支 `antigravity/259-windows-installer`，审前基线提交 `add1fd3`），覆盖 `apps/desktop/scripts/*`、`apps/desktop/electron-builder.yml`、`apps/desktop/package.json`、`apps/desktop/biome.json`、`.github/workflows/ci-desktop.yml`、`.github/workflows/release.yml`、`.gitignore`、`docs/Windows安装包与发布.md`、`docs/VERIFICATION.md`、`docs/验收表.md`。严格不触碰 `apps/desktop/src/` 与任何治理文件。
- **Verifier**：Antigravity / `gemini-neon-high`

---

## 结论

**通过本机全部离线与静态验证（共修复 14 项：正确性/安全 10 项、体验 2 项、性能 2 项；新增 `verify-installed.test.mjs` 与 11 条高价值单测，8 项新增变异对照全部击杀，最近一整轮回归无新发现）。**
完整 NSIS 出包体积、干净 `windows-latest` / Windows 11 静默装机与 SmartScreen 行为因本机 C 盘空间限制禁止本地重型 `electron-builder` 出包，按实标为「未验证」，留待合并后首次 `release.yml` `workflow_dispatch` 预演与干净机走查补录。

---

## 五轮审查过程与发现

### 第一轮（整体架构、契约对齐与合规）

**看了什么**：逐项核对 `apps/desktop/electron-builder.yml`、`apps/desktop/scripts/*`、`.github/workflows/release.yml` 与上下游实现 `apps/desktop/src/main/host-locate.ts`、`crates/host/src/plugin_launch.rs`、`crates/host/src/plugins.rs`、`crates/host/src/main.rs`、`crates/host/src/mcp.rs`、`crates/host/src/plugin_proxy.rs`，以及 GPLv2 §3(a) / LGPLv2.1 §4 合规条款与分工边界。

- **架构与布局核实通过**：`extraResources`（`.stage/resources -> .`）将 `nexteda-host.exe`、`node.exe`、全部裸名插件 `.exe` 平铺至 `<installDir>/resources/`，插件置于 `<installDir>/resources/plugins/`，与 `host-locate.ts`（L22–L30）及 `plugin_launch.rs`（L63–L67、L128–L130、L198–L203）100% 对齐；零 `pdfium.dll`；`ngspice-47` 精简保留 `docs/COPYING` 并排除 CC-BY-SA 手册 PDF，同 Release 同步上传 `ngspice-47.tar.gz` 对应源码包。未触碰 `apps/desktop/src/` 或治理文件。
- **确认并修复 4 项整体/契约问题**：
  1. **【正确性 / 竞态】NSIS 静默安装 `/D=` 传参形式与静默卸载缺少 `_?=` 同步等待**（`.github/workflows/release.yml:104,111-121`）
     - **触发**：NSIS 卸载程序默认会将自身复制到 `%TEMP%` 启动子进程后立刻退出，原 `Start-Process ... -ArgumentList @("/S") -Wait` 会在实际删文件前提前返回，`Start-Sleep -Seconds 3` 在慢 Runner 上是竞态；且 `$uninstaller` 缺失时 `finally` 静默跳过卸载。安装侧按 NSIS §3.2.1 规范 `/D=` 须为最后且无引号参数。
     - **修法**：安装改为单参数字符串 `"/S /D=$instDir"`；卸载按 NSIS §3.2.2 改为 `"/S _?=$instDir"` 禁用临时自拷贝使 `-Wait` 真实同步等待完成，显式断言 `$uninstallerFound`、`NextEDA.exe` 与 `resources/` 均已删除后再清理残留空目录 `$instDir`。
  2. **【正确性】`release.yml` 原生命令错误传播、重试与 Release 发布安全边界**（`.github/workflows/release.yml:34-176`）
     - **触发**：`pwsh` 步骤缺少 `$PSNativeCommandUseErrorActionPreference = $true`（`curl.exe`、`node`、`pnpm` 失败可能继续往下跑）；SourceForge 拉包无 `--retry` 易受偶发 503 影响；`Prepare release bundle` 未判 `$installer` 为空且未先清理 `$out`；`gh release create` 缺少 `--verify-tag` 且触发表达式 `inputs.dry_run != true` 可读性弱。
     - **修法**：所有 `pwsh` 步骤开启 `$PSNativeCommandUseErrorActionPreference = $true`；`curl.exe` 增加 `--retry 3 --retry-delay 5` 并检查 `$LASTEXITCODE`；`$out` 先清后建、`Get-ChildItem -File | Sort-Object Name`、`$assets = @(...)`；发布条件改为 `startsWith(github.ref, 'refs/tags/v') && (github.event_name == 'push' || inputs.dry_run == false)` 并补 `--verify-tag`（本机实测 `gh release create` 接受 `--notes-file` 与 `--generate-notes` 联用，全部 7 个 `pwsh` 块通过 PowerShell AST 解析）。
  3. **【契约对齐】暂存阶段缺少与 `crates/host/src/plugins.rs` / `plugin_launch.rs` 对等的插件清单校验与精确宿主输出匹配**（`apps/desktop/scripts/stage-resources.mjs:284-421`）
     - **触发**：① `check.stdout.includes(p.id)` 存在子串误判（`nexteda.foo` 会误命中 `nexteda.foo-bar`）；② 未校验重复 `manifest.id`、工具命名空间 slug 冲突（`nexteda.eda.jlceda` vs `nexteda.eda-jlceda`）、保留的 `kind === "wasm"`、重复裸名 `.exe`、0 字节空二进制、Node 脚本入口未入 `files` 或缺 `externalBinary: ["node"]`。
     - **修法**：实现与 `plugins.rs` 逐规则一致的 `pluginToolSlug`、重复 ID / slug / `wasm` / Node 进程插件入口检查、`requireNonEmpty` 二进制非空校验，以及按 `\t` 首列解析精确 ID 集合的 `parseHostPluginsOutput`。
  4. **【测试覆盖缺口】`verify-installed.mjs` 完全无单测，且 `verify:stage` 未纳管**（`apps/desktop/package.json:15`）
     - **修法**：新建 `apps/desktop/scripts/verify-installed.test.mjs`（基于真实 Node 子进程模拟 MCP stdio 宿主，覆盖 5 组核心路径），并在 `apps/desktop/package.json` 的 `verify:stage` 中同时运行 `scripts/stage-resources.test.mjs` 与 `scripts/verify-installed.test.mjs`。

---

### 第二轮（代码正确性、边界条件与安全）

**看了什么**：逐行审查 `stage-resources.mjs`、`verify-installed.mjs`、`stage-resources.test.mjs` 的命令行解析、路径与符号链接防护、下载原子性、Authenticode 验签、子进程生命周期与超时处理。

- **确认并修复 6 项代码与安全缺陷**：
  5. **【安全】`stageResources` 无保护直接 `fs.rmSync(outDir, { recursive: true, force: true })`**（`apps/desktop/scripts/stage-resources.mjs:280`）
     - **触发**：误传 `--out .`、盘符根路径、或与 `repoRoot`/`targetDir`/`pluginsDir`/`ngspiceDir`/`nodeCache` 重叠或为其祖先路径时，会直接抹除仓库或源目录。
     - **修法**：新增 `assertSafeOutDir`，在 `rmSync` 前拒绝文件系统根路径以及与任意受保护目录相等或为其祖先的 `outDir`（Windows 大小写不敏感规范化比对）。
  6. **【正确性】`parseCliArgs` 与 `verify-installed.mjs` 的 `parseArgs` 缺少参数值校验**（`stage-resources.mjs:442-461`、`verify-installed.mjs:12-26`）
     - **触发**：传入 `--target-dir --out foo` 或尾部漏值 `--node-cache` 时会静默吞掉下一个开关或静默赋 `undefined`。
     - **修法**：两处统一加 `requireArgValue`（拒绝缺失值、空串或紧跟已知开关）并导出供单测回归。
  7. **【安全 / 稳定性】`verifyWindowsAuthenticode` 通配符路径缺陷、`spawnSync` 缺超时与断网探针潜在阻塞**（`stage-resources.mjs:100-171`）
     - **触发**：`Get-AuthenticodeSignature -FilePath` 会把路径里的 `[` / `]` 当作 PowerShell 通配符（本机 Windows PowerShell 5.1 实测确认支持 `-LiteralPath`）；各 `spawnSync` 调用缺 `timeout` 且未读 `res.error?.message`；`--permission` 断网探针若在旧版 Node 上未同步抛错，未销毁 TCP socket 可能拖慢退出。
     - **修法**：改用 `-LiteralPath`；统一加 `timeout: 30_000` 并透出 `res.error?.message`；断网探针在连接未抛错时立即 `s.on('error', () => {}); s.destroy();`。
  8. **【安全 / 正确性】`downloadFile` 失败残留临时文件、缓存符号链接未拦截、`stageNgspiceMinimal` 小写 `docs/copying` 误拒**（`stage-resources.mjs:88-98,173-224,300-314`）
     - **触发**：`downloadFile` 异常时 `.tmp-*` 未清理；`cachedFile` 若为符号链接未用 `lstatSync` 拒绝；`stageNgspiceMinimal` 用不区分大小写正则匹配 `^(docs/)?COPYING$` 却对 `staged.includes("docs/COPYING")` 做大小写敏感断言，遇到 `docs/copying` 会误失败，且同时存在根 `COPYING` 与 `docs/COPYING` 时 `staged` 重复计数。
     - **修法**：`downloadFile` 改流式写入并在 `catch` 清理 `tmpPath`；缓存路径经 `lstatOrNull` 拒绝符号链接；`stageNgspiceMinimal` 将 `/^(?:docs\/)?COPYING$/i` 统一规范到 `"docs/COPYING"` 并用 `Set` 去重。
  9. **【正确性 / 死代码】`stage-resources.test.mjs` 原「symlinks」测试未真测符号链接且含无用 `void crypto;`**（`stage-resources.test.mjs:2,211,305`）
     - **触发**：原 `rejects path traversal and symlinks in plugin manifests` 仅测了 `../` 路径穿越；本机实测 Node 24 在 Windows NTFS Junction（`mklink /J`，免管理员权限）上 `lstatSync().isSymbolicLink()` 与 `Dirent.isSymbolicLink()` 均为 `true`。
     - **修法**：补写真实目录 Junction（Windows）/ 符号链接（POSIX）用例同时覆盖插件树与 `ngspice` 源树；移除死代码 `void crypto;`（改为真实用于多块流式哈希校验）。
  10. **【严重正确性】`verify-installed.mjs` 的 MCP 请求无超时保护、事件竞态与清理缺重试**（`apps/desktop/scripts/verify-installed.mjs:34-209`）
      - **触发**：① `client.request("initialize")` 与 `client.request("tools/call")` 无单请求超时，宿主若挂死将完全绕过 `--timeout-ms` 拖满 45 分钟 CI 超时；② 缺 `child.on("error")` 与 `child.stdin.on("error")` 监听；③ 监听 `exit` 而非 `close` 可能截断 stderr；④ `kill("SIGKILL")` 立即 `resolve()` 且 `fs.rmSync(tmpProject)` 无 Windows `EBUSY` 重试；⑤ `assertExists` 未校验文件非空/目录类型，且未对照 `resources/plugins/` 全部清单核对 `plugins_list` 是否漏报插件。
      - **修法**：按剩余 `deadline` 给每个 MCP 请求挂独立定时器并在回复/退出时清理；补全 `error`/`close`/`stdin error` 处理；`close()` 等待 `close` 事件收敛（2s 优雅退出 → `SIGKILL` → 7s 兜底）；临时目录删除加 `maxRetries: 5, retryDelay: 100`；新增 `assertFileAsset`/`assertDirAsset` 与 `readExpectedInstalledPlugins` 全量清单比对；支持仅测试用的 `hostCommand` 注入，在 `verify-installed.test.mjs` 中以真实 Node MCP stdio 子进程验证 `starting -> running`、`failed`、`warning`、漏报插件、`initialize`/`plugins_list` 挂死超时、早退 stderr 捕获与空文件拒绝。

---

### 第三轮（体验：错误信息、第三方声明与 Release 指引）

**看了什么**：通读 `stage-resources.mjs` / `verify-installed.mjs` 报错文案、`THIRD-PARTY-NOTICES.txt` 输出与 `release.yml` Release 说明。

- **确认并修复 2 项体验瑕疵**：
  11. **【体验 / 合规清晰度】`THIRD-PARTY-NOTICES.txt` 未列出插件自带 `LICENSE` 文件位置及 `ngspice-47` 上游源码 URL**（`stage-resources.mjs:226-268,353-361`）
      - **修法**：当插件清单含 `LICENSE`/`LICENSE.txt`（如 `plugins/review-schematic/LICENSE`）时，在 `THIRD-PARTY-NOTICES.txt` 中输出 `License File: resources/plugins/<dir>/<rel>`；启用 `--with-ngspice` 时补充 `Upstream Source URL: <ngspiceMeta.sourceArchive.url>`。
  12. **【体验】Release 说明 SmartScreen 提示步骤化**（`.github/workflows/release.yml:162-172`）
      - **修法**：将 D26 未签名提示整理为「1. 校验 `SHA256SUMS.txt` 命令 → 2. 点击 More info -> Run anyway」两步清晰指引，并用 PowerShell 实跑确认变量与反引号展开无误。

---

### 第四轮（性能：基线测量与流式 I/O 优化）

**量了什么**：在同机 Windows 11 x64、Node `v24.10.0` 上生成与官方 `node.exe` (`v26.15.1`) 逐字节等长（**100,523,336 B**）的临时文件，交替跑 5 轮对比优化前后 `sha256File` 耗时与进程 RSS 峰值增量（单次测量后删除临时文件）。

- **确认并修复 2 项性能浪费**：
  13. **【性能 / 内存】`sha256File` 与 `downloadFile` 整文件读入内存（100 MiB 峰值分配）**（`stage-resources.mjs:27-31,88-98`）
      - **优化前**：`sha256File` 调用 `fs.readFileSync(filePath)`、`downloadFile` 调用 `await res.arrayBuffer()`，对 95.87 MiB `node.exe` 造成整块 100 MiB 内存尖峰。
      - **优化后**：`sha256File` 改用 `fs.openSync` + 256 KiB 复用缓冲 `fs.readSync` 分块流式哈希；`downloadFile` 改用 `pipeline(Readable.fromWeb(res.body), fs.createWriteStream(tmpPath))` 流式落盘。
      - **前后实测对比（100,523,336 B，5 轮交替）**：
        - 优化前（`readFileSync`）：各轮 `[104.9, 97.3, 93.5, 92.8, 95.0]` ms，中位数 **95.00 ms**，峰值 RSS 增量 **+96.08 MiB**。
        - 优化后（256 KiB 流式）：各轮 `[91.9, 81.5, 76.0, 79.7, 78.5]` ms，中位数 **79.69 ms**（快 **16%**），峰值 RSS 增量 **+1.04 MiB**（内存峰值降低 **~92 倍**）。
  14. **【性能 / 冗余 I/O】缓存命中时对 100 MiB `node.exe` 重复计算两次 SHA-256**（`stage-resources.mjs:300-314`）
      - **优化前**：`stageResources` 先调 `sha256File(cachedFile)` 判缓存有效，紧接着 `verifyNodeRuntimeBinary` 再次 `sha256File(cachedFile)`，白读 100 MiB 磁盘并多算约 80 ms。
      - **优化后**：缓存文件存在时直接进 `verifyNodeRuntimeBinary(cachedFile, ...)`，仅在捕获到 `node runtime SHA-256 mismatch` 时重新下载并复验，保证安全不变式且缓存命中只哈希一次。

---

### 第五轮（回归、变异对照与完整 Diff 核查）

**做了什么**：
1. **8 项新增修复变异对照（全部击杀，恢复源码后全绿）**：
   - `M1` 去掉 `assertSafeOutDir` → `rejects unsafe outDir` 失败。
   - `M2` 去掉 `seenSlugs` 碰撞检查 → `rejects duplicate plugin IDs, tool slug collisions...` 失败。
   - `M3` 去掉 `requireNonEmpty` 检查 → `rejects duplicate plugin IDs... empty binaries` 失败。
   - `M4` 去掉 `resolveSafePluginFile` 符号链接检查 → `rejects real directory junctions/symlinks` 失败。
   - `M5` 去掉 `verify-installed.mjs` 缺失插件清单比对 → `verifyInstalled rejects failed plugin, warning plugin, and missing staged plugin` 失败。
   - `M6` 去掉 `verify-installed.mjs` `st.warning` 拒绝 → `verifyInstalled rejects failed plugin, warning plugin, and missing staged plugin` 失败。
   - `M7` 去掉 `verify-installed.mjs` `st.size === 0` 校验 → `verifyInstalled rejects missing or empty required installed assets` 失败。
   - `M8` 去掉 `verify-installed.mjs` 单请求超时拒绝 → `verifyInstalled enforces timeout when host hangs on initialize or plugins_list` 失败。
2. **完整回归命令（Windows 11 x64，Node `v24.10.0`）**：
   - `pnpm -C apps/desktop lint` → 78 文件 0 错误。
   - `pnpm -C apps/desktop typecheck` → 0 错误。
   - `pnpm -C apps/desktop test` → 14 文件 **112/112 通过**。
   - `pnpm -C apps/desktop run verify:stage` → **18/18 通过**（`stage-resources.test.mjs` 13 项 + `verify-installed.test.mjs` 5 项）。
   - YAML + PowerShell AST 校验 `.github/workflows/release.yml` → 全部 7 个 `pwsh` 步骤 `AST OK`。
   - 边界与编码核查：`apps/desktop/src/` 与治理文件零改动；全部变更文件为 UTF-8（无 BOM）+ LF 行尾。
3. **本轮未发现新问题，五轮打磨收尾完成。**

---

## 改动文件清单

- `apps/desktop/scripts/stage-resources.mjs`
- `apps/desktop/scripts/stage-resources.test.mjs`
- `apps/desktop/scripts/verify-installed.mjs`
- `apps/desktop/scripts/verify-installed.test.mjs`（新增）
- `apps/desktop/package.json`
- `.github/workflows/release.yml`
- `docs/Windows安装包与发布.md`
- `docs/验收表.md`
- `docs/REVIEWS/2026-12-20-windows-installer.md`（新增）

## 遗留与未验证项

- **真实 NSIS 出包体积与冷启动耗时**：本机 C 盘空间受限禁止运行重型 `electron-builder` 出包，待合并后在 GitHub Actions `windows-latest` 上跑 `release.yml` `workflow_dispatch`（`dry_run: true`）实测并回填 `docs/验收表.md`。
- **真实 Windows 11 物理机/VM 安装与 SmartScreen 弹窗、以及带 M2/M3 新插件合入后的联合打包实测**：待首次 `release.yml` 预演产出安装包后人工走查补录。
- **`apps/desktop/src/` 首次启动嘉立创专业版探测指引与「第三方声明」UI 入口**：按分工边界归 Claude Code 承接（不在本 PR 范围内）。
