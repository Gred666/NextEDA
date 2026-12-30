# 库存和价格（JLCPCB 官方元件接口）

按立创编号查 JLCPCB 贴片库存和美元单价，下单前重查整张 BOM。

工具 `stock_check`：`items`（编号和每板用量）或 `bomText`（导出的 BOM 的文字）、`boards`、`candidates`（同型号的其他编号）、`previousUnitPricesUsd`（上次的单价，涨了的会列出来）。

要用你自己的 JLCPCB 接口密钥：先在 <https://api.jlcpcb.com/> 申请，再在终端运行 `nexteda-host credentials set nexteda.supply-jlcpcb` 录入。密钥由 NextEDA 填进请求，本插件看不到。没有录入时什么都不查，库存一律是未知。

本插件只把编号发给 `open.jlcpcb.com`，不读工程里的文件。
