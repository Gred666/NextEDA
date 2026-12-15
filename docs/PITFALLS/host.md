# Rust 工程宿主

## 只按名字挡 `.git`、`.nexteda` 挡不住 NTFS 别名

#222 审查时在 Windows 11 的 C: 盘实测：`NEXTED~1/state.json`、`GIT~1/config`、`.git::$INDEX_ALLOCATION/config` 都能读到保留目录里的文件（与 Git CVE-2019-1352 同类）。8.3 短名是否存在取决于卷设置（`fsutil 8dot3name query`），同机 D: 盘就没有。只比较大小写和去掉尾部点、空格不够：副本里放一个名为 `GIT~1/hooks/pre-commit` 的文件，转正就会写进 `.git/hooks`。

做法：路径首段在盘上存在、且含 `~` 或 `:` 时，`canonicalize` 取真实长名再判保留（`workspace.rs` 的 `ensure_not_reserved_alias`）。测试要先探测短名是否存在，不能假设。

## 多个只读宿主共用一份缓存

只读缓存按项目路径哈希放在应用缓存目录，两个 MCP 客户端以只读模式打开同一项目时共用它。「读全文件取最大编号再追加」不加锁，4 线程 × 25 条会出现重复的证据 id 和审计 seq。写之前先在缓存目录的 `lock` 文件上持排他锁。

## 宿主往工程根目录写 `.gitignore`，交付物被静默排除

#222 的受管模式首次打开会在根目录生成忽略 `artifacts/` 的 `.gitignore`。实测：用户 `git add -A` 时这份文件被一起提交，`artifacts/board.gbr` 却没进暂存区，没有任何提示，用户以为制造文件已经提交。成熟工具（KiCad、cargo）只在用户主动初始化或新建时写根目录的忽略文件。

做法：只在宿主自己的目录里放 `.nexteda/.gitignore`（内容 `*`，同 pytest、venv），不碰根目录。老版本生成过的根目录 `.gitignore` 宿主不去改，由用户处理。
