# UNI-T UT61E+ 万用表（`nexteda.dev-ut61eplus`）

通过随表的 USB 线（CP2110，`10c4:ea80`，系统自带 HID 驱动）读表头上的数字。USB 由 NextEDA 代开，插件只碰得到这根线。**真机未验证**。

在工程根目录 `workbench.json` 里写：

```json
{ "version": 1, "prototype": "P1",
  "instruments": { "dmm1": { "device": "hid:10c4:ea80", "profile": "ut61eplus" } } }
```

读到什么：7 位显示文本、单位、HOLD/REL/MIN/MAX/低电量等标志、多次读数是否一致、是否超量程。量程和模式要先连续 3 秒不变。HOLD 时不给数值（冻住的数字可能和单位对不上）。协议表对过厂家文档，但**没有在真表上试过**（见 `docs/UT61E+仪器插件.md`），所以每次结果都是 `unverified`，不会自己变成 `measurement` 证据；要记实测，看着表头把数和单位记下来，走人工确认。不发任何按键命令。另一种线（CH9329）还不支持。
