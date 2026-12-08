# Datasheet Parser CPU Benchmark

本目录存放 Issue #12（手册解析引擎 CPU 实测）的评测清单、严格出处打分器、逐项审计记录与独立进程测量脚本，不向核心 `sidecar/pyproject.toml` 引入重型 ML 依赖。

**每段命令均从仓库根目录开始执行。**

## 文件说明

- `datasheets.json`：5 份真实器件手册（ESP32-C3-WROOM-02 中文、SHT4x、AMS1117、TPS563201、TPD4E05U06）的来源、版本、字节数、SHA-256、目标页清单与 80 项人工核对真值单元（不提交第三方 PDF 二进制，符合 D32）。
- `prepare_targets.py`：校验 5 份原始 PDF 的文件大小与 SHA-256，并按清单 `target_pages` 顺序切出 `<id>_target.pdf`。
- `scoring.py`：纯标准库 HTML `<table>` 展开器（支持 `rowspan`/`colspan`）、**出处优先**单元格打分器（仅按页码、`table_hint`、行键、列头唯一定位，绝不凭 `expected` 选表；多候选一律报 `ambiguous_location`）与双解析交叉核对统计器（`evaluate_crosscheck`），测试见 `sidecar/tests/test_benchmark_scoring.py`。
- `run_benchmark.py`：在隔离虚拟环境中强制纯 CPU（`CUDA_VISIBLE_DEVICES=""`、8 线程）运行指定引擎，记录表标题与严格页码映射（页码缺失、类型不符或越界时丢弃表格并记录原因），并用 `psutil` 采样整棵进程树峰值内存（RSS）。
- `audit_results.json`：80 项全集（含 36 项 5 页难题子集）的逐项抽取结果、自动判定、`manual_matched` 与每一条人工格式归一修正原因（`manual_note`）。
- `replay_crosscheck.py`：纯标准库确定性回放器，仅凭仓库内 `datasheets.json` 与 `audit_results.json` 即可复算 `docs/手册解析.md` 的全部分引擎、分类别与双解析交叉核对汇总表。

## 1. 从干净检出运行测试和回放汇总

Python 3.12 即可回放已提交的逐项结果。回归测试仅额外需要 pytest，执行时用受控的引擎输出驱动真实采集和打分代码。

```bash
cd sidecar
uv run --no-project --python 3.12 --with pytest==9.2.0 python -m pytest -v tests/test_benchmark_scoring.py
python -m benchmarks.replay_crosscheck \
  --manifest benchmarks/datasheets.json \
  --audit benchmarks/audit_results.json
```

## 2. 校验原始 PDF 哈希并按清单顺序生成目标页

按 `datasheets.json` 中的官方来源下载 5 份原始 PDF 至 `<raw-pdf-dir>`（文件名与清单 `filename` 一致），然后在包含 `pypdfium2==5.15.2` 的 Python 3.12 环境中切出目标页：

```bash
cd sidecar
python -m benchmarks.prepare_targets \
  --manifest benchmarks/datasheets.json \
  --raw-pdf-dir <raw-pdf-dir> \
  --out-dir <target-pdf-dir>
```

## 3. 锁定选定双引擎纯 CPU 环境并重跑实测

建议将 `HF_HOME`、`TORCH_HOME` 指向数据盘目录，避免模型缓存占满系统盘。

```bash
cd sidecar

# 3.1 主解析器：Docling 2.156.0（MIT，纯 CPU PyTorch）
uv venv .venv-docling --python 3.12
uv pip install --python .venv-docling \
  --extra-index-url https://download.pytorch.org/whl/cpu \
  docling==2.156.0 torch==2.15.0+cpu pypdfium2==5.15.2 psutil==7.2.2

.venv-docling/Scripts/python -m benchmarks.run_benchmark \
  --engine docling \
  --manifest benchmarks/datasheets.json \
  --pdf-dir <target-pdf-dir> \
  --out-dir <output-dir> \
  --threads 8

# 3.2 第二独立解析器：RapidTable ONNX（Apache-2.0，纯 ONNXRuntime CPU）
uv venv .venv-rapidtable --python 3.12
uv pip install --python .venv-rapidtable \
  rapid-layout==1.2.1 rapidocr==3.10.0 rapid-table==3.0.2 \
  onnxruntime==1.32.0 pypdfium2==5.15.2 psutil==7.2.2

.venv-rapidtable/Scripts/python -m benchmarks.run_benchmark \
  --engine rapid_table \
  --manifest benchmarks/datasheets.json \
  --pdf-dir <target-pdf-dir> \
  --out-dir <output-dir> \
  --threads 8
```

> 注：Linux / macOS 将 `.venv-*/Scripts/python` 换为 `.venv-*/bin/python`。完整 5 引擎实测数据、人工复核明细、双解析交叉核对矩阵与最终选型结论见 [`docs/手册解析.md`](../../docs/手册解析.md)。
