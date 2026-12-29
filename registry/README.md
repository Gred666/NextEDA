# NextEDA 零服务器静态插件注册表模板（#579）

本目录提供一套**零自建服务器、0 托管成本、多镜像冗余 + TUF-lite Ed25519 密码学签名**的静态插件市场模板，适用于：

1. **NextEDA 官方市场**（托管在 GitHub Pages / jsDelivr / Cloudflare R2 / Gitee 等任意静态 HTTPS 镜像）；
2. **合作伙伴或企业内部市场**（如嘉立创官方、公司私有内网盘或内网静态站）。

> 本目录下的 `trust-roots.example.json` 与 `marketplace.example.json` 均由 `crates/host/tests/registry_examples.rs` 直接调用宿主严格解析器（`deny_unknown_fields`）和 Ed25519 验签链路逐字段校验，确保模板永远与代码同步。其中使用的密钥仅来自文档化测试种子，**严禁用于生产环境**。

## 为什么不需要买服务器

- **制品托管**：每个插件版本（`.zip`、`pack`、Node/Python 脚本、`.wasm` 或跨平台原生压缩包）直接作为 **GitHub Releases** 附件发布（每文件上限 2 GB，公开仓库免费无限带宽），内容由 `marketplace.json` 的 `digest`（SHA-256）钉死。
- **元数据索引**：只有一份 `< 1 MB` 的 `marketplace.json`（`schemaVersion: 3`），顶层含 `sequence`、`expires`、`trustRoots`、`pubkey`、`sig`、`plugins[]`、`withdrawn[]`，每个插件条目支持 `mirrors[]` 备用下载地址与 `endorsement`（`{ claim, pubkey, sig }`）密码学背书。
- **客户端拉取**：`nexteda-host` 通过条件请求（`ETag` / `If-None-Match` → `304 Not Modified`）与条目级 `mirrors[]` 容灾拉取；某镜像返回 5xx 或被篡改 1 字节自动切下一个镜像。

## 背书等级（平等架构，由信任根委派证书决定，而非条目自报）

| 等级（`EndorsementTier`） | 展示徽章 | 验签方式 |
|---|---|---|
| `official` | `[NextEDA 官方]` | `trust-roots.json` 中 `role: "nexteda-official"` 委派公钥 |
| `verified-vendor` | `[嘉立创官方]` 等 | 离线根密钥签发、绑定 `idPrefixes`（如 `["jlceda.", "lcsc."]`）的厂商委派公钥 |
| `audited` | `[社区已审]` | `countersignOnly: true` 审计公钥对精确 `(id, version, digest)` 联署 |
| `unverified` | `[第三方 / 未背书]` | 无有效背书，安装卡明示「没有人审过」 |

## 本目录文件

| 文件 | 说明 |
|---|---|
| `trust-roots.example.json` | `SignedTrustRoots` 示例（`{ body: { schemaVersion, version, expires, indexPubkeys, revokedPubkeys, delegations }, sig }`，测试种子签发，**不含私钥**） |
| `marketplace.example.json` | `schemaVersion: 3` 静态签名市场索引示例（含 `trustRoots`、`pubkey`、`sig`、条目级 `mirrors[]` 与 `endorsement: { claim, pubkey, sig }`） |
| `registry-check.workflow.example.yml` | 维护者复用的 GitHub Actions 审查、签名与 GitHub Pages 发布模板 |

## 维护者最小发布流（与 `nexteda-host` 实际子命令完全一致）

```powershell
# 1. 生成 Ed25519 密钥文件（根密钥离线保管，目录签名密钥放入 GitHub Environment Secret）
nexteda-host plugin keygen ./keys/root.key
nexteda-host plugin keygen ./keys/index.key

# 2. 用离线根密钥签发 trust-roots.json
nexteda-host plugin sign-roots ./trust-roots-body.json --key ./keys/root.key --out ./trust-roots.json

# 3. 为插件目录签发背书（产出 SignedEndorsement JSON，粘贴进条目 endorsement 字段）
nexteda-host plugin sign-endorsement ./my-plugin --role nexteda-official --key ./keys/official.key --out ./endorsement.json

# 4. PR 阶段校验市场全部条目（拉取制品、核对内容摘要、权限、信任根与签名）
nexteda-host market-check ./registry-working-dir --root-pubkey <64位根公钥hex>

# 5. 合并后用目录签名密钥签署 marketplace.json（写入顶层 pubkey 与 sig）
nexteda-host plugin sign-index ./registry-working-dir/marketplace.json --key ./keys/index.key --out ./registry-working-dir/marketplace.json
```

## 密钥轮换与紧急撤下

- **紧急撤下**：在 `marketplace.json` 的 `withdrawn[]` 加入插件 `id`、`versions`、`digests`、`reason` 与 `malicious: true`，递增 `sequence`、重新 `plugin sign-index` 并推送。已打开项目的 `nexteda-host` 拉取到新版索引（含命中 `304` 后的同步检查）立即停用对应插件并撤下其 MCP 工具（恶意撤下无法重新启用）。
- **防冻结保护**：索引与 `trust-roots.json` 均带 `expires`（RFC 3339 UTC），定期由 CI 续签推送；若镜像长期停留在旧版本导致过期，宿主拒绝采用。
- **密钥吊销**：在 `trust-roots.json` 的 `body.revokedPubkeys` 中加入泄露公钥的 64 位小写 hex、递增 `body.version`，由离线根密钥重签 `trust-roots.json` 发布。
