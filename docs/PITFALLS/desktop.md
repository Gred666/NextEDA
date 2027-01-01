# 桌面端踩坑

每一条末尾写「守它的测试」，没有的写「没有测试守」和原因；`docs/PITFALLS/check.mjs` 在 CI 里核对。

v0（#219 之前）mock 核心、线程归并器、对话页切换相关的条目已删：那些代码不在了。原文在 tag `archive/v0-legacy` 的 [docs/PITFALLS/desktop.md](https://github.com/Gred666/NextEDA/blob/archive/v0-legacy/docs/PITFALLS/desktop.md)。

## Electron 45 不再在安装时下载二进制（2026-12-08）

`electron` 包从某个版本起去掉了 `postinstall`，`pnpm install` 后 `node_modules/electron/dist` 是空的，第一次运行 `electron` 时才下载。所以：

- 不用在 `pnpm-workspace.yaml` 的 `onlyBuiltDependencies` 里放行 `electron`，放了也没有脚本可跑。
- 离线机器或要提前备好时，手动跑 `node apps/desktop/node_modules/electron/install.js`。
- 第一次启动 Electron 时才下载，下载时间会算进 Playwright 单条测试的 30 s 超时：慢网下第一条 e2e 直接超时（2026-12-08 在 WSL Debian 上实测 1.7 min 后失败，下好后重跑 1.9 s 通过）。所以 `ci-desktop` 和新机器都先单独跑 `node node_modules/electron/install.js`。

没有测试守：是依赖包安装时的行为；CI 和新机器照这里单独装一次。

## 安装包里不能借外壳跑 Node 脚本（2026-12-08）

`electron-builder.yml` 的 fuses 关了 `runAsNode`。之后给安装包里的 `NextEDA.exe` 设 `ELECTRON_RUN_AS_NODE=1` 也不会当 Node 跑，而是再开一个 NextEDA 窗口（实测）。以后真要在安装包里跑脚本，用独立的可执行文件，不要靠外壳；宿主拉起 JS 插件因此随包带官方 Node（见 [host.md](host.md)「拉起 Node 进程插件」）。

没有测试守：要打出安装包、开着 fuses 实际跑一次才看得到。

## fuses 关了 `--inspect`，`--remote-debugging-port` 仍然有效（2026-12-08）

`EnableNodeCliInspectArguments` 只管 Node 的 `--inspect` 一类参数。安装包里的 `NextEDA.exe` 加 `--remote-debugging-port=9334` 启动，照样打开 Chromium 的调试端口，Playwright 能用 `connectOverCDP` 连上渲染层截图、读控制台（实测）。这是看安装包界面的办法；它不是新的权限边界：能给程序加启动参数的人本来就能以同一用户跑任意程序。

用 CDP 连上后不要立刻 `reload()`：初次 `loadFile` 还没完成时重载会让它以 `ERR_ABORTED` 失败，主进程按「界面加载失败」退出（实测一次）。窗口在 `ready-to-show` 之前不显示，用户按不到重载，所以只影响调试工具；探测脚本等 `load` 事件即可。

2026-12-16 补：用 `@electron/fuses` 把 `RunAsNode`、`EnableNodeOptionsEnvironmentVariable`、`EnableNodeCliInspectArguments` 关掉（同 `electron-builder.yml`）的 `electron.exe` 副本，`electron.launch({ executablePath })` 跑 4 条 Agent Worker 用例全部 30 s 超时。原因按现象推断为 Playwright 靠 `--inspect` 接主进程，没有抓它的启动参数验证。验证关了 fuses 的包，改用 `--remote-debugging-port=<端口>` 启动，`chromium.connectOverCDP` 连页面，只能看页面一侧（主进程的 `app.evaluate` 不可用），杀 Worker 要先用系统工具找到 utility 进程的 pid。这条路径上 `utilityProcess` 的 fork、MessagePort 往返、密钥不外泄、重启都实测正常（也包含把应用打成 `resources/app.asar` 放进副本里跑）。

没有测试守：说的是怎么调试安装包。

## 输入法选字时的回车不是发送（2026-12-09）

中文输入法里按回车是确认候选词，`keydown` 照样触发 `Enter`。按回车发送时要判断 `event.nativeEvent.isComposing`，否则拼音没上屏就把半截输入发出去了（MDN `KeyboardEvent.isComposing`）。

e2e 里可以用 CDP 模拟组字：`Input.imeSetComposition` 开始组字，再用 `Input.dispatchKeyEvent` 按回车，页面收到的 `keydown` 是 `Enter`、`isComposing` 为 `true`；`Input.insertText` 上屏。`e2e/chat-ui.spec.ts` 有一条这么测（v0 时在 `session-ui.spec.ts`，2026-12-09 实测去掉判断后这条失败：组字中的「gai」被发了出去）；判断在 `ChatPane.tsx`。Playwright 的 `keyboard.insertText` 不走组字，测不出这个问题。真输入法没在本机装着试过。

守它的测试：`apps/desktop/e2e/chat-ui.spec.ts` 的 `输入法组字时的回车不发送，上屏后回车才发（CDP 模拟组字）`

## 系统缩放 150% 时截图默认就是 1.5 倍（2026-12-09）

这台开发机的 Windows 显示缩放默认 150%。Electron 跟着系统缩放，不加参数截出来的「1 倍」图其实是 1.5 倍：1440×900 的窗口截成 2160×1350。截 1 倍要显式加 `--force-device-scale-factor=1`（真 1 倍是 1440×900），截 1.5 倍加 `--force-device-scale-factor=1.5`。留证据时写上图的像素尺寸，一眼能对出倍数。

没有测试守：说的是怎么截图留证。

## 行数说明里别把顺序 PR 叫堆叠（2026-12-09）

