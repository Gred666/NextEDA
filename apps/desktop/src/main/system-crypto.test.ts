import { expect, it } from "vitest";
import { systemCrypto } from "./system-crypto";

const reason = (platform: NodeJS.Platform, backend: "basic_text" | "gnome_libsecret", available = true) =>
  systemCrypto(
    {
      isAsyncEncryptionAvailable: async () => available,
      getSelectedStorageBackend: () => backend,
      encryptStringAsync: async (plain) => Buffer.from(plain),
      decryptStringAsync: async (cipher) => ({ result: cipher.toString(), shouldReEncrypt: false }),
    },
    platform,
  ).unavailableReason();

it("Linux 没有密码管理器时，系统说能加密也当作不能", async () => {
  expect(await reason("linux", "basic_text")).toContain("加密形同明文");
  expect(await reason("linux", "gnome_libsecret")).toBeUndefined();
  expect(await reason("win32", "gnome_libsecret")).toBeUndefined();
  expect(await reason("win32", "gnome_libsecret", false)).toBe("系统没有可用的密钥存储");
});
