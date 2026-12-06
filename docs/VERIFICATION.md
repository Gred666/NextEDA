# 验证方法

## Rust 核心

在仓库根目录使用 rustup 提供的 Cargo。`rust-toolchain.toml` 固定编译器版本并指定 rustfmt 和 Clippy。本机和 GitHub Actions 的 Windows、Linux 作业使用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `cargo fmt --check` | 退出码 0，无格式差异。 |
| `cargo clippy --locked --all-targets -- -D warnings` | 所有目标检查通过，零警告。 |
| `cargo test --locked` | 所有测试通过；版本集成测试启动真实的核心进程，检查退出码、标准输出和标准错误。 |

手工检查可执行文件时运行 `cargo run --locked --quiet -p resonance-core -- --version`，预期输出 `resonance-core <工作区版本>`。

### 实现记录（#1）

工作区包含核心可执行文件和预留的协议库。Windows 本机使用 Rust 1.96.0 通过以上三项检查，版本集成测试 1 个通过，手工运行输出 `resonance-core 0.1.0`。

## 核心协议（#3）

在仓库根目录重新生成两端契约：

```sh
cargo run --locked -p resonance-protocol --bin generate-protocol
```

TypeScript 写入 `apps/desktop/src/protocol/generated/`，侧车的 Draft 2020-12 JSON Schema 写入 `sidecar/schema/protocol.json`。需要核对提交时，可在 Git Bash 或 Linux 上生成到空目录再比较：

```bash
out=$(mktemp -d)
cargo run --locked -p resonance-protocol --bin generate-protocol -- "$out"
git diff --no-index --exit-code -- apps/desktop/src/protocol/generated "$out/apps/desktop/src/protocol/generated"
git diff --no-index --exit-code -- sidecar/schema "$out/sidecar/schema"
```

两个目录比对均应无输出且返回 0。CI 在 Windows 和 Ubuntu 执行相同比对，过期文件和漏提交的文件也会产生差异。运行 `cargo test --locked -p resonance-protocol --test contract`，预期 4 个测试通过，包含从 [协议文档](协议.md) 读取示例并按发送方向逐条往返。

## Python 侧车

在 `sidecar/` 目录下使用 `uv` 管理依赖，`sidecar/.python-version` 固定 Python 3.12。本机与 GitHub Actions（Ubuntu、Windows）使用同一组命令：

| 命令 | 预期结果 |
| --- | --- |
| `uv sync --locked` | 按 `uv.lock` 同步虚拟环境，退出码 0。 |
| `uv run --locked ruff check` | 静态检查通过，零警告。 |
| `uv run --locked ruff format --check` | 格式检查通过，无差异。 |
| `uv run --locked pytest -v` | 全部测试通过；集成测试以 `python -I` 启动真实侧车子进程，验证握手、版本校验、ping 与错误处理。 |

手工检查入口命令运行 `uv run --locked resonance-sidecar --version`，预期输出 `resonance-sidecar 0.1.0` 且退出码为 0。

### 实现记录（#10）

侧车骨架包含 `resonance-sidecar` 可执行入口与 stdio JSON-RPC 2.0 握手/ping 实现（草稿协议，待 #3 生成 `sidecar/schema/` 后对齐）。Windows 本机使用 `uv 0.11.6`、Python `3.12.1`、Ruff `0.17.6` 与 pytest `9.2.0` 通过以上全部检查，4 个子进程集成测试通过，`uv run --locked resonance-sidecar --version` 输出 `resonance-sidecar 0.1.0`。