#54 正文里写「再拆就是第三层堆叠」，不对：先合一半、再基于 `main` 开下一半是顺序 PR，不算堆叠。堆叠指一个 PR 以另一个没合入的 PR 分支为 base。以后超 400 行要说明时，只拿「拆开后哪一半测不了、演示不了」当理由，不拿堆叠层数当理由。

没有测试守：说的是 PR 说明怎么写。

## Windows 上 `git worktree remove` 删不掉装过依赖的工作区，固定用一个工作区（2026-12-09）

根因：pnpm 在 Windows 上用 junction（目录联接）把依赖链进 `node_modules`，`git worktree remove` 删不掉含 junction 的目录，报「Directory not empty」。工作区登记已经撤掉，文件夹却留下一半。Claude Code 的安全检查不让 agent 用 `rm -rf` 删这种目录，每次只能请用户手动清。

做法：不再给每个 PR 新开工作区。桌面端固定用一个开发工作区（`D:/Resonance-claude-verify`），新 PR 在里面 `git fetch` 后 `git switch -c claude/<issue>-<名> origin/main`，`node_modules` 直接复用，也省了每次重装。已有的工作区不用了，先 `git worktree remove`，删不干净的文件夹报给用户清，agent 自己不删。

没有测试守：说的是开发机上的工作区怎么用。

## 按用户安装的目录名来自包名，不是 productName（2026-12-09）

`nsis.oneClick` 默认开、`perMachine: false` 时，electron-builder 的安装目录名走 `getWindowsInstallationDirName(appInfo, false)`，直接用包名去掉符号：`@nexteda/desktop` 装成 `%LOCALAPPDATA%\Programs\@nextedadesktop`，用户数据目录是 `%APPDATA%\@nexteda\desktop`（Electron 拿整个包名当路径，`/` 成了一层目录）。`productName` 只管快捷方式和卸载项的名字。在 `electron-builder.yml` 里用 `extraMetadata.name` 给安装包换一个干净的包名，安装后用户数据在 `%APPDATA%\nexteda`；开发时的包名不用动，`electron .` 和 `pnpm dev` 的用户数据仍在 `%APPDATA%\@nexteda\desktop`，两边不混（2026-12-09 在本机看过这两个目录）。

没有测试守：要装一次安装包看目录名。

## 多个 Electron 窗口并行时，输入法组字的 e2e 会失败，e2e 一次只开一个窗口（2026-12-09）

#109 的 Windows 作业里，当时 `session-ui.spec.ts`（现在是 `chat-ui.spec.ts`）的「输入法组字时的回车不发送，上屏后回车才发」连着两次失败：`Input.insertText` 之后输入框是「gai改 R1」，组字的「gai」没被替换成「改 R1」，而是被提交了。本机复现：只跑这一条，`--repeat-each=6 --workers=6`，在 origin/main（没有 #109 的改动）上两轮各失败 2 条和 1 条，所以不是 #109 引入的，是同时开几个窗口造成的。原因按现象推断为窗口焦点被别的窗口抢走、组字状态在失焦时被提交；没有抓焦点事件实测。

做法：`playwright.config.ts` 设 `workers: 1`。改后本机整套 16 条连跑 3 次都通过（各约 30 s，原并行约 16 s），只跑这一条 `--workers=1 --repeat-each=10` 全过。之前 13 条的时候并行也过了 CI，是窗口重叠少碰巧没撞上，不是没有问题。

没有测试守：`playwright.config.ts` 的 `workers: 1` 本身就是做法，没有测试看着它。

## 合并前先等全部 CI，分支规则只拦 trailer 检查（2026-12-09）

`main` 的分支规则只把「标题和提交 trailer」设为必需检查，所以其他 CI（core、desktop、sidecar）还没跑完时，GitHub 也允许合并。#86 就是在 core（Windows）还在跑的时候合进去的，结果没出事，但这是碰巧。自己合并前先跑 `gh pr checks <号> --watch`，全部通过再 `gh pr merge <号> --squash --match-head-commit <SHA>`。

没有测试守：说的是合并前怎么查，规则在 GitHub 上。

## 合并报 base branch policy prohibits：先查 `statusCheckRollup`（2026-12-09）

`gh pr merge` 报 `base branch policy prohibits the merge`，而界面上检查都是绿的，别干等重试。先看 `gh pr view <号> --json statusCheckRollup`：必需检查里如果有一次**后创建**的 `CANCELLED` 运行（例如推送后又触发了一次，前一次被取消），会被算成失败。对那次被取消的运行 `gh run rerun <运行号>`，等它通过就能合；干等或反复重试没用。

没有测试守：是 GitHub 分支规则的行为。

## Playwright 启动的 Electron 页面被钉在亮色，改 `nativeTheme` 传不到页面（2026-12-10）

现象：#115 截暗色图时，在 `_electron.launch()` 起的窗口里用 `app.evaluate` 设 `nativeTheme.themeSource = 'dark'`，主进程读回 `shouldUseDarkColors: true`，页面里 `matchMedia('(prefers-color-scheme: dark)').matches` 仍是 `false`，`light-dark()` 取的还是亮色值，截出来的「暗色」图是亮的（实测）。

原因：Playwright 给它管的页面默认做了 `prefers-color-scheme` 的媒体模拟，值是 `light`（`colorScheme` 选项的默认值），Electron 的页面也一样。模拟优先于系统和 `nativeTheme`，所以主进程那边怎么切，页面都不跟。用 `pnpm dev` 加 `--remote-debugging-port`、再 `connectOverCDP` 连上的页面没有这层模拟，跟系统走。

