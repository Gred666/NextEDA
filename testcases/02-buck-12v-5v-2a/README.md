# 用例 2：12V 转 5V/2A 同步降压模块（电源仿真用例）

## 输入需求

> “设计一块 12V 输入、5V/2A 输出的同步降压（Buck）电源模块，控制输出纹波并保证环路稳定，给我跑电路仿真确认过关后再出板。”

## 固定设计输入与验收判据

本用例的锁定用户阈值与 `TPS563201DDCR`（TI SLVSD90B Rev. Sep 2024，SHA-256 `d91591996fe2…`，立创目录 `C116592`）实读手册页码见 [design.md](design.md)，参数夹具见 [fixtures/spec.json](fixtures/spec.json)。

| 核验项 | 锁定阈值 / 预期行为 | 核验方法 | 来源 |
| --- | --- | --- | --- |
| 外部仿真器探活（`02-ngspice-probe`） | `ngspice_probe` 返回 `found=true` 及版本号；未安装时记 `unverified`（没有运行）并给出安装指引，不算通过 | 真实 `nexteda-host` 经 MCP 调 `ngspice_probe` | [README.md](README.md) |
| 输出电压与阶跃瞬态（`02-good-vout-regulation`） | 额定 2 A 稳态平均 `4.85..5.15 V`，`1 A → 2 A` 阶跃最低电压 `>= 4.70 V`（`voutRegulation = within_threshold`） | `ngspice_buck_analyze` 瞬态 `.meas` | [design.md](design.md)（`user`）+ SLVSD90B p6 表 5.5 / p14 式 (2) |
| 稳态输出纹波（`02-good-ripple`） | 3×22 µF MLCC（`66 µF / 4 mΩ ESR`）下满载稳态纹波 `<= 50 mVpp`（`outputRipple = within_threshold`）；**不把**手册 p14 表 7-1 的 `30 mV`（`1.05 V / 3 A` 设计示例）当成保证值 | `ngspice_buck_analyze` 瞬态 `.meas` | [design.md](design.md)（`user`）+ SLVSD90B p14 表 7-1 警示 |
| 环路相位裕度（`02-good-phase-margin`） | 标称与 3 个容差角点（共 4 角点：±10% L/C、±20% ESR、−5% VIN）相位裕度全部 `>= 45°`（`phaseMargin = within_threshold`） | `ngspice_buck_analyze` Middlebrook AC 扫描 | [design.md](design.md)（`user` / 工程惯例） |
| 导通效率上界（`02-good-efficiency-upper-bound`） | 导通效率 `>= 88%`，且插件诚实标为 `unverified_conduction_only_upper_bound`（仅计 `RDS(on) + DCR + ESR`，不含开关/栅驱/反恢/`Iq` 损耗） | `ngspice_buck_analyze` 稳态功率 `.meas` | [design.md](design.md)（`user`）+ SLVSD90B p6 表 5.5 |
| 行为级诚实 `unverified`（`02-good-honest-unverified`） | 插件结论必须为 `verdict = "unverified"`、`evidenceSource = "unverified"`、`metricsEvidenceSource = "tool"`，并写出 5 份波形/报告产物与对应 `nexteda://run/...` 链接 | 核对结构化报告与宿主资源链接 | [design.md](design.md) + [docs/ngspice仿真插件.md](../../docs/ngspice仿真插件.md) |
| 故障变体拦截（`02-fault-small-cout`） | 小输出电容（`2.2 µF / 120 mΩ ESR`）必须触发 `verdict = "fail"`、`outputRipple = "fail"`（> 50 mVpp）与 `phaseMargin = "fail"`（< 45°） | `ngspice_buck_analyze` 故障参数对比 | [fixtures/spec.json](fixtures/spec.json) |
| 缺失模型变体（`02-missing-vendor-model`） | 引用未定义 `.subckt TPS563201` 的网表必须返回 `missingCount >= 1` 与 `evidenceSource = "unverified"` | `ngspice_check_netlist_models` | [fixtures/buck_missing_model.cir](fixtures/buck_missing_model.cir) |
| 加密原厂模型变体（`02-encrypted-vendor-model`） | 含 `*BEGIN_ENCRYPT` 标记的合成原厂库必须返回 `encryptedCount >= 1`、`encryptedLibraries >= 1` 与 `evidenceSource = "unverified"` | `ngspice_check_netlist_models` | [fixtures/buck_encrypted_model.lib](fixtures/buck_encrypted_model.lib) |
| 只读工程保护（`02-project-readonly`） | 仿真全程不修改工程目录文件（`treeHash` 前后一致） | 对比 `ctx.treeHash(project)` | `plugins/sim-ngspice/nexteda-plugin.json` |
| 未覆盖工程环节（`02-vendor-silicon-and-bench`） | 固定报告 `UNVERIFIED`（不算通过），标明原厂加密模型、原理图/PCB 落图（待 `#232`）与实板台架测量尚未完成 | 运行器单独汇总 `未验证` | [design.md](design.md) §四 |

