# Rust 工程宿主

每一条末尾写「守它的测试」，没有的写「没有测试守」和原因；`docs/PITFALLS/check.mjs` 在 CI 里核对。

## 只按名字挡 `.git`、`.nexteda` 挡不住 NTFS 别名

#222 审查时在 Windows 11 的 C: 盘实测：`NEXTED~1/state.json`、`GIT~1/config`、`.git::$INDEX_ALLOCATION/config` 都能读到保留目录里的文件（与 Git CVE-2019-1352 同类）。8.3 短名是否存在取决于卷设置（`fsutil 8dot3name query`），同机 D: 盘就没有。只比较大小写和去掉尾部点、空格不够：副本里放一个名为 `GIT~1/hooks/pre-commit` 的文件，转正就会写进 `.git/hooks`。

做法：路径首段在盘上存在、且含 `~` 或 `:` 时，`canonicalize` 取真实长名再判保留（`workspace/paths.rs` 的 `ensure_not_reserved_alias`）。测试要先探测短名是否存在，不能假设。

守它的测试：`crates/host/src/lib.rs` 的 `reserved_dirs_reject_ntfs_stream_and_short_name_aliases`（只在 Windows；短名那一半要卷开着 8.3 才走得到）

## 多个只读宿主共用一份缓存

只读缓存按项目路径哈希放在应用缓存目录，两个 MCP 客户端以只读模式打开同一项目时共用它。「读全文件取最大编号再追加」不加锁，4 线程 × 25 条会出现重复的证据 id 和审计 seq。写之前先在缓存目录的 `lock` 文件上持排他锁。

守它的测试：`crates/host/src/lib.rs` 的 `readonly_sessions_sharing_a_cache_never_duplicate_evidence_ids_or_audit_seqs`

## 宿主往工程根目录写 `.gitignore`，交付物被静默排除

#222 的受管模式首次打开会在根目录生成忽略 `artifacts/` 的 `.gitignore`。实测：用户 `git add -A` 时这份文件被一起提交，`artifacts/board.gbr` 却没进暂存区，没有任何提示，用户以为制造文件已经提交。成熟工具（KiCad、cargo）只在用户主动初始化或新建时写根目录的忽略文件。

做法：只在宿主自己的目录里放 `.nexteda/.gitignore`（内容 `*`，同 pytest、venv），不碰根目录。老版本生成过的根目录 `.gitignore` 宿主不去改，由用户处理。

守它的测试：`crates/host/src/lib.rs` 的 `managed_init_ignores_runtime_dir_from_inside_and_leaves_root_alone`

## 拉起 Node 进程插件：`--permission` 在 Node 24 不拦网络，Electron 已不能当 Node 用

#233 调研时在 Windows 11 实测：`node --permission -e "require('net').connect(9,'127.0.0.1')"`，Node 24.24 得到 `ECONNREFUSED`（连接真的发了出去），Node 26.15 得到 `ERR_ACCESS_DENIED`。网络默认拒绝要 Node 25 起才有（`--allow-net` 自 v25.0.0）。另外 `apps/desktop/electron-builder.yml` 关了 `runAsNode` fuse，关掉后 `ELECTRON_RUN_AS_NODE=1` 不再生效，`child_process.fork` 直接报错，所以 Rust 宿主不能借 Electron 二进制跑 JS 插件。

做法：随安装包带官方 Node 26 LTS，宿主拉起 Node 插件前（要联网的也一样，它的请求由宿主外的程序代发）读 `node --version`，低于 25 就拒绝启动（开发机可设 `NEXTEDA_ALLOW_NODE_NETWORK=1` 放行，宿主会告警，#228）；拉起时加 `--permission`，只放开插件目录、输入目录的读权限和本次输出目录的读写权限；输出目录要先建好，且同时给读、写权限，否则 `ERR_ACCESS_DENIED`。这是 Node 官方说的「安全带」，不是防恶意代码的沙箱。详见 [原理图审查规则包](../原理图审查规则包.md#24-运行时与形态实测)。

守它的测试：`crates/host/src/plugin_launch.rs` 的 `a_node_plugin_needs_a_node_that_denies_the_network`；`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_refuses_network_none_node_plugins_on_node_before_25`

## 每次调用的目录不能靠环境变量或工作目录传给常驻插件

#233 方案初稿让宿主经环境变量 `NEXTEDA_RUN_DIR` 把运行目录传给插件，并设为插件进程的工作目录。这只在每次调用起一个进程时成立：MCP 进程插件是常驻的，环境变量和工作目录在拉起时就定了；`eda-jlceda` 还把新版 CLI 约 65 s 的签名比对缓存在进程里，不能每次重起。Windows 11 本机实测：子进程以某目录为工作目录时，父进程 `shutil.rmtree` 该目录报 `WinError 32`，子进程退出后才删得掉，所以运行目录做了工作目录，清理旧运行就会失败。Node `--permission` 的 `--allow-fs-write` 也只在拉起时给。

做法：插件进程的工作目录固定为插件目录，运行目录逐次经 `tools/call` 的 `_meta["io.nexteda/runDir"]` 传（PR #248）；常驻 Node 插件的写权限因此只能放开到本插件的 `runs/<plugin_slug>/`，不是单次运行目录（#233 第 3 步实现）。

守它的测试：`crates/host/src/plugin_process.rs` 的 `plugins_get_a_scrubbed_env_and_their_own_dir_as_cwd`；`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_proxies_pinned_process_plugin_tools`

## 2026-07-28 协议下服务端不能再向客户端发请求

