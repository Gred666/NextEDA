# 桌面端踩坑

## Electron 45 不再在安装时下载二进制（2026-12-08）

`electron` 包从某个版本起去掉了 `postinstall`，`pnpm install` 后 `node_modules/electron/dist` 是空的，第一次运行 `electron` 时才下载。所以：

- 不用在 `pnpm-workspace.yaml` 的 `onlyBuiltDependencies` 里放行 `electron`，放了也没有脚本可跑。
- 离线机器或要提前备好时，手动跑 `node apps/desktop/node_modules/electron/install.js`。
- CI 第一次启动 Electron（e2e）时会下载，时间算在那一步里。

## 安装包里不能借外壳跑 Node 脚本（2026-12-08）

`electron-builder.yml` 的 fuses 关了 `runAsNode`。之后给安装包里的 `NextEDA.exe` 设 `ELECTRON_RUN_AS_NODE=1` 也不会当 Node 跑，而是再开一个 NextEDA 窗口（实测）。所以 mock 核心只在开发和 `out/` 里可用，主进程在 `app.isPackaged` 时拒绝 `--core=mock`，安装包也不带 `mock-core.js`。以后真要在安装包里跑脚本，用独立的可执行文件，不要靠外壳。

## Node 直接跑 `.ts` 会先按 CommonJS 解析（2026-12-08）

`apps/desktop/package.json` 没写 `"type"`。Node 24 跑带 `import` 的 `.ts` 时先按 CommonJS 解析失败、再按 ES 模块重解析，并在 stderr 打 `MODULE_TYPELESS_PACKAGE_JSON` 警告。单测要直接跑的入口（mock 核心）用 `.mts`。不改 `"type"`：那会把主进程产物一起变成 ES 模块。同样的原因，这类入口从生成的 `src/protocol/generated/index.ts` 只做类型导入；要用 `RpcErrorCode` 这类值时，自己写值、用 `typeof` 标注类型，让编译器和生成物核对。

## `node -e <脚本> --version` 打印的是 Node 版本（2026-12-08）

`-e` 后面的 `--version` 仍被 Node 当成自己的选项。测试里用 `node -e` 冒充核心时，参数整组由测试给，`probeVersion` 不再自动追加 `--version`。
