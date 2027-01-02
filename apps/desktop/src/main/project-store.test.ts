import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { keepBoard, keepSheet } from "./kept-pictures";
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

describe("最近的项目", () => {
  let clock = 0;
  const make = () => new ProjectStore(dir, () => ++clock);
  const folder = (name: string) => {
    const path = join(dir, name);
    mkdirSync(path, { recursive: true });
    return path;
  };
  const names = async (store: ProjectStore) => (await store.recent()).map((r) => r.dir);

  it("新的在前，重开的挪到最前、不重复、状态跟着走；最多 8 个", async () => {
    const store = make();
    await store.open(folder("a"));
    await store.note(folder("a"), "waiting");
    await store.open(folder("b"));
    await store.open(`${folder("a")}/`);
    expect(await names(store)).toEqual([folder("a"), folder("b")]);
    expect((await store.recent())[0]?.status).toBe("waiting");
    for (let i = 0; i < 9; i++) await store.open(folder(`p${i}`));
    expect(JSON.parse(readFileSync(join(dir, "project.json"), "utf8")).recent).toHaveLength(8);
    expect((await names(store))[0]).toBe(folder("p8"));
  });

  it("存着的图跟着列表走：移除或挤出去就删，别的留着；同一个目录的写法不同也是同一份", async () => {
    const store = make();
    const draw = (name: string, file = store.boardFile(folder(name))) => {
      mkdirSync(join(file, ".."), { recursive: true });
      writeFileSync(file, "{}");
      return file;
    };
    await store.open(folder("a"));
    await store.open(folder("b"));
    const [a, b] = [draw("a"), draw("b")];
    const sheet = draw("a", store.sheetFile(folder("a")));
    expect(a).not.toBe(b);
    expect(store.boardFile(`${folder("a")}/`)).toBe(a);
    // 写到一半应用没了
    const half = [`${a}.tmp`, `${b}.tmp`];
    for (const file of half) writeFileSync(file, "{");
    await store.forget(folder("a"));
    expect([a, sheet, b, ...half].map((file) => existsSync(file))).toEqual([false, false, true, false, true]);
    for (let i = 0; i < 8; i++) await store.open(folder(`p${i}`));
    expect(existsSync(b)).toBe(false);
  });

  it("存着的图一时删不掉：照样打开项目，下次再删", async () => {
    const store = make();
    // 拿文件夹冒充正被占用的文件：都删不掉
    const stuck = store.boardFile(folder("gone"));
    mkdirSync(stuck, { recursive: true });
    await store.open(folder("a"));
    expect(await names(store)).toEqual([folder("a")]);
    rmSync(stuck, { recursive: true });
    writeFileSync(stuck, "{}");
    await store.open(folder("a"));
    expect(existsSync(stuck)).toBe(false);
  });

  it("首页要的样子：只认记过的目录；先给板子的正面，没有板子给原理图；没画过、坏文件是 null", async () => {
    const store = make();
    await store.open(folder("a"));
    const file = store.boardFile(folder("a"));
    const look = () => store.look(folder("a"));
    const draw = (drawing: object) =>
      keepBoard(file, { drawing: { maskColorChosen: false, ...drawing }, sources: new Map() });
    expect(await look()).toBeNull();
    draw({ pcb: "<svg>pcb</svg>", top: "<svg>top</svg>" });
    expect(await look()).toEqual({ board: "<svg>top</svg>" });
    draw({ pcb: "<svg>pcb</svg>" });
    const image = { name: "nexteda://run/x/1/after.svg", mime: "image/svg+xml" as const, data: "PHN2Zy8+" };
    const sheet = store.sheetFile(folder("a"));
    keepSheet(sheet, { sheet: { image }, sources: new Map() });
    expect(await look()).toEqual({ board: "<svg>pcb</svg>" });
    writeFileSync(file, '{"drawing":');
    expect(await look()).toEqual({ sheet: image });
    writeFileSync(sheet, JSON.stringify({ sheet: { image: { ...image, mime: "text/html" } }, sources: {} }));
    expect(await look()).toBeNull();
    writeFileSync(sheet, JSON.stringify({ sheet: { image: { ...image, data: "" } }, sources: {} }));
    expect(await look()).toBeNull();
    writeFileSync(
      sheet,
      JSON.stringify({ sheet: { image: { ...image, data: "not base64!" } }, sources: {} }),
    );
    expect(await look()).toBeNull();
    // 有图，可是不在列表里
    keepBoard(store.boardFile(folder("b")), {
      drawing: { top: "<svg/>", maskColorChosen: false },
      sources: new Map(),
    });
    expect(await store.look(folder("b"))).toBeNull();
    expect(await store.look(7)).toBeNull();
  });

  it("状态：只改记过的目录、只收枚举值、没变不改时间", async () => {
    const store = make();
    await store.open(folder("a"));
    await store.note(folder("a"), "failed");
    const at = (await store.recent())[0]?.at;
    await store.note(folder("a"), "failed");
    await store.note(folder("a"), "随便写的话");
    await store.note(folder("zzz"), "done");
    await store.note(5, "failed");
    expect(await make().recent()).toEqual([{ dir: folder("a"), status: "failed", at, missing: false }]);
  });

  it("打开列表里的：只认记过的；信任仍按目录记，没信任过的照样只读", async () => {
    const store = make();
    await store.open(folder("a"));
    await store.setTrusted(true);
    await store.open(folder("b"));
    const stranger = folder("c");
    expect((await store.openRecent(stranger)).ok).toBe(false);
    expect((await store.openRecent(undefined)).ok).toBe(false);
    expect((await store.get()).dir).toBe(folder("b"));
    expect(await store.openRecent(folder("a"))).toEqual({
      ok: true,
      view: { dir: folder("a"), trusted: true },
    });
    expect(await store.openRecent(folder("b"))).toEqual({
      ok: true,
      view: { dir: folder("b"), trusted: false },
    });
  });

  it("目录没了：标出来、打不开、当前项目不变；移除后信任也撤掉", async () => {
    const store = make();
    await store.open(folder("a"));
    await store.setTrusted(true);
    await store.open(folder("b"));
    rmSync(folder("a"), { recursive: true });
    const gone = join(dir, "a");
    expect((await store.recent()).map((r) => r.missing)).toEqual([false, true]);
    expect(await store.openRecent(gone)).toEqual({ ok: false, reason: `文件夹不在了：${gone}` });
    expect((await store.get()).dir).toBe(join(dir, "b"));
    expect(await store.forget(gone)).toEqual({ closed: false });
    expect(await names(make())).toEqual([join(dir, "b")]);
    expect((await make().open(folder("a"))).trusted).toBe(false);
  });

  it("移除打开着的那个：一起关掉", async () => {
    const store = make();
    await store.open(folder("a"));
    expect(await store.forget(folder("a"))).toEqual({ closed: true });
    expect(await store.get()).toEqual({ dir: null, trusted: false });
    expect(await store.forget(folder("a"))).toEqual({ closed: false });
  });

  it("旧版本留下的文件：打开着的项目补进列表；不合格的条目丢掉", async () => {
    writeFileSync(
      join(dir, "project.json"),
      JSON.stringify({ dir: folder("a"), recent: [{ dir: 1 }, { dir: "x", at: 1, status: "坏的" }, null] }),
    );
    expect(await names(make())).toEqual([folder("a")]);
  });

  it("同时写：打开和记状态一起发生，最后的内容完整", async () => {
    const store = make();
    await store.open(folder("a"));
    const all = Array.from({ length: 30 }, (_, i) => store.open(folder(i % 2 ? "b" : "a")));
    await Promise.all(all);
    expect(await names(make())).toEqual([folder("b"), folder("a")]);
  });
});
