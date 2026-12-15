# Rust 工程宿主

## 只按名字挡 `.git`、`.nexteda` 挡不住 NTFS 别名

#222 审查时在 Windows 11 的 C: 盘实测：`NEXTED~1/state.json`、`GIT~1/config`、`.git::$INDEX_ALLOCATION/config` 都能读到保留目录里的文件（与 Git CVE-2019-1352 同类）。8.3 短名是否存在取决于卷设置（`fsutil 8dot3name query`），同机 D: 盘就没有。只比较大小写和去掉尾部点、空格不够：副本里放一个名为 `GIT~1/hooks/pre-commit` 的文件，转正就会写进 `.git/hooks`。

做法：路径首段在盘上存在、且含 `~` 或 `:` 时，`canonicalize` 取真实长名再判保留（`workspace.rs` 的 `ensure_not_reserved_alias`）。测试要先探测短名是否存在，不能假设。

## 多个只读宿主共用一份缓存

只读缓存按项目路径哈希放在应用缓存目录，两个 MCP 客户端以只读模式打开同一项目时共用它。「读全文件取最大编号再追加」不加锁，4 线程 × 25 条会出现重复的证据 id 和审计 seq。写之前先在缓存目录的 `lock` 文件上持排他锁。

## 宿主往工程根目录写 `.gitignore`，交付物被静默排除

#222 的受管模式首次打开会在根目录生成忽略 `artifacts/` 的 `.gitignore`。实测：用户 `git add -A` 时这份文件被一起提交，`artifacts/board.gbr` 却没进暂存区，没有任何提示，用户以为制造文件已经提交。成熟工具（KiCad、cargo）只在用户主动初始化或新建时写根目录的忽略文件。

做法：只在宿主自己的目录里放 `.nexteda/.gitignore`（内容 `*`，同 pytest、venv），不碰根目录。老版本生成过的根目录 `.gitignore` 宿主不去改，由用户处理。

## 拉起 Node 进程插件：`--permission` 在 Node 24 不拦网络，Electron 已不能当 Node 用

#233 调研时在 Windows 11 实测：`node --permission -e "require('net').connect(9,'127.0.0.1')"`，Node 24.24 得到 `ECONNREFUSED`（连接真的发了出去），Node 26.15 得到 `ERR_ACCESS_DENIED`。网络默认拒绝要 Node 25 起才有（`--allow-net` 自 v25.0.0）。另外 `apps/desktop/electron-builder.yml` 关了 `runAsNode` fuse，关掉后 `ELECTRON_RUN_AS_NODE=1` 不再生效，`child_process.fork` 直接报错，所以 Rust 宿主不能借 Electron 二进制跑 JS 插件。

做法：随安装包带官方 Node 26 LTS，拉起时加 `--permission`，只放开插件目录、输入目录的读权限和本次输出目录的读写权限；输出目录要先建好，且同时给读、写权限，否则 `ERR_ACCESS_DENIED`。这是 Node 官方说的「安全带」，不是防恶意代码的沙箱。详见 [原理图审查规则包](../原理图审查规则包.md#24-运行时与形态实测)。
