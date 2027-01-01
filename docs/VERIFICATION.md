# NextEDA v2 验证命令与实测口径

只记录当前 v2 主干实际可执行的验证命令；v0 历史验证记录保存在 Git tag `archive/v0-legacy`。

## 一、Rust 后端与插件（`ci-core`）

CI 里分成两个并行任务：`core` 跑 Rust 测试和清单核对，`core lint` 跑格式、Clippy 和两组 Node 测试。合在一起时 Windows 会撞上 15 分钟上限（2026-12-25）。

```powershell
# docs/PITFALLS 每一条写着守它的测试（文件和测试名都在），或写明为什么没有（`core lint` 任务）：
node docs/PITFALLS/check.mjs
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
# MCP 工具面快照门禁（#235，随 cargo test 跑；要 PATH 上有 node；有意改工具面时更新见 插件规范.md「工具面快照门禁」）：
# cargo test --locked -p nexteda-host --test tool_surface   以及各 Rust 插件的 --test tool_surface
cargo run --locked --quiet -p nexteda-host -- --version
node scripts/build-plugins.mjs   # 把自家插件按发布时的样子拼到 target/plugins，用 Rust 写的 WASM 插件在这时编译
cargo run --locked --quiet -p nexteda-host -- plugins target/plugins
# 跨进程标准 MCP stdio 服务（集成测试 mcp_stdio 会自动拉起真实二进制验证）：
# nexteda-host mcp --project <dir> [--plugins target/plugins] [--readonly] [--review-timeout-secs <n>] [--plugin-call-timeout-secs <n>] [--plugin-idle-secs <n>] [--eager-plugins]
# 转正、收回交接权、钉住工具的人工确认（#243）新旧两条协议路径都在 mcp_stdio 里跑：
cargo test --locked -p nexteda-host --test mcp_stdio promote
cargo test --locked -p nexteda-host --test mcp_stdio need_the_human
# 用户数据目录：默认位置不跟着环境变量走、包含它的文件夹不当工程打开（后者跑真宿主）：
cargo test --locked -p nexteda-host data_dir
cargo test --locked -p nexteda-host --test data_dir
# 跑完任何测试，真实的 %USERPROFILE%\.nexteda-data 都不该因此多出东西；CI 上查它没有被建出来
# 本机经验库插件（#371 / #595，独立 Layer-2 进程插件 `nexteda.experience`）：存储层单测、150 题检索基准、工具面快照，和经真实宿主的确认（双协议）、并发、强杀、备份恢复、损坏、旧库迁移测试（测试自己用临时的 NEXTEDA_DATA_DIR，不碰本机的库）：
cargo test --locked -p nexteda-experience
cargo test --locked -p nexteda-host --test experience_stdio -- --nocapture

# 用户装的插件：两个来源、坏一个只停它自己、限制规则（#447，跑真宿主）：
cargo test --locked -p nexteda-host --test user_plugins
# 从文件夹、zip（本机的和网址）安装（拒绝项、取消、重复、同时装两个；装好的经真宿主调用要 node 22.13+）：
cargo test --locked -p nexteda-pkg --test plugin_install
cargo test --locked -p nexteda-pkg --test install_and_run
# WASM 插件（#585）：运行时给什么、不给什么，样例从打包到经宿主回答（要 rustup target add wasm32-wasip1）：
cargo test --locked -p nexteda-wasm
cargo test --locked -p nexteda-pkg --test wasm_plugin
# 插件请宿主起电脑上的程序（#579）：找哪个、怎么结束；经真宿主整条走一遍（要 node）：
cargo test --locked -p nexteda-run
cargo test --locked -p nexteda-host --test programs_stdio
cargo test --locked -p nexteda-host --test workcopy_stdio     # 插件改工作副本，做成了才写回
# 确认卡：插件管理服务只在人同意后安装和更新（新旧两条 elicitation 协议）：
cargo test --locked -p nexteda-host --test mcp_stdio plugin_manager
# 插件市场：目录格式、钉住、旧目录和断网（#449；真管理进程里装、更新、回放见上一行）：
cargo test --locked -p nexteda-pkg --test market
# 签了名的目录：去掉、改掉、换掉签名都不采用，吊销的密钥不再算数：
cargo test --locked -p nexteda-pkg --test market_signed
# 安装包带来的插件，和签名让插件能叫什么：
cargo test --locked -p nexteda-pkg --test seed_cache
# 插件背书的格式、签名和离线命令（#579）：
cargo test --locked -p nexteda-plugin-sdk endorsement
cargo test --locked -p nexteda-pkg --lib endorsement
cargo test --locked -p nexteda-pkg --test endorsement_cli
# 撤下清单经真宿主：已开的会话撤掉工具、旧文件放回仍停用、启动时自己读目录：
cargo test --locked -p nexteda-host --test mcp_stdio withdrawn
# 上架检查：`market-check` 不收自检没过的，闭源的照收（要 Node 22.13+）：
cargo test --locked -p nexteda-pkg --test plugin_test a_market
# 共用签名库（RFC 8032、DSSE 测试向量，弱公钥）和凭据程序；`--ignored` 那条会在真的系统凭据库里存一把假密钥再删掉：
cargo test --locked -p nexteda-crypto-ed25519 -p nexteda-cred
cargo test --locked -p nexteda-host --test credentials_cli
# 命令护栏与系统沙箱（`crates/sandbox`，#595；仅 Windows 跑真进程真权限，`--ignored` 的两条要联网、要写系统凭据库，CI 单独跑）：
cargo test --locked -p nexteda-sandbox
cargo test --locked -p nexteda-host --test guard
# 刚发布的版本：默认不替换已装的，点了才装：
cargo test --locked -p nexteda-host --test mcp_stdio first_day
# 插件合规命令与样例插件（#236）；给任意插件目录单独跑：nexteda-host plugin test <目录>
cargo test --locked -p nexteda-pkg --test plugin_test
# 工具钉扎：摘要算法固定，输入格式放宽后要人重新同意：
cargo test --locked -p nexteda-host --test pin_digest_golden
# 装上的插件越权（联网部分要 PATH 上是 Node 25+，设 NEXTEDA_REQUIRE_NETWORK_BLOCK=1 强制）：
cargo test --locked -p nexteda-host --test mcp_stdio cannot_get_out -- --nocapture
# 装来的插件读工程只拿到副本：换路径、不交记录、中途换成链接、数量上限、残留清理（已迁入 crates/sandbox）：
cargo test --locked -p nexteda-sandbox sandbox::
# 系统容器（只有 Windows）：不靠 Node 也挡得住什么，先在容器外跑一遍作对照；取消、超时、崩溃、宿主被杀后不留东西：
cargo test --locked -p nexteda-host --test sandbox
cargo test --locked -p nexteda-host --test mcp_stdio leaves_nothing_behind
# 开关、卸载、更新在开着的工程里和重启后生效，含调用进行中停用：
cargo test --locked -p nexteda-host --test mcp_stdio an_open_project
cargo run --locked -q -p nexteda-host -- plugin-check <文件夹|zip|https 地址>
# 插件运行目录与 nexteda://run/... 资源（#233 第 2 步）：
cargo test --locked -p nexteda-host --lib runs
cargo test --locked -p nexteda-host --lib datasheets      # 宿主本地手册缓存、并发锁、子进程流式与取消清理（零网络依赖）
cargo test --locked -p nexteda-pkg --lib net_fetch        # SSRF/重定向/超时/大小上限（本机假服务器，不访问外网）
cargo test --locked -p nexteda-pkg --lib web_call         # 代插件联网：名单、跳转、内网、上限、代填密钥和签名、只向写明的地址提交（同上；真的网页在 CI 用 mcp_stdio gets_a_page_from_the_web -- --ignored，带密钥的用 with_its_users_key，会在系统凭据库里存一把假密钥再删掉）
cargo test --locked -p nexteda-pkg --test system_proxy   # 下载和插件联网走系统代理：账号、按名字和 IP 拒内网、没有证书不发请求（本机假代理，不联网）
cargo test --locked -p nexteda-pkg --test fetch_cli       # nexteda-pkg fetch-check / fetch-https 真实 CLI
cargo test --locked -p nexteda-host --test architecture_guard # 宿主内核依赖白名单与源码架构红线（#595）
cargo test --locked -p nexteda-host --test mcp_stdio datasheet
cargo test --locked -p nexteda-host --test mcp_stdio run_files
# 工作副本上的结论随转正生效（#357）
cargo test --locked -p nexteda-host --lib carry
cargo test --locked -p nexteda-host --test carry_stdio
# measurement / user 证据要人确认（#434）
cargo test --locked -p nexteda-host --lib attest
cargo test --locked -p nexteda-host --test attest_stdio
# 桌面端检查页用例里点确认卡（先 cargo build -p nexteda-host；在 apps/desktop 下跑）：
pnpm exec electron-vite build && pnpm exec playwright test host.spec -g 检查页和物料页

# 插件工具参数里的 nexteda://run/... 链接换成真实路径（#365；PATH 上要有 node 22.13+）：
cargo test --locked -p nexteda-host --lib run_links
cargo test --locked -p nexteda-host --test mcp_stdio run_links
# 真机「导出 → 审图」：经宿主从嘉立创导出，把返回的链接直接交给 schreview_run（要本机嘉立创 CLI，先 cargo build -p nexteda-eda-jlceda；NEXTEDA_EDA_PROJECT 指向放 .eprj3 的文件夹，只读它的临时副本）：
NEXTEDA_EDA_PROJECT=<工程文件夹> cargo test --locked -p nexteda-host --test mcp_stdio live_an_export -- --ignored --nocapture
# 每次插件调用的宿主回执（#452）：记什么、运行中改动、取消、超时、崩溃、并行、不写文件的插件：
cargo test --locked -p nexteda-host receipt
# 工具的「通过」要对得上回执（#452、#430）：编造的运行、失败的运行、改过的文件和产物、工作副本、旧记录：
cargo test --locked -p nexteda-host --lib evidence_run
cargo test --locked -p nexteda-host --test mcp_stdio a_tool_pass
# 手册的「通过」要在工具读那份手册的输出里找得到原文（#452、#579）：错页、改一个数、半个数、换一份 PDF、扫描页、缓存里没有、助手自己写进参数的话；会编译手册插件，用真 MCP 进程跑：
cargo test --locked -p nexteda-plugin-sdk quote
cargo test --locked -p nexteda-host --lib evidence_quote
cargo test --locked -p nexteda-host --test quotes_stdio
# 证据和审计改过看得出来（#452）：凭空加一条、改一个字节、截尾、整条链重算、换密钥、换电脑、半行、旧记录：
cargo test --locked -p nexteda-host --lib seal
cargo test --locked -p nexteda-host --lib chain
cargo test --locked -p nexteda-host --lib logs
cargo test --locked -p nexteda-host --test attest_stdio written_past_the_host
# 结论和回执各自签名（#588）：伪造、改过、抄自别的工程、删掉、两个分支合并、同事签的要用户确认：
cargo test --locked -p nexteda-evidence
cargo test --locked -p nexteda-host --lib conclusions
cargo test --locked -p nexteda-host --lib evidence_run
cargo test --locked -p nexteda-host --test attest_stdio colleague
# 哪些还有效、代替、需求对照、重做步骤；交付包签名和收的人核对（要有 python3，没有就跳过那一半）：
cargo test --locked -p nexteda-host --lib judge
cargo test --locked -p nexteda-host --lib bundle
# 检查页：宿主的原话翻成人话，并且宿主现在还这么说；真窗口接真宿主：
pnpm -C apps/desktop exec vitest run src/renderer/board src/renderer/stage src/worker/board.test.ts
# 进程插件的环境清理、工作目录、进程树回收（宿主拉起进程插件；PATH 上要有 node，没有就跳过）：
cargo test --locked -p nexteda-host --lib plugin_process
# 进程插件入口解析与 Node --permission 授权（PATH 上要有 node 22.13+，没有就跳过）：
cargo test --locked -p nexteda-host --lib plugin_launch
# 宿主拉起并代理进程插件：钉住门控、转发与运行目录、崩溃重启、取消、超时、旧 Node 拒绝（PATH 上要有 node 22.13+，没有就跳过；Node 25 前测试自己设 NEXTEDA_ALLOW_NODE_NETWORK=1）：
cargo test --locked -p nexteda-host --test mcp_stdio -- proxies cancels refuses_network
# 通用插件宿主三原语（#595）：plugin-data 跨项目持久目录、confirm 宿主代转人工确认、packs 只读资料包挂载（跨进程真宿主 + Node --permission）：
cargo test --locked -p nexteda-host --test plugin_primitives_stdio
# 经宿主代理真实调用 eda-jlceda（要本机嘉立创 CLI，先 cargo build -p nexteda-eda-jlceda）：
cargo test --locked -p nexteda-host --test mcp_stdio live_eda -- --ignored --nocapture
# eda-jlceda 只开宿主工作副本 .nexteda/workcopy/<runId>/ 下的工程，别的路径在开会话前就拒绝（#228、#232）：
cargo test --locked -p nexteda-eda-jlceda --lib host_workcopy
cargo test --locked -p nexteda-eda-jlceda --test mcp_server outside
node --test "plugins/eda-jlceda/tests/*.cjs"
# 画原理图的规划、写后比对与 MCP 全链路（mock CLI，不需要嘉立创，#232 PR 4b）：
cargo test --locked -p nexteda-eda-jlceda --lib schematic
cargo test --locked -p nexteda-eda-jlceda --test mcp_server draw
node --test "plugins/pack-mcu-hardware-skills/tests/*.test.mjs"
node --test "plugins/pack-schematic-review/tests/*.test.mjs"
node --test "packs-trial/pack-jlceda-behaviors/tests/*.test.mjs"
cargo run --locked -q -p nexteda-host -- plugins packs-trial   # 试用包清单与哈希；不在 plugins/，默认不加载
# 纯 Rust 双引擎手册参数抽取进程插件（pdfplumber + hayro，零外部 DLL，含跨进程 MCP stdio 与冲突/扫描/坏字形切图测试）：
cargo test --locked -p nexteda-datasheet
# 器件选型检查（#372，docs/器件选型.md）在上一条里：tests/selection_tests.rs 覆盖四类选型错误与正确记录不误报
# 库存和价格插件（测试替宿主回答，不联网）；编成 WASM 经真宿主走一遍是宿主的 --test supply_stdio
cargo test --locked -p nexteda-supply-jlcpcb
```