rmcp 3.13 的 `ProtocolVersion::LATEST` 是 `2026-07-28`，宿主的 `get_info` 没钉版本，官方 TS SDK v2 会直接用这个版本、不发 `initialize`，客户端信息和能力放在每个请求的 `_meta` 里。此时 `elicitation/create` 这类服务端请求会被 rmcp 的 `enforce_outbound_request` 拒掉（`-32600 server-to-client requests are not allowed on protocol 2026-07-28 or later`），要改成返回 `InputRequiredResult`、等客户端带 `inputResponses` 和 `requestState` 重试（SEP-2322）。能力判断也不能用 `Peer::supported_elicitation_modes`：它只读握手信息，新协议下恒为空；用 `RequestContext::client_capabilities()`。`requestState` 由客户端原样带回，必须验完整性（`RequestStateCodec`）并绑定工具名和参数。

守它的测试：`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_modern_promote_uses_input_required_and_a_sealed_request_state`

## 客户端超时后服务端仍会写盘

TS SDK v1 请求默认 60 s 超时，超时后客户端发 `notifications/cancelled`、向自己的用户报失败，但服务端的处理函数照样跑完。#243 原型实测：人审 3 s、客户端 2 s 超时，不检查取消令牌时人随后点「同意」，改动照样写进工程（S7）。做法：等人时用 `ctx.ct.run_until_cancelled` 一收到取消就停等，提交在第一次写盘前再查一次取消；客户端侧给需要人审的调用放宽超时（内置运行时 15 分钟）。

守它的测试：`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_promote_is_not_written_after_the_client_cancels_the_call`；`packages/agent-runtime/tests/mcp-client.test.ts` 的 `cancels the host call when the turn is aborted or the review outlasts the timeout`

## 变异对照跑完要重新编译再用二进制

在源码里临时去掉某个检查跑 `cargo test`，再把源码改回来，`target/debug/nexteda-host.exe` 仍是变异版，直到下一次构建。#243 实测时拿它做客户端联调，「不声明能力」一项返回了不该有的 `InputRequiredResult`。恢复源码后先 `cargo build` 再用二进制。

没有测试守：说的是操作顺序，不是代码行为。

## 先查路径再按路径读文件，插件可以在中间把它换成链接

#248 读运行文件时先逐段 `symlink_metadata` 查链接和重解析点，再 `fs::read(path)`。运行目录是插件可写的，插件可以在两步之间把一段换成指向运行目录外的联接点或符号链接，宿主就会读出、算出、交给 Agent 运行目录外的文件。随机并发压测 3000 次没有复现，用测试钩子在「检查之后、打开之前」换链接才稳定复现（`runs::tests::a_link_swapped_in_between_check_and_open_is_caught_on_the_handle`）。

做法：先打开文件，再用这个句柄取最终路径（Windows `GetFinalPathNameByHandleW`、Linux `/proc/self/fd/N`、macOS `fcntl(F_GETPATH)`），与「规范化的运行目录 + URI 各段」比较，不一致就拒绝；读内容、取大小、算 SHA-256 都用同一个句柄。Unix 再加 `O_NOFOLLOW`。路径前面的检查保留，用来给出清楚的报错。

守它的测试：`crates/host/src/runs.rs` 的 `a_link_swapped_in_between_check_and_open_is_caught_on_the_handle`

## 子进程要先进 Job Object 再开跑，否则它起的子进程逃出去

嘉立创 EDA（Electron，一串子进程）这样的程序，只杀起它的那个进程会留下孤儿继续占着文件。Windows 上用带 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Job Object 收整棵树，但标准库的 `Command` 只能在进程跑起来以后再 `AssignProcessToJobObject`，这中间插件起的子进程不在作业里。标准库 stable 也没有 `PROC_THREAD_ATTRIBUTE_JOB_LIST`。做法（同 `process-wrap`）：以 `CREATE_SUSPENDED` 拉起，放进作业，再用 Toolhelp 快照按 pid 找到主线程 `ResumeThread`。作业句柄随宿主进程关闭（含宿主被杀），系统会结束整棵树。Unix 用 `process_group(0)` + `killpg`，宿主被杀时不会连带结束，靠插件读到 stdin EOF 自己退出。

本机实测（#228）：插件的孙进程以某目录为工作目录时删该目录报 `WinError 32`；关闭插件（或直接丢弃句柄、不做优雅关闭）后孙进程结束，目录能删。测试里等孙进程第一次写心跳再判断，别用固定的短延时：变异对照时机器忙，固定 300 ms 会误报。

守它的测试：`crates/host/src/plugin_process.rs` 的 `closing_or_dropping_a_plugin_ends_its_whole_tree`（只守整棵树收得掉。「先挂起再进作业」的时间窗测不出：去掉 `CREATE_SUSPENDED` 它照样通过）

## 清空插件环境变量后只放官方 SDK 的白名单

宿主拉起插件时 `env_clear()`，只放 MCP 官方 TypeScript SDK `DEFAULT_INHERITED_ENV_VARS` 的变量（Windows 12 个，含 `SYSTEMROOT`、`TEMP`；其他平台 6 个），值以 `()` 开头的跳过。Windows 上 Node 等程序缺 `SYSTEMROOT` 会在加密、随机数处出错，所以不能清得一个不剩。名单之外的变量（`ProgramFiles(x86)`、各家 API key）插件都看不到；插件需要的非密钥配置以后由清单声明，不按名字猜哪些是密钥。

守它的测试：`crates/host/src/plugin_process.rs` 的 `plugin_env_keeps_only_the_mcp_sdk_allowlist`；`crates/host/src/plugin_process.rs` 的 `plugins_get_a_scrubbed_env_and_their_own_dir_as_cwd`

## Node `--permission` 按路径字符串比对，8.3 短名和 `\\?\` 前缀都对不上

