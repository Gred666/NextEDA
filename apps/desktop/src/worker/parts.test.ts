import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { expect, it } from "vitest";
import type { ServerMessage } from "../shared/agent-protocol";
import { PartsFeed } from "./parts";

const answer = (meta?: Record<string, unknown>, isError = false): HostToolResult => ({
  isError,
  text: "",
  ...(meta ? { meta } : {}),
});
const table = (parts: unknown) => answer({ "io.nexteda/parts": parts });
const edit = { "io.nexteda/filesChanged": ["board.eprj3"] };

it("哪个插件带了器件表都收下；看不懂的字段不收，太长的截断", async () => {
  const sent: ServerMessage[] = [];
  const feed = new PartsFeed((m) => sent.push(m));
  const results = [
    answer(),
    table({ R1: { model: " RC0402 ", supplierPart: "C1", value: 5 }, U1: "x", U2: null }),
    table([]),
  ];
  const callTool = async (name: string) => (name === "any__tool" ? results.shift() : answer());
  const host = feed.wrap({ callTool } as unknown as HostMcpGateway);
  for (let i = 0; i < 3; i++) await host.callTool("any__tool", {});
  expect(sent).toEqual([
    { type: "parts", parts: { R1: { model: "RC0402", supplierPart: "C1" }, U1: {}, U2: {} } },
  ]);
  expect(feed.latest()).toEqual(sent[0]);
  feed.observe(table({ R1: { model: "长".repeat(999) } }));
  expect(feed.latest()?.parts.R1?.model).toHaveLength(200);
  feed.observe(table(Object.fromEntries(Array.from({ length: 20_001 }, (_, i) => [`R${i}`, {}]))));
  expect(Object.keys(feed.latest()?.parts ?? {})).toHaveLength(20_000);
});

it("读过之后工程又改过就标旧，只说一次；改失败、还没读过的不说；重新读过又是新的", () => {
  const sent: ServerMessage[] = [];
  const feed = new PartsFeed((m) => sent.push(m));
  feed.observe(answer(edit));
  expect(sent).toHaveLength(0);
  feed.observe(table({ R1: {} }));
  feed.observe(answer(edit, true));
  expect(sent).toHaveLength(1);
  feed.observe(answer(edit));
  feed.observe(answer(edit));
  expect(sent.slice(1)).toEqual([{ type: "parts", parts: { R1: {} }, edited: true }]);
  feed.observe(table({ R1: {} }));
  expect(feed.latest()).toEqual({ type: "parts", parts: { R1: {} } });
});

/** 一个工程：里面有哪些文件、指纹是什么，都能改；副本是什么时候抄的，宿主记着 */
function project(files: Record<string, string>) {
  const sent: ServerMessage[] = [];
  const feed = new PartsFeed((m) => sent.push(m));
  const copies: Record<string, Record<string, string>> = {};
  const world = {
    files,
    failing: false,
    promote: async () => answer(),
    reading: () => {},
    /** 宿主比副本、取指纹要多久 */
    diffing: async () => {},
    printing: undefined as (() => Promise<void>) | undefined,
    calls: [] as string[],
  };
  const host = feed.wrap({
    callTool: async (name: string, args: Record<string, unknown>) => {
      world.calls.push(name);
      const runId = String(args.runId);
      if (name === "workspace_create_workcopy") {
        copies[runId] = world.files;
        return answer();
      }
      if (name === "workspace_discard_workcopy") {
        delete copies[runId];
        return answer();
      }
      if (name === "workspace_promote_workcopy") {
        const done = await world.promote();
        if (!done.isError) delete copies[runId];
        return done;
      }
      if (name === "workspace_diff_workcopy") {
        await world.diffing();
        const base = copies[runId];
        if (!base) return answer(undefined, true);
        const all = Object.keys(base);
        const sourceDrift = {
          added: Object.keys(world.files).filter((file) => !(file in base)),
          modified: all.filter((file) => file in world.files && world.files[file] !== base[file]),
          removed: all.filter((file) => !(file in world.files)),
        };
        return { ...answer(), structuredContent: { sourceDrift } };
      }
      if (name === "workspace_fingerprints" && world.printing) await world.printing();
      if (name === "workspace_fingerprints")
        return { ...answer(undefined, world.failing), structuredContent: { files: { ...world.files } } };
      world.reading();
      const read = JSON.stringify(args).match(/workcopy\W+(\w+)/)?.[1];
      return answer({
        "io.nexteda/parts": { R1: {} },
        ...(read
          ? { "io.nexteda/filesRead": [`C:/p/.nexteda/workcopy/${read}/hardware/b/sch/p1.esch2`] }
          : {}),
      });
    },
  } as unknown as HostMcpGateway);
  /** 该来的都来过以后 */
  const settled = async () => {
    await new Promise((done) => setTimeout(done));
    return feed.latest()?.edited === true;
  };
  const edited = async () => {
    await settled();
    await feed.recheck();
    return feed.latest()?.edited === true;
  };
  const readCopy = async (runId: string, fresh = true) => {
    if (fresh) await host.callTool("workspace_create_workcopy", { runId });
    const workcopyManifest = `C:\\p\\.nexteda\\workcopy\\${runId}\\hardware\\b\\b.eprj3`;
    await host.callTool("any__read", { board: { workcopyManifest } });
  };
  return { feed, world, host, sent, edited, settled, readCopy };
}
const B = "hardware/b/b.eprj3";

