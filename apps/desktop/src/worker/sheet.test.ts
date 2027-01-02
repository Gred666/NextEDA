import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { afterEach, expect, it, vi } from "vitest";
import type { DecisionDiff, ServerMessage } from "../shared/agent-protocol";
import { SheetFeed } from "./sheet";

const PROMOTE = "workspace_promote_workcopy";
const AFTER = "nexteda://run/any_eda/0000000001000-00000000/after.svg";
const image = { name: AFTER, mime: "image/svg+xml" as const, data: "PHN2Zy8+" };
const card = (...told: object[]) => ({ told });
const diff = (over: Partial<DecisionDiff> = {}): DecisionDiff => ({
  changes: [],
  now: [],
  untold: [],
  missing: [],
  after: image,
  ...over,
});

const made: string[] = [];
afterEach(() => {
  for (const dir of made.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** 一个工程，转正时按 `asks` 问；`answer` 是宿主写完以后的回答 */
function project() {
  const dir = mkdtempSync(join(tmpdir(), "nexteda-sheet-"));
  made.push(dir);
  const file = join(dir, "sheets", "a.json");
  const sent: ServerMessage[] = [];
  const world = {
    now: { "hw/a.eprj3": "a1", "hw/b.txt": "b1" } as Record<string, string>,
    asks: [card({ after: AFTER }), diff()] as [unknown, DecisionDiff | undefined],
    answer: {
      isError: false,
      text: "",
      structuredContent: { applied: { added: [], modified: ["hw/a.eprj3"], removed: [] } },
    } as HostToolResult,
  };
  const host = {
    callTool: async (name: string) => {
      if (name === "workspace_fingerprints")
        return { isError: false, text: "", structuredContent: { files: { ...world.now } } };
      if (name === PROMOTE) feed.asking(PROMOTE, ...world.asks);
      return world.answer;
    },
  } as unknown as HostMcpGateway;
  const open = () => new SheetFeed(host, (m) => sent.push(m), file);
  const feed = open();
  const promote = () => feed.wrap(host).callTool(PROMOTE, { runId: "r1" });
  return { world, feed, sent, file, open, promote };
}

it("写进工程以后记下改后的图；重开还在，工程又改过就说，改回来就不说", async () => {
  const { world, feed, sent, file, open, promote } = project();
  await promote();
  await vi.waitFor(() => expect(existsSync(file)).toBe(true));
  expect(sent).toEqual([{ type: "sheet", sheet: { image } }]);
  const again = open();
  await again.recheck();
  expect(again.latest()).toEqual({ type: "sheet", sheet: { image } });
  // 别的文件变了不算
  world.now["hw/b.txt"] = "b2";
  await feed.recheck();
  expect(sent).toHaveLength(1);
  world.now["hw/a.eprj3"] = "a2";
  await feed.recheck();
  expect(sent.at(-1)).toEqual({ type: "sheet", sheet: { image, edited: true } });
  world.now["hw/a.eprj3"] = "a1";
  await feed.recheck();
  expect(feed.latest()?.sheet.edited).toBeUndefined();
  writeFileSync(file, "{");
  expect(open().latest()).toBeUndefined();
});

it("图不是要写进去的样子、没写成、不知道写了什么：都不记，原来那张还在", async () => {
  const { world, feed, sent, promote } = project();
  await promote();
  await vi.waitFor(() => expect(sent).toHaveLength(1));
  const wrote = world.answer;
  const cases: [string, Partial<typeof world>][] = [
    ["最后一次改完没有画", { asks: [card({ after: AFTER }, {}), diff()] }],
    ["图没取到", { asks: [card({ after: AFTER }), diff({ after: undefined })] }],
    ["画完以后有人又改了副本", { asks: [card({ after: AFTER }), diff({ untold: ["hw/a.eprj3"] })] }],
    ["没有人说改了什么", { asks: [undefined, undefined] }],
    ["没同意", { answer: { isError: true, text: "declined" } as HostToolResult }],
    ["不知道写了哪些", { answer: { isError: false, text: "" } as HostToolResult }],
  ];
  for (const [why, change] of cases) {
    const before = { asks: world.asks, answer: world.answer };
    Object.assign(world, change);
    await promote();
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(sent, why).toHaveLength(1);
    Object.assign(world, before);
  }
  expect(world.answer).toBe(wrote);
  await promote();
  await vi.waitFor(() => expect(sent).toHaveLength(2));
  expect(feed.latest()?.sheet.image).toEqual(image);
});

it("同时在写两份：分不清图是哪份的，都不记", async () => {
  const { world, feed, sent } = project();
  let release = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const slow = {
    callTool: async () => {
      feed.asking(PROMOTE, ...world.asks);
      await gate;
      return world.answer;
    },
  } as unknown as HostMcpGateway;
  const host = feed.wrap(slow);
  const both = [host.callTool(PROMOTE, {}), host.callTool(PROMOTE, {})];
  release();
  await Promise.all(both);
  await new Promise((resolve) => setTimeout(resolve, 5));
  expect(sent).toEqual([]);
});

it("先写完的那次迟迟才取回指纹，不能反过来盖掉后一次写进工程的图", async () => {
  const dir = mkdtempSync(join(tmpdir(), "nexteda-sheet-order-"));
  made.push(dir);
  const file = join(dir, "sheets", "a.json");
  const sent: ServerMessage[] = [];
  const img1 = {
    name: "nexteda://run/any_eda/1/after.svg",
    mime: "image/svg+xml" as const,
    data: "PHN2ZzE+PC9zdmc+",
  };
  const img2 = {
    name: "nexteda://run/any_eda/2/after.svg",
    mime: "image/svg+xml" as const,
    data: "PHN2ZzI+PC9zdmc+",
  };
  let releaseFirst = () => {};
  const firstFingerprints = new Promise<void>((resolve) => {
    releaseFirst = resolve;
  });
  let fpCalls = 0;
  let current = img1;
  const host = {
    callTool: async (name: string) => {
      if (name === "workspace_fingerprints") {
        fpCalls += 1;
        if (fpCalls === 1) await firstFingerprints;
        return { isError: false, text: "", structuredContent: { files: { "hw/a.eprj3": `p${fpCalls}` } } };
      }
      if (name === PROMOTE) feed.asking(PROMOTE, card({ after: current.name }), diff({ after: current }));
      return {
        isError: false,
        text: "",
        structuredContent: { applied: { added: [], modified: ["hw/a.eprj3"], removed: [] } },
      } as HostToolResult;
    },
  } as unknown as HostMcpGateway;
  const feed = new SheetFeed(host, (m) => sent.push(m), file);
  const wrapped = feed.wrap(host);

  // 第一次写完，但取指纹卡住；接着第二次写完并很快落盘
  await wrapped.callTool(PROMOTE, { runId: "r1" });
  current = img2;
  await wrapped.callTool(PROMOTE, { runId: "r2" });
  await vi.waitFor(() => expect(feed.latest()?.sheet.image).toEqual(img2));
  await vi.waitFor(() => expect(existsSync(file)).toBe(true));

  // 现在第一次的指纹才回来：绝不能把 img2 盖回 img1
  releaseFirst();
  await new Promise((resolve) => setTimeout(resolve, 15));
  expect(feed.latest()?.sheet.image).toEqual(img2);
  expect(new SheetFeed(host, () => {}, file).latest()?.sheet.image).toEqual(img2);
});