做法：要看暗色，在页面上显式模拟：`await page.emulateMedia({ colorScheme: 'dark' })`（或者 CDP 的 `Emulation.setEmulatedMedia`，`features: [{ name: 'prefers-color-scheme', value: 'dark' }]`）。这只换渲染层；主进程设的窗口底色和系统画的窗口按钮（`titleBarOverlay`）不在页面截图里，要核对它们的颜色值看 `theme.test.ts`。e2e 想测「系统切暗色后整窗跟着变」时，不能只靠 `nativeTheme`，要同时模拟页面的媒体查询。

没有测试守：说的是看暗色时测试要怎么写。

## e2e 别和假模型的流式时间抢时机（2026-12-10）

v0 的「中途取消」偶发失败（#129）：测试等第一个字出现就点取消，可假模型只流 0.4 s 就发下一步，机器一忙，取消落到了下一步之后。这是测试和时间赛跑，不是界面的问题。做法：给假模型（现在是 `e2e/gateway.ts`）加一个确定的状态，让它停在要测的那一刻，而不是加重试或放宽断言。

没有测试守：说的是测试怎么写。

## `AbortSignal` 传不过 `postMessage`，对面收到的是 `{}`（2026-12-16）

#229 的 issue 写「经 MessagePort 推送 `AbortSignal`」。实测 Electron 45.6.1：`utilityProcess` 的 `child.postMessage({ signal })` 不报错，Worker 里收到的 `signal` 是空对象，`instanceof AbortSignal` 为 `false`，调用方以为传过去了、实际取消永远不会发生。做法：取消是一条 `turn/cancel` 消息，由 Worker 自己持有 `AbortController`；`agent-session.test.ts` 和 `e2e/chat-ui.spec.ts` 的停止用例守着（网关侧要看到连接被断开）。

守它的测试：`apps/desktop/src/worker/agent-session.test.ts` 的 `cancel 触发 AbortSignal，结果是 aborted 而不是 failed`

## 主进程多入口构建：共用模块落在哪个入口，另一个入口就得 `require` 它（2026-12-16）

主进程构建两个入口（窗口 `index`、Agent Worker `agent-worker`），它们共用 `shared/agent-protocol.ts` 和 `guard.ts`。不处理时，共用模块落进 `agent-worker.js`，`index.js` 里多了一行 `require("./agent-worker.js")`：主进程启动就把 4.6 MB 的 Worker 包（含整个运行时）加载并**当场执行**，Agent 又跑回主进程里，还因为没有 `process.parentPort` 当场抛错、应用起不来（实测，4 条 e2e 全部超时）。做法：`electron.vite.config.ts` 的 `output.codeSplitting.groups` 把 `src/shared`、`guard` 单独分成 `shared` 块（`advancedChunks` 同效，但 rolldown 提示已弃用）。`e2e/agent-worker.spec.ts` 读 `out/main/index.js` 断言没有 `require("./agent-worker`，去掉分块配置时这条失败。

守它的测试：`apps/desktop/e2e/agent-worker.spec.ts` 的 `Agent 跑在独立的 utility 进程；渲染进程在端口上收到的一切里没有密钥`（里面读打包出的入口文件）

## 构建器会解析字面量 `require("./x.js")`（2026-12-16）

临时在主进程里 `require("./agent-worker.js")` 做对照时，rolldown 报 `UNRESOLVED_IMPORT`：它按源码路径找，不认构建产物的文件名。要动态加载产物，传变量（`require(WORKER_PATH)`）。

没有测试守：是构建器的行为，犯了构建当场报错。

## 同一个页面里两处各自接 Agent 端口，会抢同一批消息（2026-12-16）

`window.postMessage(..., event.ports)` 送进页面的端口，页面里所有 `message` 监听都收得到。对话栏上线后，原来「用例自己调 `nexteda.agent.connect()`、自己接端口」的 e2e 和界面各接一个，Worker 的消息被两边分着收、端口被对方关掉，4 条用例全部超时（实测）。做法：页面里只有一处接端口（`agent-connection.ts`）；测试要看端口上的原始消息，在页面脚本之前用 `addInitScript` 给 `MessagePort.prototype.onmessage` 的 setter 包一层抄送，不另起连接。初次加载没完成就 `page.reload()` 会 `ERR_ABORTED`，先 `waitForLoadState("load")`。

没有测试守：说的是页面里只接一处端口、测试怎么看端口上的消息。

## CSS 里引用了没定义的令牌，浏览器静默回落（2026-12-16）

`var(--text-base)`、`var(--text-xs)` 都不在 `tokens.css` 里，页面不报错，字号回落成继承值。新写样式只用 `tokens.css` 里有的名字（`--text-sm/md/lg/xl`）。

守它的测试：`apps/desktop/src/renderer/tokens.test.ts` 的 `样式里用到的令牌都有定义`

## `safeStorage` 的同步接口已弃用；Linux 的 `basic_text` 等于明文（2026-12-16）

Electron 45.6.1 的类型声明里 `encryptString` / `decryptString` / `isEncryptionAvailable` 都标了弃用（Electron 46 移除），要用 `encryptStringAsync` / `decryptStringAsync` / `isAsyncEncryptionAvailable`；`decryptStringAsync` 返回 `{ result, shouldReEncrypt }`，`shouldReEncrypt` 为真要重新加密写回。官方文档说明 Linux 在没有密码管理器、后端是 `basic_text` 时用写死的明文口令加密，所以 `isAsyncEncryptionAvailable()` 为真也不能信：还要看 `getSelectedStorageBackend()`，是 `basic_text` 就当不能加密。Windows 的 DPAPI 防其他用户，不防同一用户的其他应用，界面和文档都不能写成「绝对安全」。本机只在 Windows 上实测过加密保存和重开后读回（Linux、macOS 没测）。

