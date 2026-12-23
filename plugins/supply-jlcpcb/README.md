# 库存和价格（JLCPCB 官方元件接口）

按立创编号查 JLCPCB 贴片库存和美元单价，下单前重查整张 BOM。接口说明、申请步骤、限制见 [库存价格](../../docs/库存价格.md)。

工具 `stock_check`：`items`（编号和每板用量）或 `bomFile`（导出的 BOM）、`boards`、`candidates`。

密钥由用户在命令行录入（`nexteda-host credentials set jlcpcb-openapi`），宿主每次调用时交给本插件，本插件不保存。没有密钥时库存一律是未知。