it("用户在 EDA 里改了存盘：读过的那几个文件变了才标旧，只说一次；别的文件变了不说", async () => {
  const files = {
    [B]: "1",
    "hardware/b/sch/p1.esch2": "1",
    "b.eprj3": "1",
    "hardware/another/b.eprj3": "1",
    "notes.md": "1",
  };
  const { world, sent, edited, readCopy } = project(files);
  expect(await edited()).toBe(false);
  await readCopy("r1");
  expect(await edited()).toBe(false);
  // 名字一样、不在一个文件夹里的不算
  world.files = { ...files, "notes.md": "2", "b.eprj3": "2", "hardware/another/b.eprj3": "2", "new.md": "1" };
  expect(await edited()).toBe(false);
  const { [B]: _, ...removed } = files;
  for (const changed of [{ ...files, [B]: "2" }, { ...files, "hardware/b/sch/p1.esch2": "2" }, removed]) {
    world.files = files;
    await readCopy("r1");
    expect(await edited()).toBe(false);
    world.files = changed;
    expect(await edited()).toBe(true);
    const said = sent.length;
    await edited();
    expect(sent).toHaveLength(said);
  }
});

it("副本是旧的，再读一遍还是旧的；照现在的工程建一份新的再读才不标", async () => {
  const { world, settled, edited, readCopy, host } = project({ [B]: "1" });
  // 建好以后、第一次读之前存的盘也算
  await host.callTool("workspace_create_workcopy", { runId: "r1" });
  world.files = { [B]: "2" };
  await readCopy("r1", false);
  expect(await settled()).toBe(true);
  await readCopy("r1", false);
  expect(await settled()).toBe(true);
  await readCopy("r2");
  expect(await edited()).toBe(false);
  // 删掉也是改
  world.files = {};
  await readCopy("r2", false);
  expect(await settled()).toBe(true);
});

it("宿主比得慢：等的时候又读了一份新的、或者正在写进工程，都不拿那次的说", async () => {
  const { world, host, settled, readCopy } = project({ [B]: "1" });
  await host.callTool("workspace_create_workcopy", { runId: "r1" });
  world.files = { [B]: "2" };
  let go = () => {};
  const slowly = () => {
    const wait = new Promise<void>((done) => {
      go = done;
    });
    world.diffing = () => wait;
  };
  slowly();
  await readCopy("r1", false);
  world.diffing = async () => {};
  await readCopy("r2");
  go();
  expect(await settled()).toBe(false);

  slowly();
  await readCopy("r3");
  world.promote = async () => {
    world.files = { [B]: "3" };
    go();
    await settled();
    return answer();
  };
  await host.callTool("workspace_promote_workcopy", { runId: "r3" });
  expect(await settled()).toBe(false);

  // 没写成的，写完要补着问一次：这份读之前就旧了
  await host.callTool("workspace_create_workcopy", { runId: "r4" });
  world.files = { [B]: "4" };
  slowly();
  await readCopy("r4", false);
  world.promote = async () => {
    go();
    expect(await settled()).toBe(false);
    return answer(undefined, true);
  };
  await host.callTool("workspace_promote_workcopy", { runId: "r4" });
  expect(await settled()).toBe(true);
});

it("取指纹取得慢，这中间存的盘也算", async () => {
  const { world, settled, readCopy } = project({ [B]: "1" });
  let go = () => {};
  const wait = new Promise<void>((done) => {
    go = done;
  });
  world.printing = () => wait;
  await readCopy("r1");
  expect(await settled()).toBe(false);
  world.files = { [B]: "2" };
  go();
  expect(await settled()).toBe(true);
});

it("点到的是文件夹：里面哪个文件变了都算，旁边的不算", async () => {
  const files = { [B]: "1", "hardware/b/sch/p1.esch2": "1", "hardware/bb/b.eprj3": "1" };
  for (const folder of ["C:/p/.nexteda/workcopy/r1/hardware/b/", "C:\\p\\hardware\\b\\", "hardware/b"]) {
    const { world, host, edited } = project(files);
    await host.callTool("workspace_create_workcopy", { runId: "r1" });
    await host.callTool("any__read", { folder });
    world.files = { ...files, "hardware/bb/b.eprj3": "2" };
    expect(await edited(), folder).toBe(false);
    world.files = { ...files, [B]: "2" };
    expect(await edited(), folder).toBe(true);
  }
  // 只有一个词的是别的意思
  const { world, host, edited } = project(files);
  await host.callTool("any__read", { layer: "hardware" });
  world.files = { ...files, [B]: "2" };
  expect(await edited()).toBe(false);
});