守它的测试：`apps/desktop/src/main/settings-store.test.ts` 的 `系统要求重新加密时，读出明文后重新加密写回，仍能解开`；`apps/desktop/src/main/settings-store.test.ts` 的 `不能加密时：设新密钥被拒、什么都不写；只改设置照常`；`apps/desktop/src/main/system-crypto.test.ts` 的 `Linux 没有密码管理器时，系统说能加密也当作不能`

## 改完设置会重启 Worker，只看「助手就绪」会碰上重启前的旧状态（2026-12-16）

e2e 在保存设置后立刻断言状态文字是「助手就绪」，断言在 Worker 换新之前就通过了，随后的发送被「启动中」吞掉（输入框里的话还在、没有发出）。做法：保存前记下 Worker 的 pid，等 pid 变了再等就绪（`settings.spec.ts` 的 `saveAndWaitForRestart`）。

2026-12-17 补：只等 pid 变了还不够。pid 是在主进程里读的，主进程刚换了进程，页面可能还没收到「正在启动」，状态栏上还是旧进程的「助手就绪」，断言照样通过。紧接着发的话落到要被杀的旧进程的端口上，没人收，界面上这一轮一直在等。#274 加的「在决策卡上拒绝」在 Windows CI 上时好时坏就是这个（main 上 7 次挂 3 次，Ubuntu 不跑真窗口）。本机在主进程里把发给页面的状态和端口都推迟 1 秒、或只把端口推迟 1.5 秒，都能稳定复现。

做法分两头。测试：`host.spec.ts` 的 `andWaitForRestart` 在动作前用 `window.nexteda.agent.onState` 记下页面收到的状态，等看到「正在启动」之后又回到「就绪」再往下走。产品：状态走 IPC、端口多绕一道 `window.postMessage`，「就绪」常比新端口先到；`agent-connection.ts` 在状态离开「就绪」时作废旧端口，「就绪」到了、新端口没到时先存着要发的话，端口一到再交；监督者每发一次「就绪」紧跟着交一个端口，按次数对不上的是被换掉的进程迟到的端口，关掉不用。`chat-state.ts` 在「正在启动」时把在跑的一轮标失败、开着的决策卡标失效，不再一直转圈。

`settings.spec.ts` 的 `saveAndWaitForRestart` 先等设置对话框关掉（保存的 IPC 已返回）再看 pid，没碰上过，暂时没改。

守它的测试：`apps/desktop/src/renderer/chat/agent-connection.test.ts` 的 `状态先到「就绪」、端口后到：这中间发的话先存着，新端口一到按顺序交出去`；`apps/desktop/src/renderer/chat/chat-state.test.ts` 的 `Worker 被换掉（打开项目、信任、改设置）时有一轮在跑：标失败、卡片失效，不会一直转圈`

## 清理 Electron 用户数据目录要重试（2026-12-16）

`app.close()` 返回后 Chromium 还占着 `declarative_performance_observer.db` 之类的文件，立刻删目录报 `EBUSY`。`fs.rm` 加 `maxRetries`、`retryDelay`。e2e 用 `--user-data-dir=<临时目录>` 隔离，才不会读到或改写开发机上自己的设置和密钥。

没有测试守：说的是测试收尾怎么删目录（`e2e/launch.ts` 的 `dropUserData`）。

## 文字出完不等于这一轮结束，会话是一轮跑完才落盘的（2026-12-16）

#268 的 CI（Windows）上「杀掉 Worker 后恢复对话」失败：重启后发给模型的请求里没有第一轮的话。原因是测试在流式文字出现后立刻杀 Worker，而运行时在一轮的模型调用跑完之后才把这一轮写进 `.nexteda/sessions`，CI 快，杀得比落盘早，本机慢所以碰不上（连跑 12 次都过）。这不是产品缺陷（崩溃时在跑的那一轮本来就不保存，界面上也标了失败），是测试没等结束：先等停止钮消失再杀。

没有测试守：说的是测试怎么写。

## 按帧合并的消息队列里，崩溃之后还有滞后的事件（2026-12-16）

Worker 崩溃的状态走 IPC，消息走端口并按帧合并，两条路没有先后保证：崩溃把在跑的一轮标成失败后，队列里还没交出的事件才到。原来的 reducer 见到事件就把 `activeTurnId` 设回这一轮，停止钮又出现且再也没有结局（「在跑的一轮遇到 Worker 崩溃」连跑 10 次碰上 2 次）。做法：这一轮已经有结局（不是 `streaming`）时，滞后的事件直接丢；`chat-state.test.ts` 有一条。

守它的测试：`apps/desktop/src/renderer/chat/chat-state.test.ts` 的 `崩溃之后队列里滞后的事件不能让失败的一轮复活：停止钮不会回来`

## Playwright 点不到系统的选文件夹对话框，在主进程里替换它（2026-12-17）

`dialog.showOpenDialog` 弹的是系统窗口，Playwright 看不见。e2e 用 `app.evaluate(({ dialog }, dir) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [dir] }) }, 项目目录)` 在主进程里换掉它，其余（IPC、项目存储、换 Worker）都是真的。

没有测试守：说的是测试怎么写。

## 一轮在收尾时按回车发不出去，e2e 要先等停止钮消失（2026-12-17）

对话栏在上一轮没结束时不接新的输入。「同意」之后宿主的结果回到模型、模型再说最后一句，这一段还在流式；测试紧接着 `fill` 加回车，回车被吞掉，随后上一轮的结尾文字出现，又把「等结果出现」的断言骗过去。做法：发下一句之前先断言停止钮数量为 0；统计「结果出现了几次」时，计数要在发送前取。另外，需要用户回答决策卡的那一轮，在回答之前不会有结果，不能用「等结果」当这一步的收尾，要先等卡、点了再等。

