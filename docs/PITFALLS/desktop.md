# 桌面端踩坑

## Electron 45 不再在安装时下载二进制（2026-12-08）

`electron` 包从某个版本起去掉了 `postinstall`，`pnpm install` 后 `node_modules/electron/dist` 是空的，第一次运行 `electron` 时才下载。所以：

- 不用在 `pnpm-workspace.yaml` 的 `onlyBuiltDependencies` 里放行 `electron`，放了也没有脚本可跑。
- 离线机器或要提前备好时，手动跑 `node apps/desktop/node_modules/electron/install.js`。
- CI 第一次启动 Electron（e2e）时会下载，时间算在那一步里。
