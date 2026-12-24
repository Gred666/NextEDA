import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS, type Settings } from "../shared/settings";
import { type SecretCrypto, SettingsStore } from "./settings-store";

/** 假加密：反转字节再加前缀，足以证明落盘的不是明文、读回来要解 */
function fakeCrypto(opts: { reason?: string; reEncrypt?: boolean } = {}): SecretCrypto & { fail: boolean } {
  const c = {
    fail: false,
    unavailableReason: async () => opts.reason,
    encrypt: async (plain: string) => Buffer.from(`ENC:${[...plain].reverse().join("")}`),
    decrypt: async (cipher: Buffer) => {
      if (c.fail) throw new Error("different user");
      return {
        plain: [...cipher.toString().slice(4)].reverse().join(""),
        reEncrypt: opts.reEncrypt ?? false,
      };
    },
  };
  return c;
}

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "nexteda-settings-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const settings: Settings = { lead: { provider: "openai", model: "gpt-x", effort: "high" } };
const allFiles = () =>
  readdirSync(dir)
    .map((f) => readFileSync(join(dir, f), "utf8"))
    .join("\n");

describe("SettingsStore", () => {
  it("没有文件时是默认设置、没有密钥", async () => {
    const view = await new SettingsStore(dir, fakeCrypto()).view();
    expect(view.settings).toEqual(DEFAULT_SETTINGS);
    expect(view.keys).toEqual({
      anthropic: false,
      openai: false,
      gemini: false,
      deepseek: false,
      qwen: false,
      custom: false,
    });
    expect(view.envKeys).toEqual({
      anthropic: false,
      openai: false,
      gemini: false,
      deepseek: false,
      qwen: false,
      custom: false,
    });
    expect(view.encryption).toEqual({ available: true });
  });

  it("环境变量里的密钥也算有（只报有没有，不含内容）；空白不算", async () => {
    const store = new SettingsStore(dir, fakeCrypto());
    const view = await store.view({
      ANTHROPIC_API_KEY: "sk-from-env-0123",
      OPENAI_API_KEY: "   ",
    });
    expect(view.envKeys).toEqual({
      anthropic: true,
      openai: false,
      gemini: false,
      deepseek: false,
      qwen: false,
      custom: false,
    });
    // 有不等于在用：要点过「使用」
    expect(Object.values(view.envInUse).some(Boolean)).toBe(false);
    await store.save({ settings: { ...DEFAULT_SETTINGS, useEnvKeys: ["anthropic", "openai"] }, keys: {} });
    const used = await store.view({ ANTHROPIC_API_KEY: "sk-x", OPENAI_API_KEY: "   " });
    expect(used.envInUse).toMatchObject({ anthropic: true, openai: false });
    expect(JSON.stringify(view)).not.toContain("sk-from-env-0123");
  });

  it("保存后落盘的是密文：哪个文件里都搜不到明文；视图只说已保存，不含密钥", async () => {
    const store = new SettingsStore(dir, fakeCrypto());
    expect(await store.save({ settings, keys: { openai: "sk-plain-secret-0123" } })).toEqual({ ok: true });
    expect(allFiles()).not.toContain("sk-plain-secret-0123");
    const view = await store.view();
    expect(view.keys.openai).toBe(true);
    expect(view.settings).toEqual(settings);
    expect(JSON.stringify(view)).not.toContain("sk-plain-secret-0123");
    expect(await store.decryptKeys()).toEqual({ openai: "sk-plain-secret-0123" });
  });

  it("没写的密钥保持原样，null 清除", async () => {
    const store = new SettingsStore(dir, fakeCrypto());
    await store.save({ settings, keys: { openai: "k1", gemini: "k2" } });
    await store.save({ settings, keys: { gemini: null } });
    expect(await store.decryptKeys()).toEqual({ openai: "k1" });
  });

  it("不能加密时：设新密钥被拒、什么都不写；只改设置照常", async () => {
    const store = new SettingsStore(dir, fakeCrypto({ reason: "没有密码管理器" }));
    const r = await store.save({ settings, keys: { openai: "k" } });
    expect(r).toEqual({ ok: false, reason: "这台机器不能加密保存密钥：没有密码管理器" });
    expect(readdirSync(dir)).toEqual([]);
    expect(await store.save({ settings, keys: {} })).toEqual({ ok: true });
    expect((await store.view()).encryption).toEqual({ available: false, reason: "没有密码管理器" });
  });

  it("解不开的密钥当没保存（换了系统账户）", async () => {
    const crypto = fakeCrypto();
    const store = new SettingsStore(dir, crypto);
    await store.save({ settings, keys: { openai: "k" } });
    crypto.fail = true;
    expect((await store.view()).keys.openai).toBe(false);
    expect(await store.decryptKeys()).toEqual({});
  });

  it("系统要求重新加密时，读出明文后重新加密写回，仍能解开", async () => {
    const store = new SettingsStore(dir, fakeCrypto({ reEncrypt: true }));
    await store.save({ settings, keys: { openai: "k" } });
    expect(await store.decryptKeys()).toEqual({ openai: "k" });
    expect(await store.decryptKeys()).toEqual({ openai: "k" });
    expect(allFiles()).not.toContain('"k"');
  });

  it("settings.json 损坏时回默认，不让设置页进不去", async () => {
    writeFileSync(join(dir, "settings.json"), "{坏的");
    expect((await new SettingsStore(dir, fakeCrypto()).view()).settings).toEqual(DEFAULT_SETTINGS);
  });
});