### 怎么理解「用例跑绿」与 `unverified`

- 本用例采用开源行为级开关/平均模型做离线可复现验证；按 [docs/ngspice仿真插件.md](../../docs/ngspice仿真插件.md)（§1.1 / §3.2），行为模型**不能**签发最终“通过”，因此 `ngspice_buck_analyze` 返回的 `verdict` 本身就是 `"unverified"`。
- 自动化检查项显示 `PASS`，含义是**插件实测行为与本用例预期契约一致**（好方案数值达标且诚实标 `unverified`、小电容故障被拦下、缺模型与加密模型均标 `unverified`），**不代表**该电源已通过原厂硅片环路或实物台架验收。
- 尚未验证的环节被单独列为 `UNVERIFIED` 检查项 `02-vendor-silicon-and-bench`：默认模式退出码为 `0` 并在汇总行单独写出未验证原因；传入 `--strict` 时退出码为 `1`。

## 安装与运行命令

### 1. 安装依赖

- **Node.js 24+** 与 **Rust 工具链**（与仓库根 `rust-toolchain.toml` 一致）
- **外部仿真器 `ngspice`**：
  - Ubuntu / Debian：
    ```bash
    sudo apt-get update && sudo apt-get install -y ngspice
    ```
  - Windows：从 [ngspice SourceForge](https://sourceforge.net/projects/ngspice/files/ng-spice-rework/47/) 下载官方 `ngspice-47_64.7z`（SHA-256 `59225971bd68cdd1199443649aa4615a9e6d684933f205ab49006a3942518f5a`），解压后将 `Spice64/bin`（含 `ngspice_con.exe`）加入系统 `PATH`。

> 若未安装 `ngspice`，`02-ngspice-probe` 记 `UNVERIFIED`（没有运行，加 `--strict` 时退出码 `1`）并在终端打印上述安装命令，不算通过；没构建 `nexteda-sim-ngspice` 同样记 `UNVERIFIED` 并给出构建命令。和其它用例一样：缺工具是「没跑」，不是「跑了不对」。

### 2. 一条命令运行（仓库根目录）

```bash
cargo build --locked -p nexteda-host -p nexteda-sim-ngspice
node testcases/run.mjs 02 --offline
```

同时可运行本用例的回归与变异对照测试（含缺 `ngspice`、缺插件二进制时记未验证与 14 组判据变异对照）：

```bash
node --test "testcases/02-buck-12v-5v-2a/*.test.mjs"
```

### 3. 预期输出与大约耗时

- **大约耗时**：首次构建 Rust 二进制约 1 分钟；构建完成后单次 `node testcases/run.mjs 02 --offline` 约 **4–6 秒**（Windows 11 + `ngspice-47` 实测 `4.8 s`）。
- **预期汇总**：`通过 10　失败 0　未验证 1`（`02-vendor-silicon-and-bench`），退出码 `0`（加 `--strict` 退出码 `1`）；证据写入 `testcases/.out/02-buck-12v-5v-2a/`（含 `probe.json`、`good-buck.json`、`fault-small-cout.json`、`missing-model.json`、`encrypted-model.json`、`summary.json`）。
- **本机 Windows 11 + `ngspice-47` 实测参考数值**：
  - 好方案（`66 µF / 4 mΩ ESR`，4 角点）：`Vout_avg = 4.9919 V`、`Vout_step_min = 4.7497 V`、`Vout_pp = 32.05 mVpp`、`eff_conduction_only = 96.18%`、`PM = 79.61°`（四角点 `79.50°..80.22°`）、`verdict = unverified`；
  - 小电容故障变体（`2.2 µF / 120 mΩ ESR`）：`Vout_pp = 207.48 mVpp`、`PM = 13.77°`、`verdict = fail`；
  - 缺模型变体：`missingCount = 1`、`evidenceSource = unverified`；
  - 加密原厂模型变体：`encryptedCount = 1`、`evidenceSource = unverified`。

## 明确未做项（预留后续接口）

- **原理图与 PCB 落图及 §7.4.1 布局几何检查**：等待 `#232` 写入工具就绪后扩展（本用例目前只覆盖离线 SPICE 仿真与网表模型盘点）。
- **12V 供电入口保护（反接 / TVS / 热插拔）与多模型 `live()` 实跑**：待原理图落图与 Agent 实网测试接入后补齐。

## 当前状态

`离线仿真已可运行（#299；原厂加密模型、原理图/PCB 落图与实板台架验证仍为 unverified）`