#228 实测：授权写成 `\\?\C:\...`（Rust `canonicalize` 的结果）时，Node 24 读该目录下的文件报 `ERR_ACCESS_DENIED`；CI 的 Windows 临时目录是 8.3 短名 `C:\Users\RUNNER~1\...`，授权用长名、读取用短名，同样被拒。做法：授权一律用去掉 `\\?\` 前缀的规范长路径，宿主交给插件的路径（脚本路径、`_meta` 里的运行目录、工程根目录）也用同一种写法。

守它的测试：`crates/host/src/plugin_launch.rs` 的 `node_entries_run_under_the_permission_model`

## 宿主的 `tools/list` 不能等插件启动

#228 代理初版让 `tools/list` 先等进程插件启动完（最多 15 s）再返回。已有的 `mcp_stdio_pipelined_read_requests_do_not_stall_behind_large_workcopy` 立刻失败：48 MiB 工作副本并发时，`tools/list` 要在 50 ms 内返回。做法：`tools/list` 只列此刻已经知道、且钉住相符的插件工具（没在运行的插件，列这个版本上次在本机答的，#595）；正在启动的插件起来后若有可暴露的工具，宿主发一次 `notifications/tools/list_changed`，客户端再列一次。调用插件工具和钉住时才等该插件启动。那条并发测试后来改为先等插件启动完再计时，测不到这一条了。

守它的测试：`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_lists_tools_while_a_plugin_is_still_starting`

## 嘉立创 CLI 的后台进程不在插件的作业里

经宿主代理真实调用 `eda-jlceda` 后（#228，`lceda-pro` 4.1.128），本机留着一组 `lceda-pro.exe --owner ...` 进程，父进程是 `WmiPrvSE.exe`：它是经 WMI 拉起的，天然在任何 Job Object 之外。这组进程是 CLI 自己共享的后台服务，在本次调用之前就已存在。宿主不该、也收不到它；关闭插件后要确认的是 `nexteda-eda-jlceda.exe` 及其直接子进程都已结束（实测没有残留）。

没有测试守：要装着嘉立创 EDA 的机器。

## 证据和审计日志的末行可能只写了一半

#368 用真宿主复现：`.nexteda/evidence.jsonl` 末尾截掉 60 字节，或在末尾追加 64 个 NUL 字节（有的文件系统断电后会这样），`nexteda-host mcp --project` 启动就退出，整个工程打不开。写到一半断电、磁盘满、进程被杀都会留下半行。`audit.jsonl` 和只读缓存里的两份走同一个读取函数。

做法（现在在 `chain.rs`）：
- 读取时，最后一个换行之后的字节如果解析不出完整记录，就不算进结果；读取本身从不改文件，因为另一个只读宿主可能正在写那一行。
- 第一次追加之前（受管模式在打开时，只读缓存在持锁写入前）把半行截掉，原样存进同目录的 `<文件名>.torn`（运行目录的 `.gitignore` 不让它进 git），并在审计日志里记一条 `repair_jsonl_tail`，写明丢了多少字节、存在哪，宿主的 stderr 也打一行 `nexteda-host warning`。受管模式截完马上记审计，不等整个工作区打开：打开时后面的步骤（如 `state.json` 坏了）失败的话，下次打开末行已经干净，不会再记，这次的截断就没了记录（审查时补，2026-12-23）。
- 末行是完整记录、只缺换行时，补上换行，不截。
- 以换行结尾的坏行（文件中间的坏行，包括半行后面又追加了记录的情况）留在文件里，跳过，并在 `logProblems` 里说明是第几行。#452 之前是报错，整个工程打不开。

守它的测试：`crates/host/src/workspace/tests.rs` 的 `managed_workspace_opens_with_a_torn_last_line_and_appends_after_it`；`crates/host/src/workspace/tests.rs` 的 `readonly_workspace_skips_a_torn_last_line_and_repairs_it_before_appending`

## 记结论时才算文件哈希，检查之后的改动会被当成查过

#430：证据绑定文件的哈希原来在记结论那一刻才算。检查跑完、文件又改了、再记「通过」，记下的是新内容的哈希，这条结论看起来对新设计有效，其实没有工具看过它。真宿主上复现：检查 v1，改成 v2，记 `pass`，收下且不过期。

做法（#452）：宿主在每次调用插件**之前**算一遍交给它的文件的哈希，写进回执；记结论时比的是回执里的哈希。工具运行中文件被改的，只读工具不算数（说不清它读的是哪一版），会写文件的工具按它写完后的内容算。教训：「结论是对哪份内容说的」要在检查时记，不能事后补。

守它的测试：`crates/host/src/evidence_run/tests.rs` 的 `a_file_edited_during_the_check_is_not_covered`；`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_a_tool_pass_must_cite_a_run_that_read_the_current_file`

## 给工具加确认，桌面端 e2e 里调它的地方会一直等

#434 给 `user` 级证据加确认卡后，CI 的 `desktop (windows-latest)` 超时：`e2e/host.spec.ts` 的检查页用例用 `tool()` 记一条 `source: user`，`tool()` 只等工具结果，卡没人点就永远没有结果。当时本地只跑了 `cargo test` 和桌面端单测，没跑 Electron e2e（`desktop (ubuntu-latest)` 也不跑）。

做法：改宿主工具的确认条件时，搜 `apps/desktop/e2e/` 里对这个工具的调用，改成发出去、核对卡片文字、点同意，再等结果；宿主改动也要跑一遍 `pnpm e2e`（`ci-desktop.yml` 在 `crates/host/**` 变化时会跑）。

没有测试守：说的是改确认条件时要一起改哪些测试；`crates/host/**` 变化时 CI 跑桌面端 e2e。

## 逐段查过没有链接，路径仍可能不是写的那个（2026-12-24）

