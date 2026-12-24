import { mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { describe, expect, it } from "vitest";
import { createProjectDir, projectName } from "./new-project";

describe("projectName", () => {
  it("取第一句话里能当名字的一截", () => {
    expect(projectName("帮我做一块温湿度小板，用 USB-C 供电")).toBe("温湿度小板");
    expect(projectName("3.3 V 转 1.8 V 的电源板")).toBe("3.3 V 转 1.8 V 的电源板");
    expect(projectName("做个鱼缸提醒器。超过 30 度要响")).toBe("鱼缸提醒器");
  });

  it("路径字符、保留名、结尾的点和超长都处理掉", () => {
    expect(projectName('..\\..\\evil/<a>:"b"|c?*')).not.toMatch(/[<>:"/\\|?*]|^\./);
    expect(projectName("CON")).toBe("CON 板");
    expect(projectName("lpt1.board")).toBe("lpt1.board 板");
    expect(projectName("小板... ")).toBe("小板");
    expect([...projectName("长".repeat(80))]).toHaveLength(20);
    expect(projectName("  \u202e。")).toBe("新板子");
  });
});

describe("createProjectDir", () => {
  it("重名加序号，已经有的文件夹和里面的东西原样不动", async () => {
    const root = join(mkdtempSync(join(tmpdir(), "nexteda-new-")), "还没有的上级");
    mkdirSync(join(root, "小板"), { recursive: true });
    writeFileSync(join(root, "小板", "keep.txt"), "原来的");
    expect(basename(await createProjectDir(root, "小板"))).toBe("小板 2");
    expect(basename(await createProjectDir(root, "小板"))).toBe("小板 3");
    expect(readFileSync(join(root, "小板", "keep.txt"), "utf8")).toBe("原来的");
    expect(readdirSync(join(root, "小板 2"))).toEqual([]);
  });

  it("同名的文件挡着也换一个名字；上级建不了就抛出原因", async () => {
    const root = mkdtempSync(join(tmpdir(), "nexteda-new-"));
    writeFileSync(join(root, "小板"), "是个文件");
    expect(basename(await createProjectDir(root, "小板"))).toBe("小板 2");
    await expect(createProjectDir(join(root, "小板", "下面"), "x")).rejects.toThrow();
  });
});