### 验收测试用例运行器（#255，`ci-core` 的 `testcases` 任务）

```bash
cargo build --locked -p nexteda-host -p nexteda-wasm -p nexteda-run  # 运行器经真实宿主调用插件
node --test "testcases/lib/*.test.mjs"                       # 运行器自身：判定口径、退出码、宿主确认只放行点名的插件
node --test "testcases/*/*.test.mjs"                         # 各用例自带的判定逻辑与回归/变异测试
# 用例 1 审仓库里那份真实导出的双层板（#234）：10 PASS + 3 FAIL + 6 UNVERIFIED，退出码 1；没过的 3 项和原因见用例 1 的 README；case.test.mjs 在上一行里就会核对这个结果
NEXTEDA_CASE1_EXPORT=testcases/01-mcu-sht40-board/fixtures/export node testcases/run.mjs 1 --offline --out testcases/.out
node testcases/run.mjs 06 --offline --out testcases/.out    # 单跑用例 6（四层板受控阻抗，#301）：6 PASS + 1 UNVERIFIED（SI-005 实板 TDR）
node testcases/run.mjs all --offline --out testcases/.out    # 全部用例的离线部分，退出码非零即有失败（用例 2 需 PATH 上有 ngspice）
# 脚本化回放和 live 要 Agent 运行时的构建产物：pnpm install --frozen-lockfile --filter @nexteda/agent-runtime && pnpm -C packages/agent-runtime build
```

