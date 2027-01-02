import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { afterEach, expect, it, vi } from "vitest";
import type { ServerMessage } from "../shared/agent-protocol";
import { DrawingFeed } from "./drawing";

const RUN = "nexteda://run/any_drawer/0000000001000-00000000/";
const EXPORT = "nexteda://run/any_eda/0000000000500-00000000/";
const link = (uri: string) => ({ uri, name: uri });
const receipt = (...inputs: object[]) => JSON.stringify({ receipt: { inputs } });
const named = { named: true };

/** 一个工程：工程文件的指纹、运行目录里有什么，都能改 */
function project() {
  const sent: ServerMessage[] = [];
  const world = {
    now: { "hw/board.epro2": "a1", "project.md": "x" } as Record<string, string>,
    runs: {
      [RUN]: receipt({ ...named, path: "gerber.zip", run: EXPORT, sha256: "z" }),
      [EXPORT]: receipt(
        { ...named, path: "hw/board.epro2", workcopy: "r1", sha256: "a0", sha256After: "a1" },
        { named: false, path: "project.md", sha256: "old" },
        { ...named, path: "cache/x.pdf", datasheet: true, sha256: "old" },
      ),
      [`${RUN}pcb.svg`]: "<svg>pcb</svg>",
      [`${RUN}board-top.svg`]: "<svg>top</svg>",
    } as Record<string, string>,
    answer: {
      isError: false,
      text: "",
      resourceLinks: [link(`${RUN}pcb.svg`), link(RUN)],
      meta: { "io.nexteda/board": { pcb: "pcb.svg", top: "board-top.svg", maskColorChosen: false } },
    } as HostToolResult,
  };
  const host = {
    callTool: async (name: string) =>
      name === "workspace_fingerprints"
        ? { isError: false, text: "", structuredContent: { files: world.now } }
        : world.answer,
    readResourceContents: async (uri: string) => {
      const text = world.runs[uri];
      if (text === undefined) throw new Error("没有这个文件");
      return { text };
    },
  } as unknown as HostMcpGateway;
  const open = (file?: string) => new DrawingFeed(host, (m) => sent.push(m), file);
  const feed = open();
  return { world, feed, sent, open, call: () => feed.wrap(host).callTool("any_drawer__draw", {}) };
}
const made: string[] = [];
afterEach(() => {
  for (const dir of made.splice(0)) rmSync(dir, { recursive: true, force: true });
});
/** 应用目录里还没有放图的文件夹 */
const place = () => {
  const dir = mkdtempSync(join(tmpdir(), "nexteda-drawing-"));
  made.push(dir);
  return join(dir, "boards", "a.json");
};
const DRAWN = { pcb: "<svg>pcb</svg>", top: "<svg>top</svg>", maskColorChosen: false };

it("哪个插件画的都收下；工程没再改过就不说旧，改过就说，改回来就不说", async () => {
  const { world, feed, sent, call } = project();
  await call();
  await vi.waitFor(() => expect(sent).toEqual([{ type: "drawing", drawing: DRAWN }]));
  world.now["project.md"] = "y";
  await feed.recheck();
  expect(sent).toHaveLength(1);
  world.now["hw/board.epro2"] = "a2";
  await feed.recheck();
  await feed.recheck();
  expect(sent.slice(1)).toEqual([{ type: "drawing", drawing: { ...DRAWN, edited: true } }]);
  world.now["hw/board.epro2"] = "a1";
  await feed.recheck();
  expect(feed.latest()).toEqual({ type: "drawing", drawing: DRAWN });
});

it("画的时候工程已经变了，一来就标明；工程文件删了也算改过", async () => {
  const { world, sent, call, feed } = project();
  delete world.now["hw/board.epro2"];
  await call();
  await vi.waitFor(() => expect(sent).toHaveLength(2));
  expect(feed.latest()?.drawing.edited).toBe(true);
});

it("回执读不到、往回找不到工程文件：不知道旧没旧，就不说", async () => {
  for (const spoil of ["", "{", receipt({ ...named, path: "x.zip", run: RUN, sha256: "z" })]) {
    const { world, feed, sent, call } = project();
    world.runs[RUN] = spoil;
    await call();
    await vi.waitFor(() => expect(sent).toHaveLength(1));
    world.now["hw/board.epro2"] = "a9";
    await feed.recheck();
    expect(feed.latest()?.drawing.edited).toBeUndefined();
  }
});

it("只认这次运行目录里的 SVG；指到别处、画失败、一张都读不到的不收", async () => {
  const other = "nexteda://run/evil/0000000001000-00000000/";
  for (const change of [
    { isError: true },
    { meta: { "io.nexteda/board": [] } },
    { meta: { "io.nexteda/board": { pcb: "../evil/secret.svg", top: `${other}a.svg`, bottom: "b.html" } } },
    { resourceLinks: [link(`${RUN}pcb.svg`)] },
    // 插件自己塞的链接排在宿主的前面
    { resourceLinks: [link(RUN), link(other)] },
  ]) {
    const { world, feed, sent } = project();
    world.runs[`${RUN}b.html`] = "x";
    await feed.observe({ ...world.answer, ...change });
    expect(sent, JSON.stringify(change)).toEqual([]);
    expect(feed.latest()).toBeUndefined();
  }
});

it("连着画了两张，留后画的那张", async () => {
  const { world, feed, sent } = project();
  const later = "nexteda://run/any_drawer/0000000002000-00000000/";
  world.runs[later] = receipt();
  world.runs[`${later}pcb.svg`] = "<svg>new</svg>";
  await Promise.all([
    feed.observe(world.answer),
    feed.observe({ ...world.answer, resourceLinks: [link(later)] }),
  ]);
  expect(sent).toEqual([{ type: "drawing", drawing: { pcb: "<svg>new</svg>", maskColorChosen: false } }]);
});

