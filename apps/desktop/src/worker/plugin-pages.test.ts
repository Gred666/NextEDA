import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import type { ServerMessage } from "../shared/agent-protocol";
import { PluginPages } from "./plugin-pages";

const VIEW = "ui://a.viewer/board";
const model = (run: string): HostToolResult => ({
  isError: false,
  text: "好了",
  resourceLinks: [
    { uri: `nexteda://run/any/${run}/b.obj`, name: "b.obj", mimeType: "model/obj" },
    { uri: `nexteda://run/any/${run}/b.mtl`, name: "b.mtl", mimeType: "model/mtl" },
  ],
});

function desk() {
  const sent: ServerMessage[] = [];
  const called: string[] = [];
  const marked: unknown[] = [];
  let views = [{ uri: VIEW, title: "3D", shows: ["model/obj"] }];
  let listed = 0;
  let gone = false;
  const host = {
    listTools: async () => [
      { name: "a_viewer__look", annotations: { readOnlyHint: true } },
      { name: "a_viewer__change", annotations: { readOnlyHint: false } },
      { name: "a_viewer__unsaid" },
      { name: "other__look", annotations: { readOnlyHint: true } },
    ],
    callTool: async (name: string, _args: object, options?: { meta?: object }) => {
      called.push(name);
      if (options?.meta) marked.push([name, options.meta]);
      if (name === "plugins_list") {
        listed += 1;
        if (gone) return { isError: true, text: "忙" };
        const structuredContent = { plugins: [{ id: "a.viewer", views }] };
        return { isError: false, text: "", structuredContent };
      }
      return name.startsWith("make") ? model(name.slice(4) || "1") : { ...model("own"), text: "看到了" };
    },
    readResourceContents: async (uri: string) => ({ text: `<p>${uri}</p>`, mimeType: "text/html" }),
  } as unknown as HostMcpGateway;
  const pages = new PluginPages(host, (m) => sent.push(m));
  const calls = pages.wrap(host);
  const call = async (what: object) => {
    await pages.call({ uri: VIEW, id: "1", ...what } as Parameters<PluginPages["call"]>[0]);
    return sent.at(-1) as Extract<ServerMessage, { type: "page/answer" }>;
  };
  const settle = () => new Promise((done) => setTimeout(done));
  return {
    pages,
    calls,
    sent,
    called,
    marked,
    call,
    settle,
    listed: () => listed,
    fail: (now: boolean) => {
      gone = now;
    },
    set: (v: typeof views) => {
      views = v;
    },
  };
}

describe("插件的页面", () => {
  it("哪个工具做出它画得了的文件都交给它，后开的窗口也看得到；别的结果不给", async () => {
    const d = desk();
    await d.calls.callTool("make", {});
    await d.settle();
    expect(d.sent).toMatchObject([{ type: "page/show", uri: VIEW, result: { isError: false } }]);
    expect(await d.pages.latest()).toEqual(d.sent);
    d.set([{ uri: VIEW, title: "3D", shows: ["image/png"] }]);
    d.pages.reload();
    await d.calls.callTool("make", {});
    await d.settle();
    expect(d.sent).toHaveLength(1);
  });

  it("只能读交给它的文件，读不了别的", async () => {
    const d = desk();
    const read = (resource: string) => d.call({ method: "resources/read", resource });
    expect((await read("nexteda://run/any/1/b.obj")).error).toContain("交给");
    await d.calls.callTool("make", {});
    await d.settle();
    expect((await read("nexteda://run/any/1/b.mtl")).result).toMatchObject({
      contents: [{ uri: "nexteda://run/any/1/b.mtl" }],
    });
    expect((await read("nexteda://run/any/2/b.obj")).error).toContain("交给");
    // 又做了一份：旧的那份不给了
    await d.calls.callTool("make2", {});
    await d.settle();
    expect((await read("nexteda://run/any/2/b.obj")).error).toBeUndefined();
    expect((await read("nexteda://run/any/1/b.obj")).error).toContain("交给");
    // 自己的工具做出来的也能读
    await d.call({ method: "tools/call", name: "look", arguments: {} });
    expect((await read("nexteda://run/any/own/b.obj")).error).toBeUndefined();
  });

  it("只能调自己的只读工具", async () => {
    const d = desk();
    const tool = (name: string) => d.call({ method: "tools/call", name, arguments: {} });
    expect((await tool("look")).result).toMatchObject({
      content: [{ type: "text", text: "看到了" }, {}, {}],
    });
    // 没写只读的当成会改东西
    for (const name of ["change", "unsaid"]) expect((await tool(name)).error, name).toContain("只读");
    for (const name of ["other__look", "a_viewer__look", "plugins_list"])
      expect((await tool(name)).error, name).toContain("没有工具");
    expect(d.called.filter((n) => n !== "plugins_list")).toEqual(["a_viewer__look"]);
    // 宿主靠它分开计数
    expect(d.marked).toEqual([["a_viewer__look", { "io.nexteda/page": true }]]);
  });

  it("打开页面拿到内容；停用了的说没有；重新列过，看过的还在", async () => {
    const d = desk();
    await d.calls.callTool("make", {});
    await d.settle();
    await d.pages.open(VIEW);
    expect(d.sent.at(-1)).toEqual({ type: "page/opened", uri: VIEW, html: `<p>${VIEW}</p>` });
    d.pages.reload();
    expect(await d.pages.latest()).toHaveLength(1);
    d.set([]);
    d.pages.reload();
    await d.pages.open(VIEW);
    expect(d.sent.at(-1)).toMatchObject({
      type: "page/opened",
      error: expect.stringContaining("没有这个页面"),
    });
    expect(d.listed()).toBe(3);
  });

  it("插件一时列不出来，下次用到时再列，不当成没有页面", async () => {
    const d = desk();
    d.fail(true);
    await d.pages.open(VIEW);
    d.fail(false);
    await d.pages.open(VIEW);
    expect(d.sent.at(-1)).toHaveProperty("html");
  });
});
