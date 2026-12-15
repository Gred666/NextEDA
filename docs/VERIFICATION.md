# NextEDA v2 验证命令与实测口径

只记录当前 v2 主干实际可执行的验证命令；v0 历史验证记录保存在 Git tag `archive/v0-legacy`。

## 一、Rust 后端与两层插件（`ci-core`）

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked --quiet -p nexteda-host -- --version
cargo run --locked --quiet -p nexteda-host -- plugins plugins
# 跨进程标准 MCP stdio 服务（集成测试 mcp_stdio 会自动拉起真实二进制验证）：
# nexteda-host mcp --project <dir> [--plugins plugins] [--readonly]
node --test plugins/eda-jlceda/tests/single_units.cjs
```

### 嘉立创真机隔离集成测试（需要本机安装嘉立创EDA Pro `4.1.123.e61f456f` 半离线模式）

```powershell
# 可选指定 CLI 路径：$env:NEXTEDA_EDA_CLI = "C:\...\lceda-pro.exe"
cargo test --locked -p nexteda-eda-jlceda --test client -- --ignored --nocapture
cargo test --locked -p nexteda-eda-jlceda --test partial -- --ignored --nocapture
cargo test --locked -p nexteda-eda-jlceda --test round_trip -- --ignored --nocapture
```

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

## 四、TS/Node Agent 运行时（`ci-agent`）

```powershell
pnpm install --frozen-lockfile
pnpm -C packages/agent-runtime lint
pnpm -C packages/agent-runtime typecheck
pnpm -C packages/agent-runtime build
pnpm -C packages/agent-runtime test
```

- `test` 含 `tests/t1-adapter.test.ts`，会直接运行 `python -I testcases/t1-model-adapter/check.py verify` 核对 Anthropic / OpenAI / Gemini 三家编码与解码。

## 五、PR 规范本地自查（`pr-rules`）

```bash
bash .github/scripts/check-pr.sh title "<PR 标题>"
bash .github/scripts/check-pr.sh body "<PR 正文>"
bash .github/scripts/check-pr.sh commits origin/main HEAD
bash .github/scripts/check-pr.sh paths origin/main HEAD <分支名> [标签CSV]
```