it("后面一次画板子读不到图，不覆盖前一张有效图的来源指纹", async () => {
  const { world, feed, sent } = project();
  await feed.observe(world.answer);
  expect(sent).toEqual([{ type: "drawing", drawing: DRAWN }]);
  const badRun = "nexteda://run/any_drawer/0000000003000-00000000/";
  world.runs[badRun] = receipt();
  await feed.observe({
    ...world.answer,
    resourceLinks: [link(badRun)],
    meta: { "io.nexteda/board": { pcb: "../escape.svg" } },
  });
  await feed.observe({
    ...world.answer,
    resourceLinks: [link(badRun)],
    meta: { "io.nexteda/board": { pcb: "missing.svg" } },
  });
  world.now["hw/board.epro2"] = "a2";
  await feed.recheck();
  expect(feed.latest()?.drawing.edited).toBe(true);
});

it("先发起但更慢的旧 recheck 不能把更新一次的结果盖回去", async () => {
  const { world, feed } = project();
  await feed.observe(world.answer);
  world.now["hw/board.epro2"] = "a2";
  await feed.recheck();
  expect(feed.latest()?.drawing.edited).toBe(true);

  let releaseStale!: () => void;
  let markStaleStarted!: () => void;
  const staleGate = new Promise<void>((resolve) => {
    releaseStale = resolve;
  });
  const staleStarted = new Promise<void>((resolve) => {
    markStaleStarted = resolve;
  });
  let calls = 0;
  const host = (feed as unknown as { host: HostMcpGateway }).host;
  const orig = host.callTool;
  host.callTool = async (name, args) => {
    if (name === "workspace_fingerprints") {
      calls += 1;
      if (calls === 1) {
        markStaleStarted();
        const snapshot = { ...world.now, "hw/board.epro2": "a1" };
        await staleGate;
        return { isError: false, text: "", structuredContent: { files: snapshot } };
      }
      return { isError: false, text: "", structuredContent: { files: { ...world.now } } };
    }
    return orig(name, args);
  };

  const slow = feed.recheck();
  await staleStarted;
  const fast = feed.recheck();
  await fast;
  releaseStale();
  await slow;
  expect(feed.latest()?.drawing.edited).toBe(true);
});

it("同一张图的两路输入来自工程文件的不同版本时，按旧图标明", async () => {
  const { world, feed } = project();
  const SNAP = "nexteda://run/any_eda/0000000000800-00000000/";
  world.runs[RUN] = receipt(
    { ...named, path: "gerber.zip", run: EXPORT, sha256: "z" },
    { ...named, path: "board-snapshot.json", run: SNAP, sha256: "s" },
  );
  // 导出时工程是 a0，快照时已改成 a1，现在磁盘是 a1：Gerber 仍来自旧版 a0，不能判成未改
  world.runs[EXPORT] = receipt({ ...named, path: "hw/board.epro2", sha256: "a0" });
  world.runs[SNAP] = receipt({ ...named, path: "hw/board.epro2", sha256: "a1" });
  world.now["hw/board.epro2"] = "a1";
  await feed.observe(world.answer);
  expect(feed.latest()?.drawing.edited).toBe(true);
});

it("重开项目还看得到上次的板子；关着的时候工程改过，一打开就标明", async () => {
  const { world, open } = project();
  const file = place();
  await open(file).observe(world.answer);
  expect(readdirSync(dirname(file))).toEqual(["a.json"]);
  const again = open(file);
  expect(again.latest()).toEqual({ type: "drawing", drawing: DRAWN });
  await again.recheck();
  expect(again.latest()?.drawing.edited).toBeUndefined();

  world.now["hw/board.epro2"] = "a2";
  const later = open(file);
  await later.recheck();
  expect(later.latest()?.drawing).toEqual({ ...DRAWN, edited: true });
  // 标旧是比出来的，不存
  expect(readFileSync(file, "utf8")).not.toContain("edited");
});

it("重开后，一张图里混着两个版本的照样算旧", async () => {
  const { world, open } = project();
  const SNAP = "nexteda://run/any_eda/0000000000800-00000000/";
  world.runs[RUN] = receipt(
    { ...named, path: "gerber.zip", run: EXPORT, sha256: "z" },
    { ...named, path: "board-snapshot.json", run: SNAP, sha256: "s" },
  );
  world.runs[SNAP] = receipt({ ...named, path: "hw/board.epro2", sha256: "a0" });
  const file = place();
  await open(file).observe(world.answer);
  const again = open(file);
  await again.recheck();
  expect(again.latest()?.drawing.edited).toBe(true);
});

it("存的文件坏了、不是这个格式、存不下，都不碍事", async () => {
  const { world, open, sent } = project();
  const file = place();
  await open(file).observe(world.answer);
  for (const spoil of ["", "{", "[]", '{"drawing":{},"sources":{}}', '{"drawing":{"pcb":1},"sources":{}}']) {
    writeFileSync(file, spoil);
    expect(open(file).latest(), spoil).toBeUndefined();
  }
  // 该放文件夹的地方是一个文件：存不下，图照样给窗口
  const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
  sent.length = 0;
  await open(join(file, "deeper", "b.json")).observe(world.answer);
  expect(sent).toEqual([{ type: "drawing", drawing: DRAWN }]);
  expect(quiet).toHaveBeenCalledOnce();
  quiet.mockRestore();
});
