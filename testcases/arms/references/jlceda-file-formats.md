# 嘉立创导出文件的格式说明

给模型对照实验的 A、B 组用（#356，`docs/模型对照实验.md`）：嘉立创导出的网表、BOM、坐标文件、板子快照、Gerber 和钻孔文件里各字段是什么意思。这份是仓库自己写的说明，依据是 `plugins/pack-schematic-review/references/netlist-format.md`、`docs/制造文件独立对账插件.md` 第 3、4 行的实测记录和 `docs/嘉立创CLI适配器.md`，不是嘉立创官方文档的拷贝。只讲格式，不讲哪个器件怎么接、哪个脚是什么。

## 网表 `.enet`（嘉立创自家格式，JSON）

```json
{
  "version": "2.0.0",
  "components": {
    "<器件 UID>": {
      "props": { "Unique ID": "…", "Designator": "R99", "Value": "10k", "Footprint": "<封装 UUID>", "FootprintName": "R0402" },
      "pinInfoMap": { "1": { "number": "1", "name": "1", "net": "NET_A" } }
    }
  },
  "designRule": { "netRule": {} }
}
```

- `components` 以器件 UID 为键。`props.Designator` 是位号（多部件器件可能是 `U1A`、`U1B`）。
- `props` 里常见的还有 `Value`（可能缺，也可能是 `={…}` 这样的表达式）、`Manufacturer Part`（制造商料号）、`Supplier Part`（立创料号，形如 `C` 加数字）、`LCSC Part Name`、`Description`、`Add into BOM`（`yes`/`no`）。封装的名字在 `FootprintName`（或 `Supplier Footprint`）；`Footprint`、`Symbol`、`Device` 是嘉立创内部的 UUID，不是名字。
- `pinInfoMap` 以引脚号为键（字符串，可能是 `A5` 这类）；每项有 `number`（脚号）、`name`（脚名）、`net`（所在网络）。`net` 为空字符串表示没接。
- 网络就是把所有引脚按 `net` 归在一起；以 `$` 开头的是自动生成的网络名。`designRule.netRule` 以网络名为键，可能列着没有任何引脚的旧网络。
- 网表里没有引脚的电气类型，也没有「不接」标记。

## BOM `bom.csv`

- 编码是 UTF-16LE，文件开头两个字节是 `FF FE`；虽然叫 `.csv`，分隔符是制表符，不是逗号。按 UTF-8 读会是乱码。
- 第一行是列名。常见列：`Designator`（位号；一行可能写多个位号，用逗号隔开）、`Quantity`（数量）、`Supplier Part`（立创料号）、`Footprint`（封装）。也可能有 `Value`、`Manufacturer Part` 等。
- 从嘉立创界面手工导出的可能是 UTF-8 或 GBK、逗号分隔，列名可能是中文，或写成 `LCSC Part #`。

## 坐标文件 `positions.csv`（贴片用，又叫 CPL）

- 编码和分隔符同 BOM：UTF-16LE 带 `FF FE`，制表符分隔。
- 每个值可能用双引号括起来。常见列：`Designator`（位号）、`Footprint`、`Mid X` / `Mid Y`（器件中心）、`Ref X` / `Ref Y`（器件参考点）、`Pad X` / `Pad Y`（1 号焊盘），坐标带 `mm` 后缀（如 `12.50mm`）；`Layer`（`T` 顶面，`B` 底面）、`Rotation`（贴装角，单位度）。
- 手工导出的可能只有其中几列，层写成 `Top` / `Bottom`。

## 板子快照 `snapshot.json`

从嘉立创 PCB 读出来的一份板子数据，给制造文件对账用。有两种写法，先看 `coordUnit`：`mm` 时坐标字段带 `Mm` 后缀、单位毫米；`mil` 时没有后缀的 `x`、`y`、`diameter`、`hole` 等是 mil（1 mil = 0.0254 mm），带 `Mm` 后缀的字段仍是毫米。

| 字段 | 内容 |
| --- | --- |
| `layerCount` | 铜层数 |
| `boardOutline` | 板框：`widthMm`、`heightMm`，可能还有 `minXMm`、`minYMm` 和多边形顶点 `points`（每个 `xMm`、`yMm`） |
| `vias` | 过孔：一个列表（每个 `xMm`、`yMm`、`holeMm`），或以过孔 id 为键的表（每个 `x`、`y`、`diameter`、`hole`、`net`，单位按 `coordUnit`） |
| `holes` | 钻孔（可能没有）：每个 `xMm`、`yMm`、`holeMm`、`plated`、`kind`、`net` |
| `parts` | 以位号为键：`supplier_part`（立创料号），可能还有 `footprint`（封装）或原理图上的 `pins` |
| `placements` | 以位号为键：位置（`xMm`、`yMm`，或按 `coordUnit` 的 `x`、`y`）、`layer`（1 顶面，2 底面）、`rotation`（度）、`footprint`、`pads`（每个焊盘的 `padNumber`、`xMm`、`yMm`、`net`，可能还有 `layer`） |
| `nets` | 以网络名为键，值是 `位号.焊盘号` 的列表；可能另有 `pcbNets`（PCB 上的同一张表）、`wires`（走线）等 |

## Gerber 与钻孔文件

- 一层一个文件，文件名后缀表示层：`.GTL` 顶层铜、`.GBL` 底层铜、`.GTS` / `.GBS` 顶、底阻焊、`.GKO` 板框（也可能有 `.GTO` / `.GBO` 丝印、`.GTP` / `.GBP` 钢网，四层板还有内层）。
- Gerber 是 RS-274X 文本：`%MOMM*%` 表示毫米；`%FSLAXnmYnm*%` 表示坐标是整数，最后 `m` 位是小数，比如 `%FSLAX36Y36*%` 是 10⁻⁶ mm（`X10000000` 即 10 mm），`%FSLAX45Y45*%` 是 10⁻⁵ mm（`X1000000` 即 10 mm），按文件头里写的读；`%ADD10C,0.8*%` 定义 10 号圆形孔径（直径 0.8 mm）；`D03` 是在该点闪一个焊盘，`D02` 移动、`D01` 画线。
- 钻孔文件 `.DRL` 是 Excellon 文本：`T01C0.300` 定义 1 号刀（直径 0.3 mm），之后每行一个孔的坐标。头里写的坐标格式和实际坐标的写法可能不一致（`docs/制造文件独立对账插件.md` 第 3 行有实测说明），按实际出现的数读。