没有测试守：说的是测试怎么写。

## 拿 node 冒充宿主程序，可以测「宿主连不上」（2026-12-17）

`NEXTEDA_HOST_BIN` 指到 `process.execPath`：Worker 以 `node mcp --project …` 启动，node 把 `mcp` 当脚本名，找不到就立刻退出，MCP 握手等不到回应，连接按失败处理（`e2e/host-failure.spec.ts`）。不需要真宿主，所以这条不会因为没编宿主而跳过。

守它的测试：`apps/desktop/e2e/host-failure.spec.ts` 的 `宿主连不上：聊天照常，状态说失败，信任过的项目也退回只读`

## 宿主程序要先编出来，CI 的桌面作业才能跑真宿主的用例（2026-12-17）

`e2e/host.spec.ts` 找 `target/debug/nexteda-host(.exe)`，没有就整个文件跳过，本机没编宿主的人不会看到失败，但也没有覆盖。`ci-desktop` 的 Windows 作业在跑 Playwright 之前 `cargo build --locked -p nexteda-host`，路径触发也加了 `crates/host/**`。

没有测试守：说的是 CI 作业要先编宿主。

## Windows CI 上冷启动宿主很慢，`expect` 默认的 5 秒不够（2026-12-17）

#274 第一次 CI 里 `host.spec.ts` 两条用例在 Windows 上失败（本机 2 到 3 秒、CI 上 36 秒）：新编出来的 `nexteda-host.exe` 首次运行要过杀毒扫描，加上冷启动，随后的工具调用、决策卡出现都超过 `expect` 默认的 5 s。做法：`playwright.config.ts` 的 `expect.timeout` 设成 15 s，`host.spec.ts` 单条 90 s，失败时 `afterEach` 先把应用关掉（否则清理目录又超时，掩盖真正的失败点）并把对话栏文字打到日志。排查方法：测试失败时把页面上的文字打进 CI 日志，比猜准。

没有测试守：CI 机器慢才出现；做法是 `playwright.config.ts` 的超时设置。

## 在 pwsh 7 里调 Windows PowerShell 5.1 验签，要去掉 `PSModulePath`（2026-12-20）

`release.yml` 的步骤跑在 `pwsh` 7 里，`stage-resources.mjs` 再起 `powershell.exe`（5.1）执行 `Get-AuthenticodeSignature`。子进程继承了 pwsh 7 的 `PSModulePath`，5.1 加载不了 `Microsoft.PowerShell.Security`，命令没跑，结果只剩 `status=unknown`。给子进程的环境去掉 `PSModulePath`（Windows 上环境变量名不分大小写，按小写比），5.1 用回自己的模块路径。本机在 pwsh 7 外面跑不会碰到，只有 CI 真跑才暴露。

守它的测试：`apps/desktop/scripts/stage-resources.test.mjs` 的 `authenticode child drops an inherited PSModulePath in any case and keeps the rest`

## Node 25+ 的 `--permission` 断网，要等 socket 的 `error` 事件才看得到（2026-12-20）

`net.connect()` 在 `--permission` 下不同步抛错，拒绝是在随后的 `error` 事件里报 `ERR_ACCESS_DENIED`。探针若在 `connect()` 之后马上打印「通了」，在会断网的 Node 26 上也报「通了」。等 `connect` 或 `error` 二者之一再下结论；不带 `--permission` 时得到的是 `ECONNREFUSED`（端口没人听）。

守它的测试：`apps/desktop/scripts/stage-resources.test.mjs` 的 `network probe reports the connect outcome, not a synchronous success`

## 给 `pnpm run <脚本>` 传参不要加 `--`（2026-12-20）

`pnpm run stage:win -- --node-cache x` 会把 `--` 也传给脚本，脚本的参数解析把它当未知参数。pnpm 直接把 `run <脚本>` 后面的参数传过去，不需要 `--`。

没有测试守：说的是命令怎么敲。

## 助手记证据不改 `workspace_status` 的摘要，光看状态变没变发现不了（2026-12-17）

看板最初只在 `projectDigest`、球权、审批纪元、失效证据数、文件数变了才重取证据。e2e 里助手记了一条证据，看板没出来：记证据不动这五项。做法：宿主推送来了就连证据一起强制重取（证据只能经宿主的写工具记，这些调用都会推送）；低频核对只负责发现用户手改文件，那种情况摘要和失效数一定会变。`board.test.ts` 的「宿主推送时连证据一起重取」守着。

守它的测试：`apps/desktop/src/worker/board.test.ts` 的 `宿主推送时连证据一起重取：记证据不改状态摘要，光看状态发现不了`

## 调试 e2e 的间隔类参数：用环境变量调到极端，才能证明走的是哪条路（2026-12-17）

看板有推送和低频核对两条刷新路。把核对间隔调到 10 分钟（`NEXTEDA_BOARD_POLL_MS=600000`），测试里看到更新就只可能来自推送；调到 500 ms 再改文件，看到失效就只可能来自核对。默认间隔下两条路谁起作用分不清，去掉哪一条测试都可能还过。同理页面重载后的「新端口先收最近一份」要在 10 分钟间隔下测，否则下一次核对会把数据补上。

没有测试守：说的是测试怎么写。

## 看板卡片按标题找，不要按文字筛（2026-12-20）

读取中每张卡都写着「正在读取工程状态…」，`getByRole("article").filter({ hasText: "工程状态" })` 一次筛出三张，Playwright 报 strict mode violation（#280 第一次 Windows CI）。`e2e/host.spec.ts` 的 `boardCard(page, 标题)` 按卡里的 `h2` 标题精确匹配。