- 用例 2（`02-buck-12v-5v-2a`，#299）需要本机 `ngspice`（CI 在 Ubuntu `apt-get install -y ngspice` 与 Windows 官方 `ngspice-47_64.7z` SHA-256 校验矩阵上运行），单跑：`node testcases/run.mjs 2 --offline --out testcases/.out`；自带测试：`node --test "testcases/02-buck-12v-5v-2a/*.test.mjs"`（覆盖好方案 4 角点与诚实 `unverified`、小 `Cout` 故障变体 `fail`、缺模型与合成加密库变体 `unverified`、只读工程不变、`--strict` 退出码 1、缺 `ngspice` 或插件二进制记 `unverified` 并给出安装/构建命令、变异对照）。

多厂商记录（用脚本化假传输验证整条链，真实模型要 key；先要 `pnpm -C packages/agent-runtime build`）：`node testcases/run.mjs 3 --vendor deepseek --model <id> --fake-transport --record <dir>`（`qwen`、`anthropic`、`openai`、`gemini` 同样），再 `node testcases/compare.mjs <dir>`；测试 `node --test testcases/lib/records.test.mjs`。用例 1、5 的模型部分同样用 `--fake-transport` 走整条链（用例 1 另要手册 PDF 和 `nexteda-datasheet`），答错、编造依据、中途停下、超轮数、超 token 的判定在 `testcases/lib/live.test.mjs` 与 `testcases/01-mcu-sht40-board/judge.test.mjs`。

