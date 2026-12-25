# UNI-T UT61E+ 驱动（`nexteda.dev-ut61eplus`，#298）

**真机未验证**：用户 2026-12-22：「目前手上没有仪器，这个插件以后再实测，先做好」。只对着一个模拟 USB 线的本机端口测过，档案状态 `simulated`，读数一律 `unverified`。

## 出处

| 来源 | 用了什么 | 状态 |
|---|---|---|
| issue #298 的协议要点 | 握手特性报告、请求帧、校验和 | 请求帧自带的校验和算得对 |
| github.com/antoinecellerier/dmm-tools `docs/research/ut61eplus/reverse-engineered-protocol.md` 及 ut61-family 同名文件（仓库 GPL-3.0） | 帧布局、模式与量程的单位表、标志位、换档时的旧数字、OL 写法。**只读文档取协议事实，没有读、拷、链接任何代码** | 它自称对照过厂家文档、厂家软件和一块真 UT61E+ |
| github.com/MarcosPoier/ut61eplus-logger（MIT）的单位表 | 脚本比对 57 格全部一致（派工时由协调会话完成） | 它的参考资料里列了上面那份笔记，**不算独立印证** |
| 优利德《UT61+系列通讯协议》（pptx，180,668 字节，2023-08-16，官网 UT61E+ 产品页 meters.uni-trend.com.cn/content/1301.html） | — | **厂家文档：未核对**（没有下载） |
| Silicon Labs AN434 | CP2110 的报告分帧与 UART 配置字段 | PDF 没有下载核对 |

`ljakob/unit_ut61eplus`（GPL-3.0）的内容没有看。`mwuertinger/ut61ep`（GPL-2.0）：协调会话看过它 README 里的协议说明，没看代码。`MarcosPoier/ut61eplus-logger`（MIT）：协调会话读过 `meter.py`，只用来比对单位表。实现本插件时两个都没有打开。

## 设计

- `hidapi`（MIT，纯 Rust 后端 `windows-native`、`linux-native-basic-udev`）打开 `10c4:ea80`。CH9329 线（`1a86:e429`）认得出但不支持，错误里直说。
- 只发三个设置串口的特性报告和读数请求帧，不发任何按键命令。
- 帧：`AB CD 10` + 模式、量程、7 字节显示、2 字节条图、3 字节标志、2 字节大端累加和。单位表和标志位见 `plugins/dev-ut61eplus/src/meter.rs`；表里没有的模式或量程只给原始字节。
- **换档不立刻信**：自动量程时，表会拿旧数字配新量程字节发出来，没有标志（公开笔记记录电容档最长 2.9 秒）。所以模式和量程要连续 3 秒不变（比记录到的最长值多一点）才取样，取这段时间里最后几帧；10 秒内稳不下来报 `not_settled`。代价是每次读数至少 3 秒。
- HOLD、REL、MIN/MAX、峰值时显示的不是当前值，写进原因。HOLD 时**不给数值**（只给显示文本和标志）：换档途中按下 HOLD，数字冻住而量程字节还在变，之后一直是旧数字配新单位，等多久都不会好；AC+DC 交替发两个分量，分开统计；OL 的几种写法去掉空格和小数点后判断，保留负号；NCV 不出读数。
- 结果不带顶层 `quantity`，宿主因此不会从它生成 `measurement`（#296）。要记实测，看着表头走人工确认。

变异对照（逐条去掉后测试变红）：校验和、帧长度、3 秒稳定、换档重计时、10 秒上限（去掉后测试挂住不返回）、HOLD 时不给数值、HOLD 写进原因、低电量、未知模式不给单位、不出顶层 `quantity`、`unverified`、`simulated`、OL 负号、串口配置字节。

## 没做的

- 真机、厂家文档核对、厂商软件同时开着能否读、拔插和自动关机后的表现。
- CH9329 线；按键命令。