没有测试守：说的是测试怎么写（`host.spec.ts` 的 `boardCard`）。

## 发给界面的工具参数：文字抹了密钥，附带的对象还带着（2026-12-18）

工具调用事件同时带参数的 JSON 文字和参数对象（界面要对象写摘要）。第一版只对文字做了密钥抹除，对象原样发出，单测「参数里的密钥在发出去的文字里被抹掉」当场失败。对象没法原样抹：做法是抹除前后文字不一样（说明里面有密钥）就**不发对象**，界面退回只写动作名。凡是同一份数据发两种形式的，抹除要对每种形式都做，测试要对整条消息的 JSON 搜密钥，不要只搜其中一个字段。

守它的测试：`apps/desktop/src/worker/agent-session.test.ts` 的 `参数里的密钥在发出去的文字里被抹掉`（对整条消息搜密钥）

## marked 把行内 HTML 切成一串 `html` 词法单元，测试不能靠「过滤掉尖括号」判断安全（2026-12-18）

`<b>粗</b>` 在 `marked` 里是 `html("<b>")`、`text("粗")`、`html("</b>")` 三个单元。渲染器对 `html` 一律输出原文当文字，React 会转义成 `&lt;b&gt;`。测试里最初用正则把 `&lt;…&gt;` 删掉再找标签，删掉的恰好是被转义的文字，剩下的碎片还让断言误报。做法：断言渲染结果里**真正的标签名**（没被转义的 `<tag`）只属于我们自己生成的那一组，且没有任何 `on*` 属性（`Markdown.test.ts` 的 `realTags`）。

守它的测试：`apps/desktop/src/renderer/chat/Markdown.test.ts` 的 `原始 HTML（块级和行内）一律当文字显示，不会变成标签`

## 测试和从别的程序里启动的应用都在用用户真实的数据目录（2026-12-23）

只读项目的授权记录由宿主写到用户数据目录（当时是 `%LOCALAPPDATA%\NextEDA\readonly`）。e2e 没把它指到别处时，跑一次测试就往用户真实目录里写一份。从 Claude 桌面应用启动的程序（它是 MSIX 打包的应用，子进程的 AppData 访问会被重定向）在那个目录里改名时报 `EXDEV`，授权写不进去；界面原来把这个错误吞掉，看起来像没反应。

做法：`playwright.config.ts` 把 `NEXTEDA_DATA_DIR` 指到本次测试的临时目录，应用传给宿主；授权没做成时界面写「没有授权成功：<原因>」（用户自己点了不同意不算）。2026-12-25 起 Windows 上的数据目录不在 AppData 里，原因和实测见 [host.md](host.md) 的「打包应用启动的宿主」。

2026-12-26 补：Electron 自己的用户数据目录（设置、加密后的密钥）是另一处，`agent-worker`、`chat-ui`、`host-failure`、`shell` 四个 spec 启动时没给 `--user-data-dir`，读的是跑测试的人真实的设置。CI 上没有设置文件，一直是绿的；设置里的主模型换成 DeepSeek、没填密钥时，试的 4 条全挂，都停在「还不能回答：没填密钥」。

做法：用例都经 `e2e/launch.ts` 的 `launchApp(userData, …)` 启动，目录是必填参数；`biome.json` 不让 spec 直接引 `_electron`。收尾用 `dropUserData`：用例失败时应用还开着，不先关掉删不了目录。

守它的测试：`apps/desktop/e2e/host.spec.ts` 的 `授权记录写不进去：说没有授权成功和原因，可以再点`（用例不直接用 `_electron` 由 `pnpm lint` 拦；`NEXTEDA_DATA_DIR` 是配置）

## Windows 上 `scrollbar-width: thin` 仍带两头的箭头（2026-12-23）

标准属性一设，`::-webkit-scrollbar` 那组就不生效。只给 Electron 的界面用伪元素写滚动条，`::-webkit-scrollbar-button` 设 `display: none`。

没有测试守：要在 Windows 上看界面。

## 窄栏里用 flex 换行排「图标 + 动作 + 结果」会拆成三行（2026-12-23）

`flex-wrap` 下每一块是独立的换行单位。让图标固定在左，动作和结果放进同一个 `flex: 1; min-width: 0` 的文字容器里自然换行。

没有测试守：排版问题，要看界面。

## e2e 一条用例开一个窗口，会在正用电脑的人面前一直闪（2026-12-23）

用户原话：「这个前端的测试非要占我主屏幕吗 闪来闪去好不舒服」。每条用例都起一个真的 Electron，主进程在 `ready-to-show` 时 `win.show()`，窗口跳到最前面，还抢键盘焦点。

做法：`playwright.config.ts` 设 `NEXTEDA_OFFSCREEN_WINDOW=1`，主进程见到它就把窗口放到屏幕外，用 `showInactive()`，不进任务栏；安装包不认这个变量。

不能图省事从头到尾不 `show()`：关了 `backgroundThrottling`，页面也说自己可见，但 `requestAnimationFrame` 每秒只来 1 次。一次 4 步的拖动要 4 秒，「甩一下接着滑」的用例必败，整套也慢得多。

实测（Windows 11，每 30 毫秒查一次系统窗口列表）：

| 做法 | 出现在屏幕上 | 抢焦点 | 动画每帧 |
|---|---|---|---|
| 从不显示 | 没有 | 没有 | 约 1000 毫秒 |
| 放在屏幕外 | 没有 | 没有 | 6.1 毫秒 |

守它的测试：`apps/desktop/e2e/shell.spec.ts` 的 `安全默认、最小预加载桥、CSP 挡外网、没有图时只有居中的对话`（窗口要在屏幕外）

## CSS 的 `details[open] .子元素` 会选中所有内层