it("副本里的文件工程里还没有：不拿别处同名的去比", async () => {
  const { world, edited, readCopy } = project({ "b.eprj3": "1" });
  await readCopy("r1");
  world.files = { "b.eprj3": "2" };
  expect(await edited()).toBe(false);
});

it("把读过的副本写进工程不算又改过；写完以后再改的算；写进去的是别的副本也算", async () => {
  const { feed, world, host, edited, settled, readCopy } = project({ [B]: "1" });
  await readCopy("r1");
  let during: Promise<void> | undefined;
  const write = (print: string) => async () => {
    world.files = { [B]: print };
    during = feed.recheck();
    await during;
    return answer();
  };
  world.promote = write("2");
  await host.callTool("workspace_promote_workcopy", { runId: "r1" });
  expect(during).toBeDefined();
  expect(await edited()).toBe(false);
  world.files = { [B]: "3" };
  expect(await edited()).toBe(true);

  await readCopy("r2");
  await host.callTool("workspace_create_workcopy", { runId: "r3" });
  world.promote = write("4");
  await host.callTool("workspace_promote_workcopy", { runId: "r3" });
  expect(await settled()).toBe(true);

  // 写完或者扔掉就没有 r4 了，后来同名的是另一份
  for (const end of ["workspace_promote_workcopy", "workspace_discard_workcopy"]) {
    await readCopy("r4");
    world.promote = write(`${end} 1`);
    await host.callTool(end, { runId: "r4" });
    expect(await edited()).toBe(false);
    await host.callTool("workspace_create_workcopy", { runId: "r4" });
    world.promote = write(`${end} 2`);
    await host.callTool("workspace_promote_workcopy", { runId: "r4" });
    expect(await settled(), end).toBe(true);
  }
});

it("扔掉读过的副本：工程没跟着变，之前存的盘照样算", async () => {
  const { world, host, edited, readCopy } = project({ [B]: "1" });
  await readCopy("r1");
  expect(await edited()).toBe(false);
  world.files = { [B]: "2" };
  await host.callTool("workspace_discard_workcopy", { runId: "r1" });
  expect(await edited()).toBe(true);
});

it("没写成的：等用户点头的时候改的，等完就说，不用再来一次", async () => {
  const { feed, world, host, settled, readCopy } = project({ [B]: "1" });
  await readCopy("r1");
  expect(await settled()).toBe(false);
  world.promote = async () => {
    world.files = { [B]: "2" };
    await feed.recheck();
    expect(feed.latest()?.edited).toBeUndefined();
    return answer(undefined, true);
  };
  await host.callTool("workspace_promote_workcopy", { runId: "r1" });
  expect(await settled()).toBe(true);
});

it("正在读的时候用户存了盘，也算改过：读副本的，直接读工程的", async () => {
  for (const read of ["copy", "direct"]) {
    const { world, host, settled, readCopy } = project({ [B]: "1" });
    world.reading = () => {
      world.files = { [B]: "2" };
    };
    await (read === "copy"
      ? readCopy("r1")
      : host.callTool("any__read", { board: "C:\\p\\hardware\\b\\b.eprj3" }));
    // 看板在读的途中已经报过这次变化，读完要自己比
    expect(await settled(), read).toBe(true);
  }
});

it("比的时候又读了一次，旧的那次不算；取不到指纹就不说", async () => {
  const { feed, world, edited, settled, readCopy } = project({ [B]: "1" });
  await readCopy("r1");
  await settled();
  world.files = { [B]: "2" };
  const old = feed.recheck();
  await readCopy("r2");
  await old;
  expect(await settled()).toBe(false);
  world.failing = true;
  world.files = { [B]: "3" };
  expect(await edited()).toBe(false);
  world.failing = false;
  expect(await edited()).toBe(true);
});

it("没点名文件的插件调用、宿主自己的工具，不去取整个工程的指纹", async () => {
  const { world, feed } = project({ [B]: "1" });
  const host = feed.wrap({
    callTool: async (name: string) => {
      world.calls.push(name);
      return answer();
    },
  } as unknown as HostMcpGateway);
  const asked = ["C25804", "0.1uF 50V", "100nF/50V", "3.3V LDO", "https://example.com/a.pdf"];
  for (const query of asked) await host.callTool("any__find_part", { query, count: 5 });
  await host.callTool("any__plan", { board: "C:/p/.nexteda/workcopy/r1/hardware/b/b.eprj3" });
  await host.callTool("workspace_read_file", { path: "notes.md" });
  expect(world.calls).toEqual([...asked.map(() => "any__find_part"), "any__plan", "workspace_read_file"]);
  await host.callTool("any__read", { board: "hardware/b/b.eprj3" });
  expect(world.calls).toContain("workspace_fingerprints");
});