#365 把运行链接换成路径交给插件。Windows 会丢掉名字末尾的点和空格，`report.json.` 打开的是 `report.json`，`.. ` 等于 `..`；逐段 `symlink_metadata` 都查得到、也都不是链接。做法：解析出真实路径，和「规范化的运行根目录 + 链接各段」比较，不一致就拒绝。只查「在不在目录里」不够，因为那样仍会接受改写过的名字。

守它的测试：`crates/host/src/runs.rs` 的 `run_links_that_name_nothing_inside_a_run_fail_the_call`

## 装插件时的压缩包（#447）

- Windows PowerShell 5.1 的 `Compress-Archive` 用 `\` 作压缩包里的分隔符；中文 Windows 上一些工具写 GBK 文件名且不置 UTF-8 标志。解压要两样都认，再做路径检查。\
  守它的测试：`crates/pkg/tests/plugin_install.rs` 的 `every_way_in_installs_a_copy`

## 拿原文去 PDF 里找，按子串比会放过错的数（2026-12-25）

#452 核手册原文时测到的：

- 页上写 `VDD 1.08 3.3 3.6`，引 `VDD 1.08 3.3 3.` 或 `3`，子串都找得到。两头卡在词或数字中间（小数点也算在数字里）的不能算。\
  守它的测试：`crates/plugin-sdk/src/quote.rs` 的 `a_number_or_word_cut_short_does_not_count`
- Unicode 的 NFKC 会把 `10²` 变成 `102`。只折叠列出来的几种等价写法，不做整套归一化。\
  守它的测试：`crates/plugin-sdk/src/quote.rs` 的 `a_superscript_is_not_read_as_a_digit`
- `datasheet_read_text` 的 `textLayer: "garbled"` 是整页的标记，一个字符读不出来就标。SHT4x 手册 16 页里有 5 页这样，正文都读得出来。所以这种页照样找，引文里有读不出的字符才拒。\
  守它的测试：`crates/host/src/evidence_quote/tests.rs` 的 `the_words_are_looked_for_in_what_any_tool_read_there`

## 打包应用启动的宿主，AppData 不是真的 AppData（2026-12-25）

#452 实测：宿主由 MSIX 打包的应用（桌面版 Claude）启动时，在 `%LOCALAPPDATA%` 和 `%APPDATA%` 里：

- 文件改名、覆盖改名、目录改名、建硬链接都失败，错误 17「系统无法将文件移到不同的磁盘驱动器」，同一个目录里也一样。新建、覆盖写、追加正常。
- [微软的说明](https://learn.microsoft.com/windows/msix/desktop/desktop-to-uwp-behind-the-scenes)：新文件存在按应用分开的私有位置，卸载应用时一起删掉。
- 进程自己认不出来：`GetCurrentPackageFullName` 返回 15700「不是打包应用」。
- 用户主目录和 `%LOCALAPPDATA%\Temp` 不受影响。

所以「先写临时文件再改名」的地方全都失败：手册进不了缓存，插件装不上，只读项目的授权记不下来。三样都用真宿主测过，数据目录换到用户主目录下就都正常。别的项目也踩过，丢过用户数据：[crystalline#153](https://github.com/jordiboehme/crystalline/issues/153)、[claude-code#35037](https://github.com/anthropics/claude-code/issues/35037)。

做法：Windows 上的用户数据目录改到 `%USERPROFILE%\.nexteda-data`。新增要长期保存的东西，一律放 `data_dir::default_data_dir()` 下，不要自己拼 `LOCALAPPDATA`。`NEXTEDA_DATA_DIR` 被指回 AppData 时改名仍会失败，报错里写了怎么办。

守它的测试：`crates/host/src/data_dir.rs` 的 `the_default_is_in_the_real_home_whatever_the_environment_says`；`crates/host/src/data_dir.rs` 的 `a_rename_refused_under_appdata_says_where_to_put_the_data`

## 测试拉起宿主，忘了指定数据目录（2026-12-25）

`tool_surface.rs` 拉起 `nexteda-host mcp` 时没设 `NEXTEDA_DATA_DIR`。原来宿主在那里什么都不写，看不出来；#452 给证据加了密钥以后，跑一次测试就在开发者真实的数据目录里建了一把。做法：测试拉起宿主一律设这个变量；CI 跑完测试后检查真实的目录没有被建出来（`ci-core.yml`、`ci-desktop.yml`）。

守它的测试：`.github/workflows/ci-core.yml` 的 `The tests left the user's own data folder alone`

## 拒绝项挡不住所有者改规则（2026-12-25）

#499 给拿着密钥的进程写了「拒绝标记 SID 一切访问」，命令照样拿到了这些进程新起的子进程和线程的 `WRITE_DAC`，改掉规则就能打开。Windows 在看访问规则之前就把 `READ_CONTROL | WRITE_DAC` 给了对象的所有者，拒绝项不起作用；只有规则里有 OWNER RIGHTS（`S-1-3-4`，SDDL 写 `OW`）这一条时，所有者才只拿这一条给的权限。受限令牌里列了用户本人，所以以用户身份运行的受限命令也算所有者。

做法：凡是要挡住同一用户的规则，都同时放一条 `(A;;<只给查询>;;;OW)`，写进程身份的默认规则（`TokenDefaultDacl`）时也一样，否则以后新建的进程和线程又漏掉。测试要用拿不到就算失败的权限去试（`WRITE_DAC`、`READ_CONTROL`），只试 `THREAD_SET_CONTEXT` 之类会被拒绝项挡住的权限，看不出这个洞。

