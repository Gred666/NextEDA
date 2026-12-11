# 桌面端踩坑

## Electron 45 不再在安装时下载二进制（2026-12-08）

`electron` 包从某个版本起去掉了 `postinstall`，`pnpm install` 后 `node_modules/electron/dist` 是空的，第一次运行 `electron` 时才下载。所以：

- 不用在 `pnpm-workspace.yaml` 的 `onlyBuiltDependencies` 里放行 `electron`，放了也没有脚本可跑。
- 离线机器或要提前备好时，手动跑 `node apps/desktop/node_modules/electron/install.js`。
- 第一次启动 Electron 时才下载，下载时间会算进 Playwright 单条测试的 30 s 超时：慢网下第一条 e2e 直接超时（2026-12-08 在 WSL Debian 上实测 1.7 min 后失败，下好后重跑 1.9 s 通过）。所以 `ci-desktop` 和新机器都先单独跑 `node node_modules/electron/install.js`。

## 安装包里不能借外壳跑 Node 脚本（2026-12-08）

`electron-builder.yml` 的 fuses 关了 `runAsNode`。之后给安装包里的 `NextEDA.exe` 设 `ELECTRON_RUN_AS_NODE=1` 也不会当 Node 跑，而是再开一个 NextEDA 窗口（实测）。所以 mock 核心只在开发和 `out/` 里可用，主进程在 `app.isPackaged` 时拒绝 `--core=mock`，安装包也不带 `mock-core.js`。以后真要在安装包里跑脚本，用独立的可执行文件，不要靠外壳。

## Node 直接跑 `.ts` 会先按 CommonJS 解析（2026-12-08）

`apps/desktop/package.json` 没写 `"type"`。Node 24 跑带 `import` 的 `.ts` 时先按 CommonJS 解析失败、再按 ES 模块重解析，并在 stderr 打 `MODULE_TYPELESS_PACKAGE_JSON` 警告。单测要直接跑的入口（mock 核心）用 `.mts`。不改 `"type"`：那会把主进程产物一起变成 ES 模块。同样的原因，这类入口从生成的 `src/protocol/generated/index.ts` 只做类型导入；要用 `RpcErrorCode` 这类值时，自己写值、用 `typeof` 标注类型，让编译器和生成物核对。

## `node -e <脚本> --version` 打印的是 Node 版本（2026-12-08）

`-e` 后面的 `--version` 仍被 Node 当成自己的选项。测试里用 `node -e` 冒充核心时，参数整组由测试给，`probeVersion` 不再自动追加 `--version`。

## fuses 关了 `--inspect`，`--remote-debugging-port` 仍然有效（2026-12-08）

`EnableNodeCliInspectArguments` 只管 Node 的 `--inspect` 一类参数。安装包里的 `NextEDA.exe` 加 `--remote-debugging-port=9334` 启动，照样打开 Chromium 的调试端口，Playwright 能用 `connectOverCDP` 连上渲染层截图、读控制台（实测）。这是看安装包界面的办法；它不是新的权限边界：能给程序加启动参数的人本来就能以同一用户跑任意程序。

用 CDP 连上后不要立刻 `reload()`：初次 `loadFile` 还没完成时重载会让它以 `ERR_ABORTED` 失败，主进程按「界面加载失败」退出（实测一次）。窗口在 `ready-to-show` 之前不显示，用户按不到重载，所以只影响调试工具；探测脚本等 `load` 事件即可。

## 核心的事件会先于 `turn/start` 的回复到渲染层（2026-12-09）

mock 回复 `turnId` 的那一行后面紧跟着 `item/started`（`startTurn` 同步调剧本，剧本先发 `item/started` 再等第一个间隔）。主进程在同一个数据块里逐行处理：事件立刻 `webContents.send`，请求的回复要等 Promise 在微任务里兑现、再经 `ipcMain.handle` 回给渲染层，所以渲染层先收到事件、后拿到 `turnId`。这是读 `session.ts` 和 mock 的发送顺序得出的，没有单独打点实测；真核心也可能这样。归并器因此先把发出的一轮记成 `turnId: null`，同一线程只有一轮在跑，这时来的新编号就是它的（`thread.test.ts` 有一条专门测）。不要按 `turnId` 等回复到了才收事件，会丢掉第一个条目。

## 输入法选字时的回车不是发送（2026-12-09）

中文输入法里按回车是确认候选词，`keydown` 照样触发 `Enter`。按回车发送时要判断 `event.nativeEvent.isComposing`，否则拼音没上屏就把半截输入发出去了（MDN `KeyboardEvent.isComposing`）。

