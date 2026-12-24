// 设置落盘：非密钥的 settings.json 和加密后的 secrets.json 都在 Electron 的用户数据目录里，
// 不进项目目录、不进日志和会话文件。加密由外面传入（safeStorage 的异步接口），所以能用假加密单测。
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { join } from "node:path";
import {
  DEFAULT_SETTINGS,
  envKeyAllowed,
  KEY_ENV,
  PROVIDER_IDS,
  type ProviderId,
  type Settings,
  type SettingsUpdate,
  type SettingsView,
} from "../shared/settings";

export interface SecretCrypto {
  /** 不能加密时给出原因（Linux 上没有密码管理器、后端是明文等）；能加密返回 undefined */
  unavailableReason(): Promise<string | undefined>;
  encrypt(plain: string): Promise<Buffer>;
  /** `reEncrypt` 为真表示系统换了密钥，应重新加密保存 */
  decrypt(cipher: Buffer): Promise<{ plain: string; reEncrypt: boolean }>;
}

type SecretsFile = Partial<Record<ProviderId, string>>;

export class SettingsStore {
  constructor(
    private readonly dir: string,
    private readonly crypto: SecretCrypto,
  ) {}

  async load(): Promise<Settings> {
    const raw = await readJson(join(this.dir, "settings.json"));
    // 读到坏文件或旧格式就回默认，不让设置页进不去
    const lead = (raw as { lead?: Settings["lead"] } | null)?.lead;
    return lead?.provider && lead.model ? (raw as Settings) : DEFAULT_SETTINGS;
  }

  async view(env: Readonly<Record<string, string | undefined>> = {}): Promise<SettingsView> {
    // 能解开才算「已保存」：换了系统账户后解不开的，界面上要显示未保存，让用户重填
    const stored = await this.decryptKeys();
    const reason = await this.crypto.unavailableReason();
    const settings = await this.load();
    const present = (id: ProviderId) => (env[KEY_ENV[id]] ?? "").trim() !== "";
    const perProvider = (test: (id: ProviderId) => boolean) =>
      Object.fromEntries(PROVIDER_IDS.map((id) => [id, test(id)])) as Record<ProviderId, boolean>;
    return {
      settings,
      keys: Object.fromEntries(PROVIDER_IDS.map((id) => [id, id in stored])) as Record<ProviderId, boolean>,
      envKeys: perProvider(present),
      envInUse: perProvider((id) => present(id) && envKeyAllowed(settings, env, id)),
      encryption: reason === undefined ? { available: true } : { available: false, reason },
    };
  }

  /** 保存；设了新密钥但这台机器不能加密时整个保存都拒绝，不落明文 */
  async save(update: SettingsUpdate): Promise<{ ok: true } | { ok: false; reason: string }> {
    const newKeys = Object.entries(update.keys).filter(([, key]) => typeof key === "string");
    if (newKeys.length > 0) {
      const reason = await this.crypto.unavailableReason();
      if (reason !== undefined) return { ok: false, reason: `这台机器不能加密保存密钥：${reason}` };
    }
    const secrets = await this.readSecrets();
    for (const [id, key] of Object.entries(update.keys) as [ProviderId, string | null][]) {
      if (key === null) delete secrets[id];
      else secrets[id] = (await this.crypto.encrypt(key)).toString("base64");
    }
    await mkdir(this.dir, { recursive: true });
    await writeAtomic(join(this.dir, "secrets.json"), secrets);
    await writeAtomic(join(this.dir, "settings.json"), update.settings);
    return { ok: true };
  }

  /** 解出全部已保存的密钥，只给启动 Worker 用，不经过渲染进程 */
  async decryptKeys(): Promise<Partial<Record<ProviderId, string>>> {
    const secrets = await this.readSecrets();
    const out: Partial<Record<ProviderId, string>> = {};
    let rewrite = false;
    for (const id of PROVIDER_IDS) {
      const stored = secrets[id];
      if (typeof stored !== "string") continue;
      try {
        const { plain, reEncrypt } = await this.crypto.decrypt(Buffer.from(stored, "base64"));
        out[id] = plain;
        if (reEncrypt) {
          secrets[id] = (await this.crypto.encrypt(plain)).toString("base64");
          rewrite = true;
        }
      } catch {
        // 解不开（换了系统账户、文件被改）：当没保存，界面上会显示未保存，用户重填
      }
    }
    if (rewrite) await writeAtomic(join(this.dir, "secrets.json"), secrets);
    return out;
  }

  private async readSecrets(): Promise<SecretsFile> {
    const raw = await readJson(join(this.dir, "secrets.json"));
    return raw && typeof raw === "object" ? (raw as SecretsFile) : {};
  }
}

async function readJson(file: string): Promise<unknown> {
  try {
    return JSON.parse(await readFile(file, "utf8"));
  } catch {
    return null;
  }
}

/** 先写临时文件再改名：写一半断电不会留下半个 JSON */
async function writeAtomic(file: string, value: unknown): Promise<void> {
  const tmp = `${file}.tmp`;
  await writeFile(tmp, JSON.stringify(value, null, 2), "utf8");
  await rename(tmp, file);
}