手册页内数值（用例 1、3）要本地 PDF（不入库，文件名与 SHA-256 见 testcases/README.md）：`cargo build --locked -p nexteda-host -p nexteda-wasm`，再 `NEXTEDA_DATASHEET_DIR=<目录> node testcases/run.mjs all --offline`。CI 没有 PDF，这些项在 CI 里是「未验证」，只跑判定逻辑的单测（`testcases/lib/datasheet.test.mjs`）。2026-12-22 Windows 实测：用例 1 的 37 条（含 4 条正文）与用例 3 的 7 条（含 4 条正文）全部相符，通过 41、失败 0、未验证 3。用例 1 改审真机画出的原理图后（同日），封装检查、制造对账、PCB 记未验证，全部用例为通过 41、失败 0、未验证 6；不给 PDF 时通过 34、未验证 13。

用例的写法、`unverified` 的含义和 `result.json` 字段见 [testcases/README.md](../testcases/README.md)。

### 嘉立创真机隔离集成测试（需要本机安装嘉立创EDA Pro 半离线模式：`4.1.123.e61f456f`，或同一主版本、核心域静态签名没变的更新版本；其它域变了只停用用到它的工具，#232）

```powershell
# 可选指定 CLI 路径：$env:NEXTEDA_EDA_CLI = "C:\...\lceda-pro.exe"
cargo test --locked -p nexteda-eda-jlceda --test client -- --ignored --nocapture
cargo test --locked -p nexteda-eda-jlceda --test partial -- --ignored --nocapture
cargo test --locked -p nexteda-eda-jlceda --test round_trip -- --ignored --nocapture
# 经 nexteda-eda-jlceda mcp 子进程跑全部 8 个工具，工程放在宿主式 .nexteda/workcopy/<runId>/ 布局下；
# 改图渲染与导出经 _meta 交宿主式运行目录 .nexteda/runs/eda-jlceda/<runId>/（#232）
cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp -- --ignored --nocapture
# 一次改图远超旧的 3 项 / 472 字节上限（参数走代码文件，#232 PR 3b）；NEXTEDA_EDA_BATCH 可列多个电阻数，默认 12：
NEXTEDA_EDA_BATCH=3,12,24 cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_applies -- --ignored --nocapture
# 选型搜索，不开工程（#232 PR 4a；mock 覆盖见 --test mcp_server parts_are_searched drifted_search）：
cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_searches -- --ignored --nocapture
# 用 jlceda_apply_schematic 画出用例 1 的整张原理图，重开回读的网表要与 testcases/01-mcu-sht40-board/schematic.json 一致；
# NEXTEDA_KEEP_RENDERS=<目录> 会把渲染图复制出来
cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_draws -- --ignored --nocapture
# 多页工程里只画其中一页（#375）：NEXTEDA_EDA_PROJECT 指向多页工程的文件夹（只用临时副本），NEXTEDA_EDA_PAGE 指定页，空白页也要 verified
NEXTEDA_EDA_PROJECT=<工程文件夹> NEXTEDA_EDA_PAGE=P2 cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_edits -- --ignored --nocapture
# 接着用 jlceda_apply_pcb 摆件、铺铜，再故意短路一次：要返回 rolled_back，副本每个文件和短路前逐字节相同（#234）
cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_lays_out -- --ignored --nocapture
# 导出整张原理图给审图用（#365）：NEXTEDA_EDA_PROJECT 指向放 .eprj3 的文件夹，只读它的临时副本
NEXTEDA_EDA_PROJECT=<工程文件夹> cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_exports -- --ignored --nocapture
# 渲染一份工程的副本（#446）：官方四层参考板要带回 8.65 MB，超过 invoke 一次能给的 8 MiB，分段取；只读它的临时副本
NEXTEDA_EDA_PROJECT=<工程文件夹> cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_renders -- --ignored --nocapture
# 导出 3D OBJ+MTL（#448，BETA `PCB_ManufactureData.get3DFile`；离线单测见 `verify_and_extract_3d_obj` / `export_3d_writes_verified_obj` / `export_3d_template.cjs`）：
NEXTEDA_EDA_SEED=<空白工程文件夹> cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_exports_3d_testcase_1 -- --ignored --exact --nocapture
# 超长回答分段取、超长文字来回不坏，不开工程：
cargo test --locked -p nexteda-eda-jlceda --lib session -- --include-ignored --nocapture
# 只读：当前 CLI 的静态 API 与基线逐项比对（只对基线版本 4.1.123.e61f456f 断言零差异）
cargo test --locked -p nexteda-eda-jlceda --test api_drift current_api_matches_the_reviewed_surface -- --ignored --nocapture
```