e2e 里可以用 CDP 模拟组字：`Input.imeSetComposition` 开始组字，再用 `Input.dispatchKeyEvent` 按回车，页面收到的 `keydown` 是 `Enter`、`isComposing` 为 `true`；`Input.insertText` 上屏。`e2e/session-ui.spec.ts` 有一条这么测：去掉判断后这条失败（组字中的「gai」被发了出去），加上后通过（2026-12-09 实测）。Playwright 的 `keyboard.insertText` 不走组字，测不出这个问题。真输入法没在本机装着试过。

## 系统缩放 150% 时截图默认就是 1.5 倍（2026-12-09）

这台开发机的 Windows 显示缩放默认 150%。Electron 跟着系统缩放，不加参数截出来的「1 倍」图其实是 1.5 倍：1440×900 的窗口截成 2160×1350。截 1 倍要显式加 `--force-device-scale-factor=1`（真 1 倍是 1440×900），截 1.5 倍加 `--force-device-scale-factor=1.5`。留证据时写上图的像素尺寸，一眼能对出倍数。

## 行数说明里别把顺序 PR 叫堆叠（2026-12-09）

#54 正文里写「再拆就是第三层堆叠」，不对：先合一半、再基于 `main` 开下一半是顺序 PR，不算堆叠。堆叠指一个 PR 以另一个没合入的 PR 分支为 base。以后超 400 行要说明时，只拿「拆开后哪一半测不了、演示不了」当理由，不拿堆叠层数当理由。

## Windows 上 `git worktree remove` 删不掉装过依赖的工作区，固定用一个工作区（2026-12-09）

根因：pnpm 在 Windows 上用 junction（目录联接）把依赖链进 `node_modules`，`git worktree remove` 删不掉含 junction 的目录，报「Directory not empty」。工作区登记已经撤掉，文件夹却留下一半。Claude Code 的安全检查不让 agent 用 `rm -rf` 删这种目录，每次只能请用户手动清。

做法：不再给每个 PR 新开工作区。桌面端固定用一个开发工作区（`D:/Resonance-claude-verify`），新 PR 在里面 `git fetch` 后 `git switch -c claude/<issue>-<名> origin/main`，`node_modules` 直接复用，也省了每次重装。已有的工作区不用了，先 `git worktree remove`，删不干净的文件夹报给用户清，agent 自己不删。

## 按用户安装的目录名来自包名，不是 productName（2026-12-09）

`nsis.oneClick` 默认开、`perMachine: false` 时，electron-builder 的安装目录名走 `getWindowsInstallationDirName(appInfo, false)`，直接用包名去掉符号：`@nexteda/desktop` 装成 `%LOCALAPPDATA%\Programs\@nextedadesktop`，用户数据目录是 `%APPDATA%\@nexteda\desktop`（Electron 拿整个包名当路径，`/` 成了一层目录）。`productName` 只管快捷方式和卸载项的名字。在 `electron-builder.yml` 里用 `extraMetadata.name` 给安装包换一个干净的包名，安装后用户数据在 `%APPDATA%\nexteda`；开发时的包名不用动，`electron .` 和 `pnpm dev` 的用户数据仍在 `%APPDATA%\@nexteda\desktop`，两边不混（2026-12-09 在本机看过这两个目录）。

## 切视图别卸载对话页，`hidden` 属性会被 `display` 盖掉（2026-12-09）

核心的事件、审批和断开都由 `Conversation` 里的 `useEffect(() => listen(bridge))` 订阅。顶栏切到核验页时如果卸载它，退订后核心发来的事件就丢了，切回来一轮对话缺条目。所以对话页一直挂着，只是隐藏。

隐藏用 `hidden` 属性时要注意：浏览器默认的 `[hidden] { display: none }` 优先级低，容器自己写了 `display: flex` 就盖掉了它，页面照样显示。`App.module.css` 里给 `.page[hidden]` 另写了 `display: none`。以后要订阅核心消息的组件，订阅放在不会卸载的地方（`App` 或 store 初始化），不要放在会被切走的页面里。


## 多个 Electron 窗口并行时，输入法组字的 e2e 会失败，e2e 一次只开一个窗口（2026-12-09）

#109 的 Windows 作业里，`session-ui.spec.ts` 的「输入法组字时的回车不发送，上屏后回车才发」连着两次失败：`Input.insertText` 之后输入框是「gai改 R1」，组字的「gai」没被替换成「改 R1」，而是被提交了。本机复现：只跑这一条，`--repeat-each=6 --workers=6`，在 origin/main（没有 #109 的改动）上两轮各失败 2 条和 1 条，所以不是 #109 引入的，是同时开几个窗口造成的。原因按现象推断为窗口焦点被别的窗口抢走、组字状态在失焦时被提交；没有抓焦点事件实测。

做法：`playwright.config.ts` 设 `workers: 1`。改后本机整套 16 条连跑 3 次都通过（各约 30 s，原并行约 16 s），只跑这一条 `--workers=1 --repeat-each=10` 全过。之前 13 条的时候并行也过了 CI，是窗口重叠少碰巧没撞上，不是没有问题。

