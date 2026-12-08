# 验证方法

每次改动按对应模块的命令实测；没验过的照实写明原因，不虚报通过。

## PR 规范自检

推分支前在仓库根目录运行（与 `.github/workflows/pr-rules.yml` 同一份脚本）：

| 检查项 | 命令 | 预期结果 |
| --- | --- | --- |
| 提交 trailer | `bash .github/scripts/check-pr.sh commits origin/main HEAD` | 退出码 0，所有提交均含合规 `Agent:` 与 `Model:`。 |
| 目录所有权边界 | `bash .github/scripts/check-pr.sh paths origin/main HEAD <当前分支名> "<标签列表>"` | 退出码 0，未越界改动别家目录或未授权的受保护治理文件。 |
| PR 标题格式 | `bash .github/scripts/check-pr.sh title "<PR 标题>"` | 退出码 0，符合 Conventional Commits 且 ≤ 72 字符。 |

## 规则包和知识包（#5）

仓库根目录运行 `python -m pip install jsonschema==4.25.1`，再运行 `python crates/nexteda-verify/schema/v1/validate.py packs`。Windows 和 Linux CI 验证本地 Draft 2020-12 schema、两份合成包、三种带标点的器件型号与 16 个反例，并逐份检查内容目录中的 `*.pack.json`。只有样例时输出会说明没有正式内容包。包的约定与可用字段见[契约说明](../crates/nexteda-verify/schema/v1/README.md)。

## Rust 核心

在仓库根目录使用 rustup 提供的 Cargo。`rust-toolchain.toml` 固定编译器版本并指定 rustfmt 和 Clippy。本机和 GitHub Actions 的 Windows、Linux 作业使用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `cargo fmt --check` | 退出码 0，无格式差异。 |
| `cargo clippy --locked --all-targets -- -D warnings` | 所有目标检查通过，零警告。 |
| `cargo test --locked` | 所有测试通过；版本集成测试启动真实的核心进程，检查退出码、标准输出和标准错误。 |

手工检查可执行文件时运行 `cargo run --locked --quiet -p nexteda-core -- --version`，预期输出 `nexteda-core <工作区版本>`。

### 嘉立创EDA 隔离工程（#16）

Windows 国内版 4.1.123.e61f456f 在半离线模式运行时，从仓库根目录执行下列命令。若客户端安装在其他位置，请替换第一行路径。

```powershell
$env:NEXTEDA_EDA_CLI = 'D:/lceda-pro/lceda-pro.exe'
cargo test --locked -p nexteda-eda --test client isolated_project -- --ignored --exact --nocapture
```

预期 1 项通过。测试通过隐藏会话新建工程，先请求不存在的板，并用事务日志中的路径核对失败副本已删除。随后复制实际板，向测试源工程写入 `external-edit`，核对交付被拒且副本仍可检查。用例成功时检查自建目录身份和活动会话，再删除本轮的源和副本。测试输出的 `journal` 目录保留 `transactions.jsonl`，失败时可用其中的 `fork`、`checkpoint` 和会话记录定位工程。

### 实现记录（#1）

工作区包含核心可执行文件和预留的协议库。Windows 本机使用 Rust 1.96.0 通过以上三项检查，版本集成测试 1 个通过，手工运行输出 `resonance-core 0.1.0`。

### 更名验证（#33）

同步 #19 后在 Windows 使用 Rust 1.96.0 复跑上表三项检查。10 个测试通过，其中 5 个覆盖 stdio 协议，1 个子进程超时夹具有意标记为忽略。手工运行得到 `nexteda-core 0.1.0`。使用下节的命令重新生成桌面端与侧车契约，两份产物与提交内容一致。使用 jsonschema 4.25.1 通过 2 个合成包、3 个器件型号变体和 16 个反例。主干基线没有 `packs/` 目录，另以包维护工作树的 `10915ea` 提交运行同一校验器，两份知识包均通过。