- 比基线新的版本，每个 MCP 服务进程第一次连接要跑一遍完整静态 API 比对，之后同一进程内复用结果。比对先走单个官方 `lceda-pro --mcp stdio` 服务，出错再逐次起 CLI；`4.1.128.eafc08c8` 上第一次 `jlceda_probe` 15.71 s（原来逐次 CLI 比对 64.8 s），第二次 2.92 s，6 个能力域全部 `available`（#232）。
- 按能力域门控的离线测试（mock CLI，不需要嘉立创）：`cargo test --locked -p nexteda-eda-jlceda --test api_drift`、`cargo test --locked -p nexteda-eda-jlceda --test mcp_server a_degraded`、`cargo test --locked -p nexteda-eda-jlceda --lib drift`。
- 宿主运行目录交接（mock CLI，不需要嘉立创）：`cargo test --locked -p nexteda-eda-jlceda --test mcp_server the_host_run_dir`、`cargo test --locked -p nexteda-eda-jlceda --lib output`（#232）。
- 会话共用与租约（mock CLI，不需要嘉立创，#232 PR 2）：`cargo test --locked -p nexteda-eda-jlceda --test mcp_server session`（5 项：默认一次调用一个会话、保留时的复用与改图换会话、各种换会话条件、空闲回收、崩溃后的孤儿清理）、`cargo test --locked -p nexteda-eda-jlceda --lib warm`。
- 审图导出（离线，#365）：`cargo test --locked -p nexteda-eda-jlceda --lib review`、`node --test "plugins/eda-jlceda/tests/review_template.cjs"`、`cargo test --locked -p nexteda-eda-jlceda --test mcp_server a_schematic_is_exported`。
- 板子几何（离线，#232）：`cargo test --locked -p nexteda-eda-jlceda --lib geometry`、`node --test "plugins/eda-jlceda/tests/geometry_template.cjs"`、`cargo test --locked -p nexteda-eda-jlceda --test mcp_server board_geometry`；真机在 `live_mcp_runs_every_tool…` 里读一次空板。带走线和铺铜的板与 Gerber、钻孔文件的逐点比对是手动做的，数据见 [嘉立创CLI适配器.md](嘉立创CLI适配器.md)。
- 画 PCB 与撤回（离线，#234）：`cargo test --locked -p nexteda-eda-jlceda --lib layout`、`cargo test --locked -p nexteda-eda-jlceda --lib restoring`、`cargo test --locked -p nexteda-eda-jlceda --test mcp_server layout`、`node --test "plugins/eda-jlceda/tests/layout_templates.cjs"`。
- 大板读取耗时（手动，未入夹具）：把官方 4 层参考板 `rev3-4layer` 复制进临时目录的宿主式 `.nexteda/workcopy/run-1/hardware/rev3/`，起 `nexteda-eda-jlceda mcp --cli <lceda-pro>`，同一服务里连续调 3 次 `jlceda_read_board`；设 `NEXTEDA_EDA_WARM_IDLE_SECS=120` 再跑一遍对比跨调用保留。2026-12-17 本机：改动前 50.7 / 54.4 / 56.1 s，默认 44.1 / 44.5 / 51.6 s，保留 44.0 / 22.2 / 23.7 s；退出后 `session list` 没有打开的会话。

- 临时工程统一使用 `nexteda-` 前缀并在测试后自动清理，绝不触碰用户真实工程。

## 二、离线模型适配回归（T1）

```powershell
python -I testcases/t1-model-adapter/build.py --check
python -I testcases/t1-model-adapter/check.py all
```

## 三、Electron 桌面工作台（`ci-desktop`）

```powershell
pnpm install --frozen-lockfile
pnpm -C apps/desktop lint
pnpm -C apps/desktop typecheck
pnpm -C apps/desktop test
pnpm -C apps/desktop build
pnpm -C apps/desktop exec playwright test
```

- e2e 的窗口放在屏幕外，不闪、不抢焦点，动画和截图照常。要看着跑就设 `NEXTEDA_OFFSCREEN_WINDOW=0`。不经 `playwright.config.ts` 自己起 Electron 的脚本，要自己设 `NEXTEDA_OFFSCREEN_WINDOW=1`。
- `e2e/host.spec.ts` 用真的 `nexteda-host`：先 `cargo build -p nexteda-host`（没编则整个文件跳过）；假网关按「工具 <名字> <JSON>」脚本化工具调用。转正决策卡的 Diff 一例还要本机有 `node`（宿主用 `NEXTEDA_NODE` 起假嘉立创插件 `e2e/fixtures/fake-eda`）；图是夹具写的，真机嘉立创的渲染图未验证。
- 图纸画布的帧时间只在设了 `NEXTEDA_PERF=1` 时量（单独跑）：`NEXTEDA_PERF=1 pnpm -C apps/desktop exec playwright test e2e/host.spec.ts -g 帧时间`。
- `e2e/agent-worker.spec.ts` 起一个本机假的 Anthropic 网关（`e2e/gateway.ts`，真 SSE），用环境变量把 Worker 指过去；用例直接经预加载桥和 MessagePort 驱动 Worker。杀 Worker 用 `process.kill`。
- 关了 fuses（`runAsNode` 等，同 `electron-builder.yml`）的 Electron 上，Playwright 的 `electron.launch` 起不来（它靠 `--inspect`），要用 `--remote-debugging-port` 加 `connectOverCDP` 手动验，做法见 [docs/桌面端.md](桌面端.md)「验证」。
- Windows 资源暂存与合规单测（#259，已接入 `ci-desktop`）：`pnpm -C apps/desktop run verify:stage`（验证 Node 26 LTS / `ngspice-47` 锁定 SHA-256、插件清单白名单暂存与 1 字节篡改拦截、裸名 `.exe` 自动发现与缺件拒绝、路径穿越拒绝、精简 `ngspice-47` 排除 CC-BY-SA 手册并保留 `COPYING` 及 `THIRD-PARTY-NOTICES.txt` 生成）。
- Windows NSIS 发布与干净安装烟雾流水线（`.github/workflows/release.yml`）：支持 `workflow_dispatch`（`dry_run: true`）预演与 `v*` 标签正式发布，在 `windows-latest` 上自动执行静默安装 `/S` → `node apps/desktop/scripts/verify-installed.mjs --install-dir <inst> --expect-ngspice`（核验所有内置 `process` 插件 `running` 且零告警）→ 静默卸载 → 输出 `SHA256SUMS.txt` 并同 Release 上传 `ngspice-47.tar.gz` 对应源码包。

