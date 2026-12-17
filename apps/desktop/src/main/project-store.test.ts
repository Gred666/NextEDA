import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { ProjectStore } from "./project-store";

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "nexteda-project-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

describe("ProjectStore", () => {
  it("没打开项目：没有目录，谈不上信任", async () => {
    const store = new ProjectStore(dir);
    expect(await store.get()).toEqual({ dir: null, trusted: false });
    expect(await store.setTrusted(true)).toEqual({ dir: null, trusted: false });
  });

  it("打开的项目默认没有信任；信任和取消都落盘，换个实例还在", async () => {
    const store = new ProjectStore(dir);
    expect(await store.open(join(dir, "a"))).toEqual({ dir: join(dir, "a"), trusted: false });
    expect((await store.setTrusted(true)).trusted).toBe(true);
    expect(await new ProjectStore(dir).get()).toEqual({ dir: join(dir, "a"), trusted: true });
    expect((await store.setTrusted(false)).trusted).toBe(false);
    expect((await new ProjectStore(dir).get()).trusted).toBe(false);
  });

  it("信任按目录记：换目录要重新信任，换回来还信任", async () => {
    const store = new ProjectStore(dir);
    await store.open(join(dir, "a"));
    await store.setTrusted(true);
    expect((await store.open(join(dir, "b"))).trusted).toBe(false);
    expect((await store.open(join(dir, "a"))).trusted).toBe(true);
  });

  it("信任互不覆盖：信任了 b 以后 a 的信任还在", async () => {
    const store = new ProjectStore(dir);
    await store.open(join(dir, "a"));
    await store.setTrusted(true);
    await store.open(join(dir, "b"));
    await store.setTrusted(true);
    expect((await store.open(join(dir, "a"))).trusted).toBe(true);
    expect((await store.open(join(dir, "b"))).trusted).toBe(true);
  });

  it.skipIf(process.platform !== "win32")("Windows：大小写不同的写法算同一个目录", async () => {
    const store = new ProjectStore(dir);
    await store.open(join(dir, "Proj"));
    await store.setTrusted(true);
    expect((await store.open(join(dir, "PROJ"))).trusted).toBe(true);
  });

  it("同一个目录的不同写法（末尾斜杠）算同一个", async () => {
    const store = new ProjectStore(dir);
    await store.open(join(dir, "a"));
    await store.setTrusted(true);
    expect((await store.open(`${join(dir, "a")}/`)).trusted).toBe(true);
  });

  it("关闭项目只清目录，信任记录保留", async () => {
    const store = new ProjectStore(dir);
    await store.open(join(dir, "a"));
    await store.setTrusted(true);
    expect(await store.close()).toEqual({ dir: null, trusted: false });
    expect((await store.open(join(dir, "a"))).trusted).toBe(true);
  });

  it("文件损坏或字段类型不对时当没有，不抛错", async () => {
    writeFileSync(join(dir, "project.json"), "{坏的");
    expect(await new ProjectStore(dir).get()).toEqual({ dir: null, trusted: false });
    writeFileSync(join(dir, "project.json"), JSON.stringify({ dir: 5, trusted: 5 }));
    expect(await new ProjectStore(dir).get()).toEqual({ dir: null, trusted: false });
    writeFileSync(join(dir, "project.json"), JSON.stringify({ dir: join(dir, "a"), trusted: 5 }));
    expect(await new ProjectStore(dir).get()).toEqual({ dir: join(dir, "a"), trusted: false });
  });

  it("只写 project.json，不留临时文件", async () => {
    const store = new ProjectStore(dir);
    await store.open(join(dir, "a"));
    expect(JSON.parse(readFileSync(join(dir, "project.json"), "utf8"))).toMatchObject({
      dir: join(dir, "a"),
    });
    expect(() => readFileSync(join(dir, "project.json.tmp"))).toThrow();
  });
});