守它的测试：`crates/host/tests/guard.rs` 的 `a_command_cannot_open_the_threads_of_a_process_that_holds_keys`；`crates/host/tests/guard.rs` 的 `what_a_protected_process_started_before_or_after_stays_closed`

## 先起来的子进程不跟着父进程受保护（2026-12-25）

改父进程的规则和默认规则，只管以后新建的对象。Electron 的渲染、GPU、网络进程在第一条命令之前就起来了，规则是当时的默认规则，命令能以读写内存的权限打开它们（Electron 45 实测）。做法：每条命令开跑前顺着进程树把它们补上；树里也有命令自己留下的进程，身份里带标记的不补。父进程号可能被重用，子进程比父进程早启动的不算。

守它的测试：`crates/host/tests/guard.rs` 的 `what_a_protected_process_started_before_or_after_stays_closed`；`crates/sandbox/src/guard.rs` 的 `what_was_started_is_found_down_the_tree_but_not_commands_or_reused_numbers`

## 退出时偶见 `JoinHandle polled after completion`（2026-12-25）

mcp_stdio 并行跑时见过一次，在宿主里没有再复现。下面的机制是读 tokio 源码并用小程序复现的；宿主那一次走的是不是这条路径是推断。tokio 1.54.2 的 `src/io/blocking.rs` 在阻塞任务返回 `JoinError` 时用 `?` 直接返回，状态还停在 `Busy`，同一个读写端再被轮询就 panic。运行时关闭后会这样的只有非强制的阻塞任务：stdin 的读，以及 Windows 上插件子进程管道的读和写（`src/process/windows.rs` 用的是 `Blocking::new`）；stdout 是强制任务，只返回普通错误。十几行程序实测（关掉运行时后在它的上下文里读两次 stdin）：第一次 `task was cancelled`，第二次就是这句 panic。照此，进程退出时看到它只是 stderr 噪声，不影响已经写出的结果，宿主不为它加代码。在运行中的进程里看到它则是另一回事，要查。

没有测试守：tokio 自身在进程退出时的行为，宿主没有为它写代码。

## 测试里再调 cargo，`-p` 会把依赖重编一遍（2026-12-25）

`quotes_stdio`、`supply_stdio` 要先编出宿主旁边的程序。用 `cargo build -p <插件>` 时只选了一个包，依赖的特性集合和外面的 `cargo test` 不同，tokio、rmcp 等全部重编：CI 上一个 76 秒、一个 40 秒，`core (windows-latest)` 因此撞上 15 分钟上限（测试本身全过）。改成 `cargo build --workspace --bin <插件>`，特性一致，直接用编好的。

没有测试守：只影响 CI 耗时，超时上限会显出来。

## 测试起宿主时没给数据目录，会写进用户的主目录（2026-12-26）

打开工程要取签名密钥（`evidence.key`），没有就建一个。`guard.rs` 有一处对照组在命令行里直接起宿主，忘了给 `NEXTEDA_DATA_DIR`，于是在 `%USERPROFILE%\.nexteda-data` 里建了密钥和日志记号。`ci-core` 的「The tests left the user's own data folder alone」抓到了，本机跑看不出来。

- 统一兜底在 `.cargo/config.toml`：`cargo test`、`cargo run` 起的程序和它们再起的程序，默认用 `target/test-data`。自己设了 `NEXTEDA_DATA_DIR` 的照用自己的。
- 要看数据内容的测试仍各用各的临时目录，不要靠这个公用的。
- 不经 cargo、直接运行 `target/debug/nexteda-host`，用的还是真目录。
- Windows 上改 `USERPROFILE` 换不掉默认位置，宿主问的是系统。要复现，临时改 `data_dir.rs` 的 `home_dir()`。

守它的测试：`.github/workflows/ci-core.yml` 的 `The tests left the user's own data folder alone`

## FTS5 `unicode61` 把 `_` 当分词符，且归一化词元不能带 `*` 通配（2026-12-25）

#533 给经验库加数值归一化词元时，SQLite FTS5 默认的 `unicode61` 分词器把 `_` 和 `.` 当成词分隔符：写成 `qv_res_4700_ep3` 会被拆成 `qv`、`res`、`4700`、`ep3`，既可能和普通文本串词，也会受前缀通配干扰；另外 `100 mF`（`em1`）如果用 `"qvcap1000em1"*` 前缀匹配，会误匹配 `10 pF`（`em11`）。

做法：归一化词元一律用纯 ASCII 小写字母数字（如 `qvres4700ep3`、`qvcap1000em7`），查询侧用无 `*` 的精确词元 `"qv..."`，并在切词前遮蔽已提取的数值原文跨度，彻底隔离 `1MΩ`/`1mΩ`、`1MHz`/`1mHz`、`3.3 V`/`3.3 kΩ`。

代价：被认成数值的文字从索引里遮掉，也就没了原来的前缀匹配和大小写不敏感。认错一次，这个词就搜不到了（`6N137` 被当成 6.137 nF，搜不到 `6N137SDM`；`16MHz` 遮掉后搜 `16mhz` 落空）。加新的数值写法时，拿型号和各种大小写各试一遍，和不归一时的结果比，不能只看测试集的命中数。

守它的测试：`plugins/experience-library/tests/experience_search.rs` 的 `value_normalization_positive_and_negative_cases`；`plugins/experience-library/tests/experience_search.rs` 的 `part_numbers_and_everyday_spellings_are_still_found`

## 经验库 `reindex_part` 漏掉测量列，全量重建用相关子查询会退化到 O(N²)（2026-12-25）

