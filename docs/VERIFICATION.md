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
