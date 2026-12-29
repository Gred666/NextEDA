# SCPI 仪器档案

`nexteda.dev-scpi` 用的档案：每份写明型号、命令、量程和出处。**全部未经真机验证**（`verificationStatus: simulated`）。

- `profiles/rigol-dp800.json`：普源 DP800 系列直流电源。命令和量程抄自 RIGOL《DP800 Series Programming Guide》（2021 年 6 月），页码和文件 SHA-256 记在档案的 `source` 里。
- `profiles/scpi-dmm-34465a.json`：Keysight Truevolt 系列万用表的电压读数。**厂商手册没有核过**，命令依据 SCPI-1999 的通用写法。
- `profiles/rigol-ds1000z.json`：普源 MSO1000Z/DS1000Z 系列示波器。命令、量程、分块上限和缩放公式抄自 RIGOL《MSO1000Z/DS1000Z Series Digital Oscilloscope Programming Guide》（2015 年 12 月），页码和文件 SHA-256 记在档案的 `source` 里。
- `profiles/rigol-dho800.json`：普源 DHO800/DHO900 系列示波器。命令、量程和缩放公式抄自 RIGOL《DHO800/DHO900 Series Programming Guide》（2024），章节页码和文件 SHA-256 记在档案的 `source` 里。

档案编译进驱动插件，改了档案要重新构建 `nexteda-dev-scpi`。新增型号时，每条上限和命令都要写出手册页码；手册里型号之间有差别的按型号分开写。
