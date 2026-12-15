# Rust 工程宿主

## 只按名字挡 `.git`、`.nexteda` 挡不住 NTFS 别名

#222 审查时在 Windows 11 的 C: 盘实测：`NEXTED~1/state.json`、`GIT~1/config`、`.git::$INDEX_ALLOCATION/config` 都能读到保留目录里的文件（与 Git CVE-2019-1352 同类）。8.3 短名是否存在取决于卷设置（`fsutil 8dot3name query`），同机 D: 盘就没有。只比较大小写和去掉尾部点、空格不够：副本里放一个名为 `GIT~1/hooks/pre-commit` 的文件，转正就会写进 `.git/hooks`。

做法：路径首段在盘上存在、且含 `~` 或 `:` 时，`canonicalize` 取真实长名再判保留（`workspace.rs` 的 `ensure_not_reserved_alias`）。测试要先探测短名是否存在，不能假设。

## 多个只读宿主共用一份缓存

只读缓存按项目路径哈希放在应用缓存目录，两个 MCP 客户端以只读模式打开同一项目时共用它。「读全文件取最大编号再追加」不加锁，4 线程 × 25 条会出现重复的证据 id 和审计 seq。写之前先在缓存目录的 `lock` 文件上持排他锁。
