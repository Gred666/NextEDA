# 这两条线，算出来到底是多少欧？

[#192](https://github.com/Gred666/NextEDA/issues/192) 第五轮，基线 `6dc30a8`。针对[用例 6](../../testcases/06-esp32s3-usb-4layer/README.md) 和[用例 7](../../testcases/07-usb2-hs-6layer/README.md)的一个问题：如果模型已经知道怎么求解，环境还要做什么？

## 从缺叠层的工程接手

给一对宽 200 µm、边间距 100 µm 的线，假设到连续地平面的介质厚 100 µm、相对介电常数 4。保留这些条件，先当成零厚度金属，再换 35 µm 矩形铜，最后填平线间空隙并在铜上覆盖 15 µm 介质（相对介电常数 3.8）。二维准静态差分结果是 **88.70 → 77.66 → 69.13 Ω**。只拿用例中的 90 Ω ±10% 作示意，第一种在内，后两种在外。

三者都是**合成截面**。不是嘉立创叠层、打样数据或 USB 合规测试；也不是在暗示第三种更接近某块真板。没有原始叠层时，三个结果都不能用来确认那块板。让模型继续跑假设分析有用；禁止它探索，或让默认参数悄悄补全签核，两种做法都不合适。

## 调研与分工

| 候选 | 许可证及维护证据 | 本轮实际做了什么 |
| --- | --- | --- |
| [scikit-rf 2.3.0](https://github.com/scikit-rf/scikit-rf/blob/v2.3.0/LICENSE.txt) | BSD-3-Clause，[PyPI](https://pypi.org/project/scikit-rf/2.3.0/) 2026-12-01 发布 | 直接调用 [`MLine.analyse_quasi_static`](https://github.com/scikit-rf/scikit-rf/blob/v2.3.0/skrf/media/mline.py) 的 Hammerstad–Jensen、Wheeler 单线公式，不自行移植。此接口无相邻线和覆盖层输入，不拿单线数补空格 |
| [scikit-fem 12.0.2](https://github.com/kinnala/scikit-fem/tree/12.0.2) | BSD-3-Clause，[PyPI](https://pypi.org/project/scikit-fem/12.0.2/) 2026-06-05 发布 | 复用四边形网格、一次基函数、Laplace 组装、边界消元及 SciPy 求解。实验只写截面、材料、激励、能量换算和对照。通用库不认识 PCB、叠层来源和端口 |
| [Palace](https://github.com/awslabs/palace/blob/913745acd575bc7af72f2883e52e8fe3b3a5c057/LICENSE) | 主项目 Apache-2.0，[v0.20.0](https://github.com/awslabs/palace/releases/tag/v0.20.0) 2026-11-23 发布 | 只查官方源码与回归数据；本机未找到 `palace`。实际构建依赖、Windows 部署和同截面性能未验。不能据此直接选用，也不能因为 openEMS 是 GPL 排除全部场求解器 |

[Palace 的二维例子](https://github.com/awslabs/palace/blob/913745acd575bc7af72f2883e52e8fe3b3a5c057/docs/src/examples/cpw2d.md)是硅基共面波导，按功率和电压积分定义阻抗。同一截面的[两行数据](https://github.com/awslabs/palace/blob/913745acd575bc7af72f2883e52e8fe3b3a5c057/test/data/regression/ref/cpw2d/thin/mode-Z.csv)实部约 38.68、12.15 Ω；官方明确提醒模态次序可能变化。它的[微带例子](https://github.com/awslabs/palace/blob/913745acd575bc7af72f2883e52e8fe3b3a5c057/docs/src/examples/microstrip.md)又是有限宽地。直接拿第一行与下面的差分结果比大小没有意义。

## 实验方法与结果

[独立脚本](../experiments/microstrip-review.py)。均匀直线、无损非磁介质、理想导体。按介质厚度 h 归一化，底部接地，外侧和上边界默认零法向通量。单线用对称半域，恢复全域能量；对称差分线用反相激励，中面为虚地，按半域取每根线的奇模电容。导体 1 V，分别求全真空和加载介质后的单位长度电容 `C₀, C = ε₀ vᵀK v`（各取对应相对介电常数组装的 K，单线另乘 2）。`Z = 1/(c√(C₀C))`，差分值为 `2Z_odd`。不模拟弯角、换层、损耗、梯形蚀刻、色散或参考面开缝。

| w/h | Dk | 间距/h | 铜厚/h | 覆盖/h | FEM48 Ω | H–J Ω | Wheeler Ω |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0.5 | 4 | — | 0 | 0 | 99.335 | 99.437 | 99.608 |
| 2 | 4 | — | 0 | 0 | 50.811 | 50.811 | 50.784 |
| 4 | 4 | — | 0 | 0 | 31.952 | 31.958 | 31.818 |
| 2 | 2 | — | 0 | 0 | 68.342 | 68.346 | 68.411 |
| 2 | 6 | — | 0 | 0 | 42.269 | 42.260 | 42.213 |
| 2 | 4 | 0.5 | 0 | 0 | 80.204 | — | — |
| 2 | 4 | 1 | 0 | 0 | 88.701 | — | — |
| 2 | 4 | 3 | 0 | 0 | 97.900 | — | — |
| 2 | 4 | — | 0.35 | 0 | 47.240 | 47.122 | 47.353 |
| 2 | 4 | — | 0.35 | 0.15 | 44.012 | — | — |
| 2 | 4 | 1 | 0.35 | 0 | 77.663 | — | — |
| 2 | 4 | 1 | 0.35 | 0.15 | 69.133 | — | — |

- **数值自检**：每个几何分段用 12、24、48 个余弦加密单元。以 32h 外界、48 分为分母，24 分最大偏移 0.231% 以内；外界接地最大偏移 0.205% 以内；外界移到 64h 最大偏移 0.097% 以内（末段网格也改变了）。这是敏感性检查，不是误差上界。六个可比单端样本，H–J 和 Wheeler 与 FEM48 的最大相对差约 0.249%、0.420%。差分与覆盖层没有独立金值。
- **反例与回归**：三组绝缘侧壁平行板对解析解相对差均小于 10⁻⁹；缺 Dk 拒算。间距 20h 时比两倍单线值低约 0.30%；临时移除差分的倍数后，远距断言失败。初次试用 `MLine` 整个频域流程时，非零铜厚而 `rho=None` 引发 `AttributeError`；改调准静态方法，没为损耗猜电阻率。

## 复现与代价

Windows，Python 3.12.1，uv 0.11.6。仓库根目录用 Git Bash，全部依赖在临时环境，未改产品锁文件。

```bash
set -euo pipefail
d=$(mktemp -d)
uv venv --python 3.12.1 "$d/env"
p="$d/env/Scripts/python.exe" # POSIX 改为 "$d/env/bin/python"
uv pip install --python "$p" --only-binary :all: scikit-fem==12.0.2 scikit-rf==2.3.0 numpy==2.5.5 scipy==1.18.1 pandas==3.1.2 python-dateutil==4.0.0 typing-extensions==4.16.0 tzdata==2026.6
for i in 1 2 3; do time "$p" -I docs/experiments/microstrip-review.py > "$d/$i"; done
sha256sum "$d"/{1,2,3}
```

三次启动到退出 16.754、16.451、16.754 s，含所有试算和对照，不是单截面耗时。五位小数文本在本机三次完全相同（Windows 换行，SHA-256 `4fbc1db23fa7cacd9b679e05ef5e636873ed50c579109da25571e91b36e5d628`）。环境 8 个包，`du -sh` 196 MiB，不是产品增量。没有测跨平台逐位一致或隔离运行成本。

## 对架构的建议

**保留 D35 的闭式初算与独立二维复核，优先复用数值底座。** 模型可以选参数、提出反例和实验；官方模块负责把工程截面、材料出处、参考导体、激励、模态、边界、版本和精度条件对应起来，核验层独立查资格与覆盖。暂不把任何求解器类型写进核心协议，也不把此脚本作为已获资格的插件。当前只是研究，不改变 D35 的自写复核要求。

下一步先取已锁版的 4/6 层截面、实际厂方改宽前后读数和实测报告，在同几何、同端口下盲比独立工具与待选实现。若现成工具满足准确度、部署和稳定性要求，再提交是否替代自写部分的裁决；未满足前不因这十二行样本取消独立复核。差分模态未确认、缺叠层或缺原始证据时只能给出假设结果，不能判整板通过。