嵌套的 `<details>` 里，`.tool[open] .chevron` 连没展开的里层箭头一起转。写成 `.tool[open] > summary .chevron`。

没有测试守：样式选择器写法，要看界面。

## 换默认模型前先看迁移指南的请求要求

Claude Sonnet 5.6 起，思考块之前的 `system`、`tools`、消息变过就回 400。我们的历史折叠和中途授权插件都会变。假网关查不出这类错，单测只能查请求里带没带该带的字段。

守它的测试：`packages/agent-runtime/tests/thinking-binding.test.ts` 的 `会核对前缀的模型、官方地址：让接口丢掉对不上的思考块，带上 beta 头`

## 决定卡上的「改完读回」只能用最后一次改图的（2026-12-26，#375）

- 一个工作副本改过几次图时，按次攒说明会把前一次的开口（单脚网络、未接引脚）当成现状列出来，即使后面已经接好。事件类提醒按次列，状态类只取最后一次。\
  守它的测试：`apps/desktop/src/worker/diff-card.test.ts` 的 `哪个插件说的都排上卡：每次一段，状态只要最后一次的，图从第一次之前到最后一次之后`

## `playwright test <词>` 比的是整条路径，工作区文件夹名也算

2026-12-26 在 `546-agent-roles` 这个工作区里跑 `playwright test roles`，本来只想跑 3 条，结果 8 个文件 52 条全跑了：每个文件的路径里都有「roles」。其中当时没有自己带 `--user-data-dir` 的几个（`agent-worker`、`chat-ui`、`host-failure`、`shell`）读的是本机真实设置，11 条因此失败（设置里选的厂商没有密钥）。

写到文件名：`playwright test e2e/roles.spec.ts`。拿不准时先加 `--list`，它只列不跑。

没有测试守：说的是命令怎么敲（现在的用例都经 `e2e/launch.ts` 启动，读不到本机设置了）。

## 从 popover 菜单里弹模态框，关掉后焦点掉到页面开头（2026-12-26）

项目菜单的按钮原来带 `popoverTargetAction="hide"`，点击处理里又开了模态框。React 在点击事件里同步跑完副作用，`showModal()` 早于菜单收起，记下的「原来的焦点」是菜单里那一项；框关掉时它已经藏起来了，焦点落到 `body`（真窗口实测）。做法：菜单里的动作一律先 `hidePopover()` 再做事，焦点回到点开菜单的按钮（`ProjectMenu.tsx` 的 `closing`，`e2e/host.spec.ts` 有断言）；不用 `popoverTargetAction="hide"`。另外，对话框要在还挂着时 `close()` 再卸载，直接卸载不还焦点。

守它的测试：`apps/desktop/e2e/host.spec.ts` 的 `有一轮在跑时换项目先问：先不换，这一轮照常做完；停下并换，旧项目的对话写着被你停止了；没在跑就不问`

## 导出图里认网络和引脚号

嘉立创导出图里：阻容的引脚号不画，地符号不写名字，引脚线 `M x y h n` 的起点才是接线的那头，网络名是一段自由 `<text>`，锚点在导线上，在文件里紧跟自己那根导线。`noconnect` 属性会被净化删掉，看引脚组里 `c_partid="noconnect"` 的叉。

守它的测试：`apps/desktop/src/renderer/sheet/nets.test.ts` 的 `接线的那头是引脚线的起点，引脚号是线旁边的字，非连接叉读得出`；`apps/desktop/e2e/host.spec.ts` 的 `指着器件说话：引脚和网络与真实网表一处不差；发出去的话带着它，输入框上看得见、能去掉`

## 内联 SVG 的宽高别写百分比

宽高是百分比的内联 SVG，页面上任何地方的排版一变，浏览器就把它整张重排一遍：1000 个器件的图（约 5 万个节点）里，输入框多一行字要 78–179 ms，写死像素后 1–2 ms。`contain: strict` 加在哪一层都不管用（本机实测）。画布改大小时在 `ResizeObserver` 里改 `width`、`height` 属性（`SheetCanvas.tsx`，`e2e/host.spec.ts` 有断言）；不用 `style`，图里不许有 `style=`（恶意 SVG 那条测试查这个）。

守它的测试：`apps/desktop/e2e/host.spec.ts` 的 `指着器件说话：引脚和网络与真实网表一处不差；发出去的话带着它，输入框上看得见、能去掉`

## 一轮里发给窗口的新消息要进重放，不然刷新就丢（2026-12-29）

Worker 比页面活得久。刷新后的窗口只靠 `hello.running.replay` 摆回在跑的一轮，所以 `AgentSession` 里凡是改变这一轮画面的消息都走 `sendInTurn`，直接 `send` 的刷新后就没了。只在窗口本地改状态的操作（比如答决定卡）也要记一条。`agent-session.test.ts`「窗口重载时一轮还在跑」直接比刷新前后两份状态，新加消息时往里添一步。

守它的测试：`apps/desktop/src/worker/agent-session.test.ts` 的 `并行的工具、子助手、整理、说明：步骤、耗时和调用编号都一样，之后的结果接得上`、`开着的卡、答过的卡、宿主撤回的卡：在这一轮里各出现一次，右边的图一样`

## 界面翻译宿主的原话，测试要去宿主代码里找这句话（2026-12-30，#588）

界面按想象中的字段名和句子写，自己造的数据全过，接上真宿主一条都对不上：原来的检查页读 `signerTrust`、`openDefeaters`，宿主给的是 `integrity`、`requirements`；`staleReason` 只认两句，别的英文直接露给用户。例子要照宿主的原话写，并且让测试去读那份 Rust 源码，宿主改了说法就失败；字段靠真窗口接真宿主的用例守。

