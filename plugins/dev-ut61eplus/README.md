# UNI-T UT61E+ 万用表（`nexteda.dev-ut61eplus`）

通过随表的 USB 线（CP2110，`10c4:ea80`，系统自带 HID 驱动）读表头上的数字。**真机未验证**。

在工程根目录 `workbench.json` 里写：

```json
{ "version": 1, "prototype": "P1",
  "instruments": { "dmm1": { "device": "hid:10c4:ea80", "profile": "ut61eplus" } } }
```

读到什么：7 位显示文本、能解析时的数值、多次读数是否一致、是否 OL。**读不到单位，也看不出 HOLD、REL、MIN/MAX、低电量**（这些位的定义没有可用的出处），所以每次结果都是 `unverified`，不会自己变成 `measurement` 证据；要记实测，看着表头把数和单位记下来，走人工确认。不发任何按键命令。