## 四、TS/Node Agent 运行时（`ci-agent`）

```powershell
pnpm install --frozen-lockfile
pnpm -C packages/agent-runtime lint
pnpm -C packages/agent-runtime typecheck
pnpm -C packages/agent-runtime build
pnpm -C packages/agent-runtime test
```

- `test` 含 `tests/t1-adapter.test.ts`，会直接运行 `python -I testcases/t1-model-adapter/check.py verify` 核对 Anthropic / OpenAI / Gemini 三家编码与解码。
- 工具输出落盘闸门（#237）：`pnpm -C packages/agent-runtime exec vitest run tests/tool-output.test.ts`。文件符号链接相关用例在没有创建权限的 Windows 账号上直接跳过，Ubuntu CI 才真正执行。
- 哪些命令先问（`docs/命令护栏.md`）：`pnpm -C packages/agent-runtime exec vitest run tests/policy-guarded.test.ts tests/guard-exec.test.ts`（后一个要先 `cargo build -p nexteda-host`，或用 `NEXTEDA_HOST_BIN` 指到编好的宿主）。
- 编排流程的执行引擎（#546，假模型加模拟宿主，离线）：`pnpm -C packages/agent-runtime exec vitest run tests/workflow-runner.test.ts tests/workflow-resume.test.ts`。真宿主、真插件、真的杀进程再接着跑（先 `cargo build --locked -p nexteda-host`、`pnpm -C packages/agent-runtime build`，缺了就跳过）：`node --test testcases/lib/workflow.test.mjs`。
- 用户写的角色（#546）：`pnpm -C packages/agent-runtime exec vitest run tests/role-files.test.ts tests/guard-exec.test.ts`（后一个要先 `cargo build -p nexteda-host`）、`pnpm -C apps/desktop exec vitest run src/worker/roles.test.ts`、`pnpm -C apps/desktop e2e e2e/roles.spec.ts`（真 Worker、真宿主、假网关）。
- 锚定设计契约（#237）：`pnpm -C packages/agent-runtime exec vitest run tests/pinned-contract.test.ts`。
- 水位折叠与交接单（#237）：`pnpm -C packages/agent-runtime exec vitest run tests/compaction.test.ts`。
- 技能包目录（#254）：`pnpm -C packages/agent-runtime exec vitest run tests/pack-catalog.test.ts`；桌面端 e2e 里「技能包目录」一例（真实宿主 + 假网关）验证目录进前缀、前缀逐请求不变、会话记录里有真实 `pack_read`。
- 等模型的上限和重试（#657）：`pnpm -C packages/agent-runtime exec vitest run tests/wait-and-retry.test.ts`（本机假服务端走真的官方 SDK，约 25 s）、`pnpm -C apps/desktop exec vitest run src/worker/model-errors.test.ts`、`pnpm -C apps/desktop e2e e2e/chat-ui.spec.ts`（真窗口，「模型忙」一例）。没有密钥，真实服务端未验证。
- 缓存前缀稳定与断点（#237）：`pnpm -C packages/agent-runtime exec vitest run tests/cache-prefix.test.ts`。真实 API 缓存命中数据未验证（环境无有效 Key）。

- 自定义模型与第三方网关（#238）：`pnpm -C packages/agent-runtime exec vitest run tests/optional-fields.test.ts tests/gateway-affinity.test.ts tests/ollama-native.test.ts tests/models-catalog.test.ts`（models.dev 快照给的窗口、未知模型按 32K 和折叠水位联动；都是本机假网关抓真实 HTTP 请求：严格网关拒收可选字段后去掉再发；OpenRouter `session_id` 与缓存标记、Magpie 会话头、OrcaRouter 预设与 `auto` 警告；Ollama 原生线路的 `num_ctx`、`keep_alive`、工具往返与 NDJSON 流）。**没连真实的 OpenRouter、Magpie、OrcaRouter 和本机 Ollama，真实回包与缓存命中率未验证。**

DeepSeek / 通义千问接入（#258）：`pnpm -C packages/agent-runtime exec vitest run tests/china-vendors.test.ts`（本机假服务端），`NEXTEDA_SCREENSHOTS=<目录> pnpm -C apps/desktop e2e settings`（真窗口选这两家、默认模型名与拿密钥链接）。变异对照（2026-12-22）：去掉 `reasoning_content` 回传、去掉 `reasoning_effort`、去掉百炼欠费判断、让换厂商覆盖手改的模型名，各有测试失败，改回后全过。**没有两家的密钥，真实服务端未验证。**

## 五、PR 规范本地自查（`pr-rules`）

```bash
bash .github/scripts/check-pr.sh title "<PR 标题>"
bash .github/scripts/check-pr.sh body "<PR 正文>"
bash .github/scripts/check-pr.sh commits origin/main HEAD
bash .github/scripts/check-pr.sh paths origin/main HEAD <分支名> [标签CSV]
```

## 六、原理图审查引擎（`ci-core` 的 `review-schematic` 任务）

```powershell
node --test "plugins/review-schematic/tests/*.test.mjs" "plugins/review-schematic/tools/*.test.mjs" "plugins/review-schematic/mcp/*.test.mjs"
node plugins/review-schematic/tools/verify-upstream.mjs
```