2026-12-08 将更名提交叠到 #16 的 `96b40fa` 后，在 Windows 使用 Rust 1.96.0 验证 `0c3407a`。格式、Clippy 和锁定依赖的测试通过，共 14 个常规测试通过、2 个忽略。重新生成桌面端和侧车契约，两处目录比对无差异，文件 SHA-256 分别与提交内容相同。手工运行输出 `nexteda-core 0.1.0`。使用上面的 `NEXTEDA_EDA_CLI` 命令单独运行 `isolated_project`，1 项通过，退出码 0，耗时 58.79 秒。实机事务见[适配器记录](嘉立创CLI适配器.md#16-的文件夹工程边界与失败恢复)。

## 核心协议（#3）

在仓库根目录重新生成两端契约：

```sh
cargo run --locked -p nexteda-protocol --bin generate-protocol
```

TypeScript 类型统一写入 `apps/desktop/src/protocol/generated/index.ts`，侧车的 Draft 2020-12 JSON Schema 写入 `sidecar/schema/protocol.json`。需要核对提交时，可在 Git Bash 或 Linux 上生成到空目录再比较：

```bash
out=$(mktemp -d)
cargo run --locked -p nexteda-protocol --bin generate-protocol -- "$out"
git diff --no-index --exit-code -- apps/desktop/src/protocol/generated "$out/apps/desktop/src/protocol/generated"
git diff --no-index --exit-code -- sidecar/schema "$out/sidecar/schema"
```

两个目录比对均应无输出且返回 0。CI 在 Windows 和 Ubuntu 执行相同比对，过期文件和漏提交的文件也会产生差异。运行 `cargo test --locked -p nexteda-protocol --test contract`，预期 5 个测试通过，包含从 [协议文档](协议.md) 读取示例并按发送方向逐条往返。

## 桌面端

在仓库根目录先 `pnpm install --frozen-lockfile`，其余命令在 `apps/desktop/` 下跑。本机和 `ci-desktop` 用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `pnpm lint` | Biome 检查和格式都过，退出码 0。 |
| `pnpm typecheck` | 主进程、预加载和渲染层两套 tsconfig 都零错误。 |
| `pnpm test` | Vitest 全过：核心版本探测的成功、退出码非 0、看不懂的输出、超时、输出超上限、找不到可执行文件；会话客户端连 mock 子进程跑正常、审批被拒、出错、等审批时取消、流式中途取消五条剧本和错误码；按行切分（半行、粘包、CRLF、跨块多字节字符）、不认识的请求回 -32601 且不认识的通知被丢掉、超长单行、非 JSON 行、核心崩溃、找不到核心。 |
| `pnpm build` | electron-vite 构建出 `out/`；渲染层 HTML 带 CSP。 |
| `pnpm exec playwright test` | 先 `pnpm build`；新机器先跑 `node node_modules/electron/install.js` 下好 Electron，否则下载时间会算进第一条测试的 30 s 超时。`e2e/mock-session.spec.ts`：打包出的 `out/main/mock-core.js` 用 Electron 外壳加 `ELECTRON_RUN_AS_NODE`（和 `--core=mock` 同一条命令）跑正常、审批被拒、出错、等审批时取消四个剧本。`e2e/shell.spec.ts` 真窗口里：标题 NextEDA；`contextIsolation`、`sandbox` 开，`nodeIntegration` 关；渲染层只看得到 `nexteda.coreVersion`，没有 `require`；CSP 挡住外网请求；控制台无错误；用 `--core=mock` 启动，标题栏显示「核心 mock-core 0.1.0」。 |

手工检查：

- `pnpm dev`：打开 NextEDA 窗口，开发服务器在 `localhost:5173`。
- `pnpm dev -- --core=<核心可执行文件>`：标题栏右边显示「核心 <名字> <版本>」；`--core=mock` 显示「核心 mock-core 0.1.0」；不给 `--core` 时显示「核心没连上：没有指定核心」。
- mock 核心单独跑：`node src/mock-core/index.mts`，往 stdin 按行贴 `docs/协议.md` 里的桌面报文，stdout 按协议回放。
- 安装包和开发模式看界面：fuses 关了 `--inspect`，Playwright 的 `_electron` 连不上安装包，但 Chromium 的 `--remote-debugging-port=<端口>` 仍有效。启动时加上它，再用 Playwright 的 `chromium.connectOverCDP('http://127.0.0.1:<端口>')` 取页面、截图、收控制台；连上后等 `load`，不要 `reload`（见 `docs/PITFALLS/desktop.md`）。
- `pnpm dist`：在 `dist/` 出 Windows x64 按用户安装包（NSIS，不签名）。用 `node ../../node_modules/.pnpm/@electron+fuses@*/node_modules/@electron/fuses/dist/bin.js read --app dist/win-unpacked/NextEDA.exe`（依赖装在仓库根的 `node_modules/`） 核对 RunAsNode、NODE_OPTIONS、命令行调试三个开关都是 Disabled。

