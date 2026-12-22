import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { MAX_NOTICES_BYTES, NOTICES_FILE, readNotices } from "./notices";

const resourcesPath = join("C:", "Program Files", "NextEDA", "resources");

describe("第三方许可声明", () => {
  it("开发环境没有这份文件：照实说，不读磁盘", async () => {
    const result = await readNotices({
      packaged: false,
      resourcesPath,
      read: async () => {
        throw new Error("不该读");
      },
    });
    expect(result).toMatchObject({ state: "missing" });
    expect(result.state === "missing" && result.reason).toContain("开发环境");
    expect(result.state === "missing" && result.reason).toContain(NOTICES_FILE);
  });

  it("安装包里：读 resources 目录下的那份", async () => {
    const reads: string[] = [];
    const result = await readNotices({
      packaged: true,
      resourcesPath,
      size: async () => 10,
      read: async (p) => {
        reads.push(p);
        return "Node.js ...";
      },
    });
    expect(reads).toEqual([join(resourcesPath, NOTICES_FILE)]);
    expect(result).toEqual({ state: "found", text: "Node.js ...", path: join(resourcesPath, NOTICES_FILE) });
  });

  it("安装包里没有这个文件：说安装可能不完整；别的读错误带上原因；太大的不读", async () => {
    const enoent = Object.assign(new Error("no such file"), { code: "ENOENT" });
    const missing = await readNotices({
      packaged: true,
      resourcesPath,
      size: async () => {
        throw enoent;
      },
    });
    expect(missing.state === "missing" && missing.reason).toContain("不完整");
    const denied = await readNotices({
      packaged: true,
      resourcesPath,
      size: async () => 1,
      read: async () => {
        throw Object.assign(new Error("EACCES: permission denied"), { code: "EACCES" });
      },
    });
    expect(denied.state === "missing" && denied.reason).toContain("permission denied");
    let read = false;
    const big = await readNotices({
      packaged: true,
      resourcesPath,
      size: async () => MAX_NOTICES_BYTES + 1,
      read: async () => {
        read = true;
        return "";
      },
    });
    expect(big.state).toBe("missing");
    expect(read).toBe(false);
  });
});