## 合并前先等全部 CI，分支规则只拦 trailer 检查（2026-12-09）

`main` 的分支规则只把「标题和提交 trailer」设为必需检查，所以其他 CI（core、desktop、sidecar）还没跑完时，GitHub 也允许合并。#86 就是在 core（Windows）还在跑的时候合进去的，结果没出事，但这是碰巧。自己合并前先跑 `gh pr checks <号> --watch`，全部通过再 `gh pr merge <号> --squash --match-head-commit <SHA>`。


## 合并报 base branch policy prohibits：先查 `statusCheckRollup`（2026-12-09）

`gh pr merge` 报 `base branch policy prohibits the merge`，而界面上检查都是绿的，别干等重试。先看 `gh pr view <号> --json statusCheckRollup`：必需检查里如果有一次**后创建**的 `CANCELLED` 运行（例如推送后又触发了一次，前一次被取消），会被算成失败。对那次被取消的运行 `gh run rerun <运行号>`，等它通过就能合；干等或反复重试没用。

## Playwright 启动的 Electron 页面被钉在亮色，改 `nativeTheme` 传不到页面（2026-12-10）

现象：#115 截暗色图时，在 `_electron.launch()` 起的窗口里用 `app.evaluate` 设 `nativeTheme.themeSource = 'dark'`，主进程读回 `shouldUseDarkColors: true`，页面里 `matchMedia('(prefers-color-scheme: dark)').matches` 仍是 `false`，`light-dark()` 取的还是亮色值，截出来的「暗色」图是亮的（实测）。

原因：Playwright 给它管的页面默认做了 `prefers-color-scheme` 的媒体模拟，值是 `light`（`colorScheme` 选项的默认值），Electron 的页面也一样。模拟优先于系统和 `nativeTheme`，所以主进程那边怎么切，页面都不跟。用 `pnpm dev` 加 `--remote-debugging-port`、再 `connectOverCDP` 连上的页面没有这层模拟，跟系统走。

做法：要看暗色，在页面上显式模拟：`await page.emulateMedia({ colorScheme: 'dark' })`（或者 CDP 的 `Emulation.setEmulatedMedia`，`features: [{ name: 'prefers-color-scheme', value: 'dark' }]`）。这只换渲染层；主进程设的窗口底色和系统画的窗口按钮（`titleBarOverlay`）不在页面截图里，要核对它们的颜色值看 `theme.test.ts`。e2e 想测「系统切暗色后整窗跟着变」时，不能只靠 `nativeTheme`，要同时模拟页面的媒体查询。

## e2e 别和 mock 的流式时间抢时机（2026-12-10）

现象：`session-ui.spec.ts` 的「中途取消」偶发失败，点「取消」时审批卡已经出来了（#129 本机整套跑一次失败一次，单跑 4 次都过）。

原因：测试等第一个字出现就点取消，可 mock 的方案条目只流 0.4 s 就结束、紧接着发审批。Playwright 点按钮前要等元素稳定、可点，机器一忙就超过 0.4 s，取消落到了审批之后。这是测试和时间赛跑，不是界面的问题。

做法：给 mock 加一个确定的状态，而不是加重试或放宽断言。输入带「卡」字时，mock 把条目流出一半后停 60 s（可被取消打断），测试等到半截文字出现再点取消，取消必然落在流式当中。改后整套连跑 5 次都过。以后测「某个状态期间的操作」，都先让 mock 停在那个状态。

## 输入法组字的 e2e 别点击输入框，只给 DOM 焦点（2026-12-10）

现象：#130 rebase 后整套连跑 5 次，第 5 次「输入法组字时的回车不发送」失败，输入框是「gai改 R1」，和上面「多个 Electron 窗口并行」那条一样，但这时已经是 `workers: 1`。

根因（实测）：测试用 `field.click()` 聚焦。点击是真鼠标事件，会把 Electron 窗口激活成系统前台（`BrowserWindow.isFocused()` 为 `true`）；之后只要桌面上别的窗口拿走焦点，Windows 就把正在组的字提交掉。用临时用例复现：组字中让主进程新开一个窗口抢焦点，用 `click()` 聚焦的 3 次全失败；改用 `field.focus()`（只给 DOM 焦点，`isFocused()` 为 `false`）的 3 次全过。CDP 的 `Emulation.setFocusEmulationEnabled` 挡不住这个（也试过，照样失败）。上面那条「多窗口并行」的推断是对的，`workers: 1` 只是去掉了测试自己开的窗口，挡不住开发机上别的程序。

做法：组字类测试用 `locator.focus()`，不用 `click()`。核对过没有弱化：把 `isComposing` 的判断删掉后，这条照样失败（「gai」被发了出去）。