### 实现记录（#6）

2026-12-08，Windows 11、Node 24.10.0、pnpm 10.30.3：

- `pnpm lint`、`pnpm typecheck`（TypeScript 7.0.2）通过；`pnpm test` 8 项通过（0.7 s）；`pnpm build` 通过。
- `pnpm exec playwright test` 1 项通过（3.7 s）。
- 用 `--core=D:/Resonance/target/debug/resonance-core.exe` 启动，标题栏显示「核心 resonance-core 0.1.0」。
- `pnpm dev` 2 s 内出现标题为 NextEDA 的窗口。
- `pnpm dist` 出 `NextEDA Setup 0.1.0.exe`，121,621,192 字节；fuses 读出 RunAsNode、EnableNodeOptionsEnvironmentVariable、EnableNodeCliInspectArguments 为 Disabled，asar 完整性校验和只从 asar 加载为 Enabled；`dist/win-unpacked/NextEDA.exe` 启动 6 s 后窗口仍在。
- 没验：安装包没在干净机器上装过；1.25 / 1.5 倍缩放和深色没看（骨架只有一条标题栏）。

### 实现记录（#7）

2026-12-08，Windows 11、Node 24.10.0、pnpm 10.30.3，叠在已 rebase 到含 #19 的 main 的 #39 上：

- `pnpm lint`、`pnpm typecheck` 通过；`pnpm test` 19 项通过（后补「不认识的请求和通知」一项，共 20 项），连跑 4 次都过（约 3 s，其中剧本测试各 0.4–0.8 s，花在 mock 的流式间隔上）；`pnpm build` 出 `out/main/mock-core.js`。
- `pnpm exec playwright test` 1 项通过（2.4 s）：真窗口里主进程借 Electron 自带的 Node 拉起 mock，标题栏显示「核心 mock-core 0.1.0」。
- 类型约束：把 mock 的终态写成 `rejected`、把 `turnId` 写成 `turn`，`tsc` 分别报 TS2322，改回后通过。
- `electron-builder --dir` 后列 `app.asar`：只有 `out/main/index.js`、预加载和渲染层，没有 `mock-core.js`。
- 关了 RunAsNode 的 `NextEDA.exe` 带 `ELECTRON_RUN_AS_NODE=1 -e "console.log(42)"` 启动：没输出 42，5 s 后进程还在并开出 NextEDA 窗口，说明安装包里借外壳跑 mock 会再开一个应用，所以 `app.isPackaged` 时直接拒绝 `--core=mock`。
- 没验：`pnpm dev -- --core=mock` 没看界面（和 `out/` 走同一段主进程代码，只差渲染层地址）；安装包里 `--core=mock` 的提示文字没看（fuses 关了调试口，Playwright 连不上）；Linux 上没跑。

### 补验（#7，2026-12-08）

