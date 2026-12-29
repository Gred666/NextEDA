import type { SafeStorage } from "electron";
import type { SecretCrypto } from "./settings-store";

/**
 * 密钥用系统的加密保存（Windows 是 DPAPI），异步接口：同步的那三个在 Electron 46 移除。Linux 上后端是明文（basic_text）
 * 等于没有保护，当作不能加密，设置页拒绝收密钥（docs/桌面端.md「设置与密钥」）
 */
export function systemCrypto(
  storage: Pick<
    SafeStorage,
    "isAsyncEncryptionAvailable" | "getSelectedStorageBackend" | "encryptStringAsync" | "decryptStringAsync"
  >,
  platform: NodeJS.Platform,
): SecretCrypto {
  return {
    async unavailableReason() {
      if (!(await storage.isAsyncEncryptionAvailable())) return "系统没有可用的密钥存储";
      if (platform === "linux" && storage.getSelectedStorageBackend() === "basic_text") {
        return "没有检测到密码管理器（gnome-libsecret 或 kwallet），加密形同明文";
      }
      return undefined;
    },
    encrypt: (plain) => storage.encryptStringAsync(plain),
    async decrypt(cipher) {
      const { result, shouldReEncrypt } = await storage.decryptStringAsync(cipher);
      return { plain: result, reEncrypt: shouldReEncrypt };
    },
  };
}