#533 复现基线时发现两件事：一是 `reindex_part` 原先只拼了 `conditions`/`symptom`/`cause`/`measurement`，漏了 `voltage`/`load`/`temperature` 三列，导致 `r010` 只写在 `temperature` 里的 `85 °C` 搜不到；二是 `SCHEMA_V1` 的 `records` 表只有条件唯一索引 `records_live`，没有无条件的 `records(part_id)` 索引，v1 → v2 升级如果按 `parts` 逐行做相关子查询，1 万条记录会退化成全表扫描 N 次。

做法：`reindex_part` 补全三列测量条件（忽略 `—`）；v2 迁移新增 `records_part_id` 索引，并用线性三表扫描（`parts`、`channels`、`records` 各扫一遍在内存按 `part_id` 聚合）一次性写入 `search`，1 万条重建实测中位数 256.9 ms。

守它的测试：`plugins/experience-library/tests/experience_search.rs` 的 `value_normalization_positive_and_negative_cases`（只守测量列。重建耗时只有默认忽略的 `benchmark_10k_records_rebuild_and_query` 在量）

## 锁和「是不是新的」要放在一起想（2026-12-26）

- **文件夹是不是新建的，拿到锁以后再问**。先问再拿锁，两个只读会话同时第一次打开同一个工程时，都以为是自己建的，后拿到锁的那个就记一条「文件夹被删过，从头开始」（`log_started_over`），还丢掉防篡改的记忆。CI 上表现为审计记录偶尔多出 2 条或 4 条。\
  守它的测试：`crates/host/src/workspace/logs/tests.rs` 的 `a_cache_another_host_is_just_making_is_new`
- **放锁要主动解锁，不能只靠关文件**。Unix 上正在启动的子进程，在换成自己的程序之前，和宿主共用同一个打开的文件，锁也跟着多留一会儿。这时马上重开工程，会报 `another NextEDA host holds the workspace lock`。用 `HeldLock`，它丢弃时先解锁。\
  守它的测试：`crates/host/src/workspace/tests.rs` 的 `a_closed_project_opens_while_a_starting_child_has_its_lock_file`

## 给插件的文件副本（2026-12-25，#447）

- **副本不能放在插件能写的目录里**。放在 `runs/<slug>/` 下时，插件能在宿主复制途中把文件夹换掉。\
  守它的测试：`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_a_contained_plugin_leaves_nothing_behind`
- **副本放在运行目录里，参数就能点到它自己**。参数指向 `runs` 或 `runs/.input` 时，复制会不停地复制正在写的副本，递归到栈溢出、整个宿主崩掉。按路径跳过放副本的文件夹。\
  守它的测试：`crates/sandbox/src/sandbox.rs` 的 `naming_the_run_folders_or_a_record_hands_over_neither_copies_nor_records`
- **回执要先算原件的哈希，再做副本**。反过来的话，中间被改过的文件会以新哈希记成「检查过」，而插件看到的是旧的。\
  守它的测试：`crates/host/src/plugin_proxy.rs` 的 `a_file_saved_after_the_copy_is_not_reported_as_the_one_checked`
- **回答里把副本路径换回原路径时要看是不是 JSON**。工具的文字常常是整段 JSON，直接填进 `D:\工程` 会让它解析不了。\
  守它的测试：`crates/sandbox/src/sandbox.rs` 的 `a_call_gets_copies_of_what_it_names_and_answers_with_the_callers_paths`

## 无 BOM UTF-16 启发式、GB18030 四字节边界与流式重叠去重（2026-12-25）

#532 扩展 `workspace_read_file` 时遇到三处容易漏掉的边界：

- **NUL 分隔的 C 字符串会被宽松的奇偶 NUL 启发式误判成无 BOM UTF-16LE**：像 `abc\0def\0` 的偶长度二进制文件里，奇字节有 50% 是 `0x00` 且对应偶字节全是可见 ASCII。无 BOM UTF-16 启发式必须要求 ASCII/空白码元占比 `>= 60%`、反向 NUL 占比 `<= 10%`、零 `U+0000` 码元且通过代理对与控制字符校验。\
  守它的测试：`crates/host/tests/file_read.rs` 的 `encoding_detection_bomless_utf16_utf8_bom_and_binary_rejection`
- **GB18030 既非 UTF-8 那样局部自同步，又含 4 字节序列**：首字节 `0x81..=0xFE` 后跟 `0x30..=0x39` 是 4 字节序列（后两字节 `0x81..=0xFE`、`0x30..=0x39`），不能按 GBK 2 字节切；且任意 `< 0x30` 的字节（换行、空格、逗号等）永不作为 GB18030 多字节尾部出现，可作精确重同步锚点；此外每个合法 1/2/4 字节序列严格对应 1 个 Unicode 标量值，可据此精确反推原始 `byteOffset`。\
  守它的测试：`crates/host/tests/file_read.rs` 的 `edge_cases_boundaries_late_gb18030_straddling_search_and_malformed_utf16`
- **变异对照发现两条测试盲区**：一是仅用 PNG / C 字符串（控制字节 > 2%）测二进制拒绝，关掉显式 NUL 检查也会被控制字节阈值掩盖，必须补一条 `> 200` 字节纯 ASCII 内嵌单个 `0x00` 的用例；二是超长单行仅把命中放在 16 KiB 切口处覆盖不到窗口重叠带，必须把一条命中放在 `[next_window_start .. cutoff)` 重叠带内才能测出重复计数。\
  守它的测试：`crates/host/tests/file_read.rs` 的 `encoding_detection_bomless_utf16_utf8_bom_and_binary_rejection`；`crates/host/tests/file_read.rs` 的 `edge_cases_boundaries_late_gb18030_straddling_search_and_malformed_utf16`

## 长单行里的命中一多就平方级（2026-12-26，#555）

- 每个命中都从段头重新量字节偏移、每次查找先把整段剩余转小写：1.6 MB 的一行（40 万个 `kΩ`）调试版搜了 163 秒，改后 0.3 秒。按命中调用的代码只许读到它返回的那个命中为止，偏移从上一个命中接着量。

