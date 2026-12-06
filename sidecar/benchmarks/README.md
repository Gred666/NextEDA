# Datasheet Parser CPU Benchmark

本目录存放 Issue #12（手册解析引擎 CPU 实测）的评测清单、打分器与独立进程测量脚本，不向核心 `sidecar/pyproject.toml` 引入重型 ML 依赖。

## 文件说明

- `datasheets.json`：5 份真实器件手册（ESP32-C3-WROOM-02 中文、SHT4x、AMS1117、TPS563201、TPD4E05U06）的来源、版本、SHA-256 及 80 项人工核对真值单元（不提交第三方 PDF 二进制，符合 D32）。
- `scoring.py`：纯标准库 HTML `<table>`（展开 `rowspan`/`colspan`）与单元格严格打分器，由 `sidecar/tests/test_benchmark_scoring.py` 在 `ci-sidecar` 中持续测试。
- `run_benchmark.py`：在隔离虚拟环境中强制纯 CPU（`CUDA_VISIBLE_DEVICES=""`、8 线程）运行指定引擎，用 `psutil` 采样整棵进程树峰值内存（RSS），输出每页耗时、页码/坐标能力与单元格命中明细。

## 复现方式

在各引擎独立 Python 3.12 虚拟环境中（建议将 `HF_HOME`、`MINERU_HOME`、`PADDLE_PDX_CACHE_HOME` 指到数据盘）：

```bash
python -m benchmarks.run_benchmark \
  --engine docling \
  --manifest sidecar/benchmarks/datasheets.json \
  --pdf-dir <target-pdf-dir> \
  --out-dir <output-dir> \
  --threads 8
```

评测结果、人工复核明细与推荐结论见 [`docs/手册解析.md`](../../docs/手册解析.md)。