Windows 11、Node 24.10.0、pnpm 10.30.3、Electron 45.6.1（自带 Node 24.23.0）：

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 开发模式接 mock | `pnpm dev -- --core=mock --remote-debugging-port=9333`，CDP 连上截图 | 标题栏「核心 mock-core 0.1.0」，1.5 倍缩放下清晰；控制台只有 Electron 的「Insecure Content-Security-Policy」警告（开发模式按设计不加 CSP，打包后不出现），无错误；主进程输出无错误 |
| 剧本走打包产物 | `pnpm exec playwright test`（新增 `e2e/mock-session.spec.ts`） | 5 项通过（5.0 s）：正常 1.4 s、被拒 1.1 s、出错 0.4 s、等审批时取消 1.0 s，外加原来的外壳检查。把 `out/main/mock-core.js` 挪走后 4 条剧本全部失败（`Cannot find module`），说明测的确实是打包产物 |
| 安装包里给 `--core=mock` | `electron-builder --win dir --x64` 后 `dist/win-unpacked/NextEDA.exe --core=mock --remote-debugging-port=9334`，CDP 连上截图 | 标题栏「▲ 核心没连上：安装包不带 mock 核心」，控制台无错误；按设计不起 mock 子进程（fuses 关了 RunAsNode，见 `docs/PITFALLS/desktop.md`）。fuses 读数同 #6 |
| Linux | WSL2 Debian 13.6（内核 6.18.33.2）、官方 Node 24.10.0 压缩包（SHA-256 核对过）、corepack 给的 pnpm 10.30.3，在 WSL 自己的文件系统里从 `origin` 克隆 `claude/7-mock-core` | `pnpm install --frozen-lockfile` 锁文件一致；`lint`、`typecheck` 通过；`test` 20 项通过（3.0 s）；`build` 通过。`playwright test` 第一次超时：Electron 在测试里才下载，超过 30 s；下好后用 WSLg 的显示（`DISPLAY=:0`）重跑通过。`2137cd5` 上整套重跑：`test` 20 项通过，`playwright test` 5 项通过（4.6 s），含打包 mock 的四个剧本。没有 sudo，装不了 xvfb，所以没在虚拟显示下跑；`ci-desktop` 的 Ubuntu 作业仍不跑真窗口 |

截图只留在本机（不进仓库），路径和看到的内容写在 #46 的评论里。

### 转正复验（#7，2026-12-08）

#39 合入后用 `git rebase --onto origin/main 779b38f` 把 #46 自己的 8 个提交迁到 `b34648c`（含 #39、#47、#49），整段重跑：`pnpm install --frozen-lockfile` 锁文件一致；`lint` 25 个文件 0 问题；`typecheck` 零错误；`test` 20 项通过（3.1 s）；`build` 通过；`playwright test` 5 项通过（4.6 s），其中打包 mock 的四个剧本：正常 1.6 s、被拒 1.0 s、出错 0.4 s、等审批时取消 0.9 s。


## M1 Rust 核验引擎（#5）

运行 `cargo test --locked -p nexteda-verify --test engine`。测试直接加载 v1 包，重放 #37 的十组快照并逐个核对状态、测量、限值、余量、对象和出处。每组比较增量与无缓存全量报告的 JSON 字节。负限值同时覆盖缺可信限值时的四态判定和包加载拒绝。还覆盖无出处、畸形出处、禁用必需包、豁免失效、历史差异及 SARIF 的对象位置。

Windows、Rust 1.96.0 上通过工作区 fmt、Clippy 及 11 项测试，1 个既有超时辅助进程夹具按设计标记忽略。用包维护工作树的 `10915ea` 实跑 Rust 知识包导入，两份包共 5 条。四态各生成一个 SARIF 文件并通过 [OASIS 的 SARIF 2.1.0 Schema](https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json)。

同步 #16 合入后更新的 #41（`3450963`）时，Cargo 保留父分支的共享依赖版本，两版 SHA-2 分别由适配器和核验引擎使用。Windows 上复跑格式检查、Clippy 和工作区测试，20 项通过，其中 6 项核验引擎测试通过。

在 i9-13980HX 的 Windows release 构建，使用仓库锁定的依赖版本。复制同一合成网对得到 4,096 个不同对象对，每对一个距离采样，两条规则共用推导事实，共 8,192 个发现。五轮各新建引擎，计时从已加载包的第一次核验开始，并立即核验同一快照。中位数为首次 71.12 ms、重复 58.49 ms。每轮都检查两个报告相同，并在计时外重跑全量签核核对结果。这测量实际引擎的哈希、检查和报告构建，未包含 JSON/SARIF 序列化或真实工程抽取。与选型实验中的标量比较属于不同测量。

同步 #41（`7d47c78`）后在 Windows 复跑 fmt、Clippy 和锁定依赖测试，16 项通过，其中核验引擎 6 项、stdio 协议 5 项。重新生成的两端协议产物与提交逐字节一致。release 复验再次导入两份知识包共 5 条，4,096 对网络的增量与全量报告相同。