守它的测试：`crates/host/tests/file_read.rs` 的 `a_long_line_full_of_matches_is_searched_in_one_pass`

## 把插件关进 AppContainer（2026-12-25，#447）

- **没登记过的容器起不了进程**：`CreateProcess` 报「找不到指定的文件」（错误 2），看着像路径写错，其实缺 `CreateAppContainerProfile`。登记要留下注册表项和 `%LOCALAPPDATA%\Packages\<名字>`，不删就越积越多：头一版按插件目录起名、等卸载才删，跑测试留下了 41 个。现在一次启动一个，结束就删，强杀的靠文件锁认出来补删。\
  守它的测试：`crates/host/tests/sandbox.rs` 的 `a_container_is_removed_with_its_owner`；`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_a_contained_plugin_leaves_nothing_behind`
- **目录授权别写给容器**。写给容器的规则会一直留在目录上，同一个插件在另一个项目里也拿得到。改成写给由目录算出的能力 SID，启动时只给这次该有的能力。读和改用两个能力：插件更新后从能改变成只读，旧规则留着也不起作用。\
  守它的测试：`crates/host/tests/sandbox.rs` 的 `the_container_alone_keeps_the_plugin_to_what_it_was_given`
- **删容器会失败**：文件夹被别的程序开着时（刚结束的进程、杀毒软件），`DeleteAppContainerProfile` 返回 `0x80070020`。头一版没看返回值，照样删了登记文件，这个容器就再也没人清。现在重试几次，还不行就留着登记文件，下次打开工程再删。副本文件夹同理。\
  守它的测试：`crates/sandbox/src/sandbox/windows.rs` 的 `a_container_in_use_when_its_owner_ends_is_removed_later`
- **测试里别直接杀掉装了插件的宿主**：它的数据目录是临时的，测试一结束就没了，留下的容器没有下一个宿主来清。关掉标准输入、等它自己退出。\
  没有测试守：说的是写测试时怎么收尾。
- LPAC 里 Node 报 `WSAStartup: (10107)`，要加 `registryRead`；即使加了，`os.userInfo()` 也会报错。\
  没有测试守：我们用的是普通 AppContainer，不是 LPAC（对比见 [进程插件宿主](../进程插件宿主.md)）。
- 容器里的 Node 用管道起子进程会一直卡住，不报错，所以 `--permission` 不能去掉。\
  守它的测试：`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_an_installed_plugin_cannot_get_out_of_its_permissions`（只在 Windows；去掉 `--permission` 时它卡住不结束）

## 提升工作副本前查「复核过没有」，要按副本的内容查（#437）

工作副本改过的东西在提升之前不在工程里，按工程文件判，复核过旧内容的记录一条都不过期，提醒永远不出；反过来，在副本上记的结论按工程判全是过期的。做法：带 `runId` 列证据，用副本顶替工程里的同名文件（记证据时用的同一个 `checked_tree`），电路对象的指纹也要从副本读。

守它的测试：`crates/host/src/workspace/carry/tests.rs` 的 `listing_on_a_copy_judges_what_a_promote_of_it_would_leave_valid`

## 核签名时，最该防的是没有签名（#579，#581）

- **只在「文件里有签名」时才核，等于没核**：占了网站的人把签名去掉就行。要记住这个来源签过名，之后没签名的一律不收。\
  守它的测试：`crates/pkg/tests/market_signed.rs` 的 `a_market_once_signed_is_never_taken_without_its_signature`
- **吊销要先单独存下，再核别的**。头一版先核整份目录，不过就退回上次存的那份，而那份用当时的旧名单核：密钥刚被吊销，标记反而一直在。名单也不能按目录各存一份，不然换个目录拿旧名单来就又认了。\
  守它的测试：`crates/pkg/tests/market_signed.rs` 的 `a_revoked_publisher_loses_the_badge_everywhere_and_the_market_goes_on`
- **版本号只许变大，偷了密钥的人就能写一个最大的把维护者锁在外面**。签它的密钥被吊销后，那份不再拿来比。\
  守它的测试：`crates/pkg/tests/market_signed.rs` 的 `nothing_is_installed_from_a_copy_whose_signing_key_was_revoked`

## 几个宿主同时开着时，锁文件和写到一半的文件（#588）

- **Windows 上，别人锁着的文件读不了**（报 os error 33）。锁之前想确认它不是链接，只看文件信息，不要顺手读内容，否则第二个宿主起不来。Linux、macOS 上没事，本机测不出来。\
  守它的测试：`crates/evidence/tests/store.rs` 的 `many_can_ask_for_the_key_at_once`（在 Windows 的 CI 上才抓得到）
- **读的一方不拿锁，写的一方就要先写完再改名**。原地写时，别人可能读到半个文件，签名自然对不上，好好的结论被说成「改过」。\
  守它的测试：`crates/evidence/tests/store.rs` 的 `a_record_being_written_is_no_broken_one`

## 应用被杀后，Linux 上的宿主会晚一点才放开项目（2027-01-01，#546）

Windows 上 node 起的子进程跟着它一起结束，锁当场就放。Linux 上没有这一层：宿主等到标准输入断开才收尾，先关插件、再放 `.nexteda/lock`。这段时间里新起的宿主报 `another NextEDA host holds the workspace lock`，客户端只看到 `MCP error -32000: Connection closed`。CI 的 Ubuntu 上实测 4 次，都在 10 ms 左右，宿主自己退出，没有一直占着。插件不肯退时，`SHUTDOWN_GRACE` 要等几轮、每轮 3 秒，锁会多占几秒；这种情况没有实测，macOS 也没有。