守它的测试：`apps/desktop/src/renderer/board/labels.test.ts` 的 `宿主说「%s」：翻成人话，而且宿主现在还是这么说`；`apps/desktop/e2e/host.spec.ts` 的 `检查页：用户手改了证据绑定的文件，核对后标黄失效`

## 关在框里、什么都不许连的页面，还能用 WebRTC 把东西送出去（2026-12-31，#579）

`sandbox="allow-scripts"` 加 `connect-src 'none'`，`fetch`、图片、预连接、跳转都拦得住，`RTCPeerConnection` 拦不住：给它一个 `turn:` 地址，它就去连，登录名里能写任何内容。`webrtc 'block'` 这条策略 Electron 45 不认，`setWebRTCIPHandlingPolicy("disable_non_proxied_udp")` 只管 UDP，走 TCP 的 TURN 照样连得上（都实测过）。做法：窗口的会话设一个连不上的代理，加上那条 UDP 策略，两样缺一样都漏（`main/plugin-page.ts` 的 `keepOffline`）。测「出不去」要在本机真开端口数连接，看页面自己报的错没有用。

守它的测试：`apps/desktop/e2e/host.spec.ts` 的 `插件的页面：联不上网、碰不到窗口、跳不走，只能用自己的只读工具，也只能读交给它的文件`

## 收着的 `<details>` 里也别先画好（2027-01-01）

`<details>` 收着时里面看不见，但元素照样在页面上、照样占内存。一场 2000 步的对话，每步的参数和结果都先画好，页面进程占 2.4 GB、刷新要 2.4 秒；打开过才画，191 MB、0.13 秒（本机实测）。会重复很多次的折叠内容用 `chat/Fold.tsx`，里面的写成函数。

守它的测试：`apps/desktop/src/renderer/chat/Steps.dom.test.ts` 的 `收着的步骤不画里面的：点开才有每一步，再点开才有参数和结果；收回去还留着`

## 抹密钥要一段文字一段文字地抹，别对整份 JSON 抹（2027-01-01，#546）

把状态转成 JSON、对整串文字抹密钥、再解析回来，两头都会错：密钥里有引号或反斜杠时，JSON 里是转义过的写法，认不出来，原样发给窗口；全是数字的密钥碰巧和某个时间戳或用量一样时，数字被换成字，JSON 就解析不了。做法是解析时逐个字符串抹（`worker/workflows.ts` 的 `view`）。

守它的测试：`apps/desktop/src/worker/workflows.test.ts` 的 `流程文件里写了密钥：列给窗口看的里面没有`

## 自己写的原因，别再交给翻译报错的函数（2027-01-01，#546）

`explainModelError` 靠关键词猜对方的原话是什么意思。步骤没做完的原因有两种：请求模型时出的错，和运行时自己写的中文。两种都交给它，「同一个操作（psu_connect）连续失败了」里有 `connect`，用户看到的是「连不上 DeepSeek」。出错的地方打上标记（`StepState.error`），只翻译带标记的。

守它的测试：`apps/desktop/src/worker/workflows.test.ts` 的 `没做完但不是模型出错：原样说，不按模型的错去猜`

## 窗口测试里，助手开了项目不等于界面知道（2027-01-01，#546）

`NEXTEDA_PROJECT_DIR` 只把文件夹交给助手进程，界面的「当前项目」还是空的：凡是看有没有项目才显示的东西（换项目前先问、只读标记、流程页）都按没开项目走，测试过了也说明不了真实情况。要测这些，就从界面打开：换掉 `dialog.showOpenDialog`，点「打开项目文件夹」，再点信任。

守它的测试：`apps/desktop/e2e/workflows.spec.ts` 的 `关掉应用再打开：从没跑完的里接着看，做过的不重做`

## 让人同意的那一页，内容和摘要要来自同一次读文件（2027-01-01，#546）

流程的同意页拿「上次核对」的步骤给人看，却拿「刚重读」的摘要去同意：中间文件改过，人看到的是旧的，同意的是新的。凡是「看过才准」的页面，看的和同意的一起取、一起传，不分两处拼。

守它的测试：`apps/desktop/src/renderer/flow/Flows.dom.test.ts` 的 `跟着项目来的：同意前没有「开始跑」；开始时带上同意的那一份；文件又变了要再看`

## 连点的第二下会落在刚换上来的按钮上（2027-01-01，#546）

「停一下」按完，同一个地方就成了「接着跑」；「停止」按完就成了「发送」。双击的第二下隔 0.1 到 0.2 秒，界面早换好了，于是停了又跑、写了一半的话被发出去。按钮换人但位置不动的地方，在外层用 `src/renderer/once.ts` 的 `firstClickOnly` 挡掉第二下（看 `event.detail`，键盘按的是 0，不受影响）。Playwright 里要用 `dblclick({ delay })` 才有第二下；连着两次 `click()` 每次都算第一下，测不出来。

守它的测试：`apps/desktop/src/renderer/chat/Composer.dom.test.ts` 的 `流程在跑：输入框锁着并说怎么解开，提交不出去，按钮停的是流程；停下来就解开`

## 会自己收起来的地方，里面的模态框要挂到 `body` 上（2027-01-01，#546）

流程页会因为来了新图翻走，确认卡会因为助手要人决定而让位，两处都用 `hidden` 收着、不卸载。从里面打开的 `<dialog>` 跟着 `display: none`，眼睛看不见了，却还是模态的：整个窗口点哪儿都没反应。用 `createPortal(…, document.body)` 挂到最外面；React 的事件照样冒泡到原来的组件。

守它的测试：`apps/desktop/src/renderer/chat/Composer.dom.test.ts` 的 `流程在问你，助手也有一件要你决定：先答助手的，流程那张写了一半的意见留着`
