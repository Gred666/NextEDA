import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { expect, it, vi } from "vitest";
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
  const feed = new DrawingFeed(host, (m) => sent.push(m));
  return { world, feed, sent, call: () => feed.wrap(host).callTool("any_drawer__draw", {}) };
}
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