- CI 在 Ubuntu、Windows 与 Node 24、26 上各跑一次，只依赖 `node:` 内置模块。基线换到上游 `e025efc` 后（2026-12-22，#300），Linux Node 24.24 实测 119 项全过（旧基线 115 项，多出的 4 项是上游新测试）。
- 第二条命令离线核对「上游 `e025efc` + `patches/*.patch` = 目录里的文件」，没有放联网的版本进 CI（理由见 [PATCHES.md](../plugins/review-schematic/PATCHES.md)）。升级上游或改补丁时手动跑联网版：`node plugins/review-schematic/tools/verify-upstream.mjs --online`。
- 上游 `9484359` 的 `tests/rules.test.mjs` 缺三处 `});`，我们提的修复（上游 PR #5，`9e90ea1`）已合并，原补丁 0001 随之删掉；补丁 0001（删采集器）删掉上游 8 项 cli / 采集器测试。
- 补丁 0007（USB-C CC 终端规则，2026-12-22）：Windows Node 24.10 实测 135 项全过，4 层板 `lint.json` 的发现与改动前逐字节相同。
- 补丁 0010 与 `exportDir`（#365，2026-12-24）：Windows Node 24.10 实测 167 项通过 166、跳过 1（联网断言要 Node 25+）；变异 50 处全部被测试抓到。判定规则和真机数字见[原理图审查规则包](原理图审查规则包.md)第 7 节。
- 补丁 0012（R066，#458，2026-12-25）：变异 42 处全部被测试抓到；假连接样例和真机数字见[原理图审查规则包](原理图审查规则包.md)第 7 节。
- 变异对照：去掉任一处补丁的代码，对应测试都失败（记录见 [PATCHES.md](../plugins/review-schematic/PATCHES.md)「基线」一节）。
- `mcp/*.test.mjs` 6 项在宿主给本插件的同一组 `--permission` 授权下拉起 MCP 入口（Node 低于 22.13 时跳过）：协议、只写本次运行目录、各种不该用的运行目录和输入被拒；标准模式出审查包后 `schreview_merge` 在新运行目录里续跑（复制而非引用，旧运行删掉后新运行仍完整）；`previousRunId` 带路径或 `..`、上一次运行已被清掉、运行目录里有链接、模式或引擎版本 / 补丁集对不上都被拒；同一授权下写运行目录以外、起子进程被拒，联网被拒只在 Node 25 起断言（Node 24 上记一条诊断）。

### 官方 4 层参考板（手动，未入夹具）

输入取自 `easyeda/using-easyeda-cli-to-design-pcb-with-ai@84560a0` 的 `board/rev3-4layer`，复制到临时目录，用 `lceda-pro` 无头会话导出 `design.enet`（985,038 B，SHA-256 `2621ecbd…db61`）和 BOM（UTF-16LE 原件 6,510 B，SHA-256 `cbf285e8…0edc`），导出方式见方案 2.3 节。不提交为夹具：该仓库在 GitHub 上没有许可证（API 返回 `license: null`，仓库内无 LICENSE 文件），默认保留所有权利，不能再分发；985 KB 的体积也不值得。

```powershell
node plugins/review-schematic/scripts/review.mjs run --netlist <design.enet> --bom <bom.csv> --mode standard --no-ai --out <输出目录>
# 数字看 <输出目录>/lint.json：findings 的条数与严重度、coverage.skippedRules、openQuestions
```

| 本机实测 | 上游 `9158d0e` 原样（2026-12-15） | 上游 `9484359` 原样（2026-12-16） | 本插件（2026-12-16） |
|---|---|---|---|
| 规则发现 | 544 条：P1 256（全是 R013）、P2 286、P3 2 | 544 条：P1 256（全是 R013）、P2 21、P3 267 | 288 条：P1 0、P2 21、P3 267 |
| R026（BOM 对账） | 跳过：`bom no-designator-column` | 正常运行 | 正常运行 |
| `coverage.skippedRules` | R005（需要 DRC）、R026 | R005 | R005 |
| 待确认问题 | 6 | 6 | 8（新增 U2、U3 各一条：128 颗 LED 经 HT16K33 驱动、无外加限流电阻，请对照数据手册确认） |
| 耗时（含 Node 启动与写出报告，5 次） | | | 0.29 至 0.37 s |

上游 `9484359` 已含 A、B、C、E 四项修复（上游 PR #1 至 #4），所以只剩 R013 的 256 条 LED 驱动芯片误报；本插件的 `lint.json`（发现、待确认问题、覆盖）与基于 `9158d0e` 的上一版逐字节相同。基线换到 `e025efc` 后在 Windows 上重跑（#307 审查）：新旧基线都是 288 条（P1 0、P2 21、P3 267）、待确认 8、跳过 R005，`findings` 与 `openQuestions` 逐字节相同。

## 七、制造文件独立对账插件（`ci-core` 的 `mfg-check` 任务，#253）

```powershell
node --test "plugins/mfg-check/tests/*.test.mjs" "plugins/mfg-check/mcp/*.test.mjs"
cargo run --locked --quiet -p nexteda-host -- plugins target/plugins
```