做法：杀掉应用再开同一个项目的测试，先等旧宿主的进程自己没了，限 10 秒，超了算失败，不要盲目重试。宿主拿锁时现在不等，撞上了重新打开项目就好。

守它的测试：`testcases/lib/workflow.test.mjs` 的 `the host of a killed application stays`

## Linux 上刚写好的程序，马上运行会说「Text file busy」（2027-01-02）

一个测试把宿主和 `nexteda-pkg` 复制到临时文件夹再运行。同一个测试进程里的测试是并排跑的：别的测试正好在复制的那一刻启动子进程，子进程会带着那个还开着、能写的文件一起走，直到它自己 `exec`。这段时间里 Linux 不让运行这个文件（`os error 26`），宿主退出，客户端只看到空的一行。CI 上偶尔碰到一次，2027-01-02 的 Ubuntu 上就是这样，前后都没改过它。Windows 没有这条规矩，本机测不出来。

做法：要在测试里放一个可以运行的文件，让另一个进程去写（`install -m 755`），自己的进程从不打开它来写；等它退出再运行。重试只会把它藏起来。

守它的测试：`crates/host/tests/mcp_stdio.rs` 的 `mcp_stdio_an_uninstall_that_deletes_a_key_asks_first`

## Linux Landlock + seccomp-bpf 进程插件沙箱踩坑（2027-01-02，#616）

在 WSL2 Debian 13（Linux `6.18.33.2`，Landlock ABI v7，`CONFIG_X86_X32_ABI=y`）实测官方 Linux Node `v26.15.1`、Python `3.13.5` 与 `nexteda-wasm` 时抓到五处实坑：

- **Node 26 内置 OpenSSL 启动必读 `/etc/ssl/openssl.cnf`**：Landlock 返回 `EACCES` 时 Node 直接以退出码 13 崩溃（`BIO_new_file: Permission denied`）。系统只读白名单必须显式包含 `/etc/ssl/openssl.cnf`（跟随符号链接到真实文件），绝不放行 `/etc/ssl/private`。\
  守它的测试：`crates/host/tests/sandbox_linux.rs` 的 `all_five_official_node_plugins_run_inside_linux_sandbox`
- **`seccompiler 0.5.0` 默认 BPF 不拦 x86_64 x32 位且单过滤器仅一种动作**：实测 `syscall(0x40000000 + SYS_socket, AF_INET, SOCK_STREAM, 0)` 直接绕过默认 `seccompiler`；且同时需要 `ENOSYS`（`clone3`）与 `EPERM` 时要叠装两条共 207 指令的过滤器并突破 115 依赖上限。改用纯 `libc` 单条 88 指令统一 BPF，原生以 `BPF_JGE 0x4000_0000` 拒绝 x32 并用内存 BPF 解释器覆盖 ABI 2/5/7 全部跳转偏移。\
  守它的测试：`crates/sandbox/src/sandbox/linux.rs` 的 `seccomp_filter_enforces_all_abi_tiers_and_jump_offsets`；`crates/host/tests/sandbox_linux.rs` 的 `the_linux_container_alone_keeps_the_plugin_to_what_it_was_given`
- **只测 `UdpSocket::bind` 抓不到漏禁 `SYS_socket`**：因为 `SYS_bind` 也会拦住它；攻击者可以直接 `socket(AF_INET, SOCK_DGRAM, 0)` + `sendto()` 不经 `bind`/`connect` 外发 UDP。变异对照时发现该盲区，探针必须单独测未绑定原生 UDP。\
  守它的测试：`crates/host/tests/sandbox_linux.rs` 的 `the_linux_container_alone_keeps_the_plugin_to_what_it_was_given`
- **`PR_SET_PDEATHSIG(SIGKILL)` 绑在 `fork` 线程而非进程上**：Tokio 工作线程退出时会误杀仍在运行的插件。Linux 必须经进程级常驻线程（`nexteda-linux-spawner`）拉起插件并在 `pre_exec` 复核 `getppid()`。\
  守它的测试：`crates/host/src/plugin_process.rs` 的 `closing_or_dropping_a_plugin_ends_its_whole_tree`
- **Node `fs.copyFileSync`（libuv）与 Rust `std::fs::copy` 会调 `fchmod`**：把 `SYS_fchmod` 一并拉黑会导致审图插件（`review-schematic`）及任何复制文件的插件报 `EPERM: operation not permitted, copyfile`。实测确认 Linux 内核拒绝在 `O_PATH` 句柄上调 `fchmod`（返回 `EBADF`），且 Landlock 阻断打开白名单外文件，因此保持封禁按路径的 `chmod`/`fchmodat`/`fchmodat2` 并仅放行不带 `S_ISUID|S_ISGID` 位的 `fchmod(fd, mode)` 即可在保证 `evidence-ed25519.key` 等白名单外文件零暴露的前提下兼容标准文件复制。\
  守它的测试：`crates/host/tests/sandbox_linux.rs` 的 `the_linux_container_alone_keeps_the_plugin_to_what_it_was_given`；`crates/host/tests/sandbox_linux.rs` 的 `all_five_official_node_plugins_run_inside_linux_sandbox`
- **WSL2 `/mnt/*`（9p `drvfs`）无 inode 缓存**：`landlock_add_rule` 用 `O_PATH` 绑定的内核 inode 对象与 `execve` 后重新 `open()` 分配的不是同一个，Landlock 会对白名单内路径仍返回 `EACCES`。原生 Linux 文件系统（ext4/tmpfs/xfs/overlayfs）与 WSL2 ext4 路径无此问题。\
  没有测试守：WSL2 9p 驱动行为，CI 在原生 ext4 上运行。