- CI 在 Ubuntu、Windows 与 Node 24、26 上各跑一次，零第三方依赖（仅 `node:` 内置模块）。
- 覆盖：ZIP Central Directory 路径穿越/绝对路径/符号链接/重复成员/ZIP 炸弹（含伪造未压缩头）拦截；RS-274X/X2 宏、区域、空铜层与板框闭合度解析；Excellon 公制/英制/LZ/TZ/G85 槽孔；UTF-16LE/UTF-8/GB18030 BOM & CPL 与 PADS 网表；用例 1 零差异基线、用例 5 故障 #3 合法 180° 同步旋转正例（零误报）、7 类注入故障全部拦截、缺失可选字段/未知极性基准降级为 `incomplete` + `unverified`；离线零外链 `report.html` 与证据声明；以及与宿主一致的 `--permission` 跨进程沙箱（Node 26 矩阵实测断言联网被 `ERR_ACCESS_DENIED` 拦截）。
- 铜皮还原（#234）：各种焊盘、宏、圆弧、负片画出来的面积，跨层短路、断路、间距，非金属化孔和槽孔，不支持的写法和过大的板子如实跳过，`mfg_pad_copper` 的面积。真板结果和用时见 [制造文件独立对账插件](制造文件独立对账插件.md) 第 8 节。
- 画板子（#446，`draw.test.mjs`）：用小的 SVG 求值器逐点取颜色，和铜皮还原的栅格比；外观图的开窗、过孔、开槽、反面镜像；器件来源和版本对不上时拒绝。和编辑器逐层比对要真机，结果见同一文档第 10 节。
- 嘉立创工艺限值本地 DFM 预检（#515，`dfm.test.mjs` + `server.test.mjs`）：`lib/jlcpcb-dfm-limits.json` 与 `plugins/pack-stackup-jlcpcb/jlcpcb-dfm-limits.json` 逐字节同步守卫；`DFM-001`–`DFM-010` 正例、反例与精确边界（`measured == limit` 通过）全覆盖（含 4 层 BGA 扇出 3 mil、焊盘到走线/异网 SMD 焊盘间距、>6.3 mm 铣孔放行、1 层板仅 NPTH、城堡孔豁免、裸铜焊盘阻焊桥、推断限值 `inferred` 强降级 `review`/`unverified`）；真实用例 1 板 0 误报错误（7 轮中位 79.38 ms）、故意做坏的 3 项违规样板坐标与层名全中、限值包升版本/改限值与超 `reviewBy` 过期检测、10/10 变异对照全部击杀，以及 `--permission` 下 `mfg_dfm_check` 与越界 `limitsPath` 拒载；工具面快照由 `cargo test --locked -p nexteda-host --test tool_surface` 校验，结果见 [制造文件独立对账插件](制造文件独立对账插件.md) 第 11 节。

### 上电清单插件（`ci-core`，#378）

```bash
node --test "plugins/bringup/tests/*.test.mjs"
```

## 八、叠层包与受控阻抗/回流路径插件（`ci-core` 的 `impedance-check` 任务，#257）

```powershell
node --test "plugins/impedance-check/tests/*.test.mjs" "plugins/impedance-check/mcp/*.test.mjs"
# 叠层与工艺限值数据包（清单哈希、每条限值的出处和适用条件，#515）：
node --test "plugins/pack-stackup-jlcpcb/tests/*.test.mjs"
cargo run --locked --quiet -p nexteda-host -- plugins target/plugins
```

- CI 在 Ubuntu、Windows 与 Node 24、26 上各跑一次，零第三方依赖（仅 `node:` 内置模块）。
- 覆盖：Layer 1 数据包 `pack-stackup-jlcpcb` 与 `impedance-check` 叠层表同步校验；6 个嘉立创 4 层参考点（`3313`/`2116`/`7628` 50 Ω 单端与 90 Ω 差分，线宽取自嘉立创在线计算器 2026-12-20，均在 −1.5% 到 +4.0% 内）；裸铜与 Hammerstad-Jensen 交叉验证（≤ 2%）；`0.008 mm` vs `0.005 mm` 网格收敛（≤ 1%）；带状线/差分带状线/CPWG 与割线线宽综合；用例 6 好板基线（0 违规）与 4 类埋错变体（L2 跨缝 `SI-001`、缺缝合地孔 `SI-002` 附 `provisional` 阈值标记、L3 天线净空入侵 `SI-003` 含直接解析 Gerber ZIP `G36`/`G37`、线宽超 ±10% `SI-004`）+ `SI-000` 平面层走线 + `SI-005` 实测 TDR 阻抗条校准（`measurement`）；缺几何字段诚实降级 `incomplete` + `unverified`；以及与宿主一致的 `--permission` 跨进程沙箱（Node 26 矩阵断言联网被拒）。

## 九、ngspice 电路仿真插件（`ci-core` 的 `sim-ngspice` 任务）

```powershell
# 离线单测：宿主由测试扮演（无需本机安装 ngspice）：
cargo test --locked -p nexteda-sim-ngspice --test offline_tests
# 真机 ngspice 集成测试（需要 ngspice 在 PATH 上；CI 通过 NEXTEDA_REQUIRE_LIVE_NGSPICE=1 强制要求不得跳过）：
$env:NEXTEDA_REQUIRE_LIVE_NGSPICE = "1"
cargo test --locked -p nexteda-sim-ngspice --test live_ngspice -- --nocapture
```

- 清单 `plugins/sim-ngspice/nexteda-plugin.json` 由 `cargo run --locked --quiet -p nexteda-host -- plugins target/plugins` 统一校验 SHA-256。
- 离线和真机测试覆盖：网表和模型重写后只剩认得的语句、模型类型和命令，用到的文件换成运行目录里的副本、Linux `ngspice revision` 解析与坏掉的 ngspice 不算找到、Latin-1 非 UTF-8 日志、PADS/SPICE 网表盘点、一阶 RC 低通 `-3.0103 dB / -45.000°`（守死 `set units=degrees` + 直接 `cph()`）、用例 2 12V→5V/2A Buck 瞬态 + Middlebrook AC + 4 角点（行为模型强制 `verdict: "unverified"` 且全部 15 项落盘产物纳入 `report.files`）、真实 `ngspice-47` 失败 `.meas` 捕获、超时强杀与 Windows 运行目录立即解锁（无 `WinError 32`）、双理想电压源短路不收敛（`convergence_failed` / `unverified`）。经真宿主的整条路（WASM 插件 → 宿主 → `nexteda-run` → ngspice）由用例 2 走。
- 变异对照：初版 7 处 + Verifier 5 轮打磨新增 8 处（共 15 处）全部被对应测试捕获，详查 [docs/ngspice仿真插件.md](ngspice仿真插件.md) 与 [docs/REVIEWS/2026-12-20-sim-ngspice.md](REVIEWS/2026-12-20-sim-ngspice.md)。
