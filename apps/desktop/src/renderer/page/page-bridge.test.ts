import { describe, expect, it } from "vitest";
import type { PageCall, PageResult } from "../../shared/agent-protocol";
import { MAX_WAITING, PageBridge, PageDesk } from "./page-bridge";

const VIEW = "ui://a.viewer/board";
const RESULT: PageResult = { content: [{ type: "text", text: "好了" }], isError: false };

function page() {
  const told: Record<string, unknown>[] = [];
  const calls: PageCall[] = [];
  let theme = "light";
  const bridge = new PageBridge(VIEW, {
    post: (m) => told.push(m),
    call: (c) => calls.push(c),
    context: () => ({ theme }),
  });
  const say = (message: object) => bridge.heard({ jsonrpc: "2.0", ...message });
  const start = () => {
    say({ id: 1, method: "ui/initialize", params: {} });
    say({ method: "ui/notifications/initialized" });
  };
  const dark = () => {
    theme = "dark";
    bridge.contextChanged();
  };
  return { bridge, told, calls, say, start, dark };
}

describe("和插件页面说话", () => {
  it("页面说准备好了才给它结果，之后来新的接着给；关掉时说一声", () => {
    const p = page();
    p.bridge.show(RESULT);
    p.dark();
    expect(p.told).toEqual([]);
    p.start();
    expect(p.told[0]).toMatchObject({
      id: 1,
      result: { protocolVersion: "2026-01-26", hostContext: { theme: "dark" } },
    });
    const methods = () => p.told.slice(1).map((m) => m.method);
    expect(methods()).toEqual(["ui/notifications/tool-input", "ui/notifications/tool-result"]);
    expect(p.told[2]?.params).toEqual(RESULT);
    p.bridge.show(RESULT); // 同一个结果不重发
    expect(methods()).toHaveLength(2);
    p.bridge.show({ ...RESULT });
    p.dark();
    p.bridge.close();
    expect(methods().slice(2)).toEqual([
      "ui/notifications/tool-input",
      "ui/notifications/tool-result",
      "ui/notifications/host-context-changed",
      "ui/resource-teardown",
    ]);
  });

  it("替它问，按它自己的编号回；没人问过的回答不理", () => {
    const p = page();
    p.start();
    p.told.length = 0;
    p.say({ id: "x", method: "tools/call", params: { name: "look", arguments: { a: 1 } } });
    p.say({ id: 9, method: "resources/read", params: { uri: "nexteda://run/a/1/b" } });
    expect(p.calls).toEqual([
      { uri: VIEW, id: "1", method: "tools/call", name: "look", arguments: { a: 1 } },
      { uri: VIEW, id: "2", method: "resources/read", resource: "nexteda://run/a/1/b" },
    ]);
    p.bridge.answered({ type: "page/answer", uri: VIEW, id: "2", error: "读不了" });
    p.bridge.answered({ type: "page/answer", uri: VIEW, id: "1", result: RESULT });
    p.bridge.answered({ type: "page/answer", uri: VIEW, id: "1", result: RESULT });
    expect(p.told).toEqual([
      { jsonrpc: "2.0", id: 9, error: { code: -32000, message: "读不了" } },
      { jsonrpc: "2.0", id: "x", result: RESULT },
    ]);
  });

  it("听不懂的当场回错误，不让页面干等；一次问太多也是", () => {
    const p = page();
    p.start();
    p.told.length = 0;
    p.say({ id: 1, method: "ui/message", params: {} });
    p.say({ id: 2, method: "tools/call", params: { name: "../look" } });
    p.say({ id: 3, method: "tools/call", params: { name: "look", arguments: { a: "长".repeat(200_001) } } });
    p.say({ id: 4, method: "ping" });
    expect(p.told.map((m) => [m.id, "error" in m])).toEqual([
      [1, true],
      [2, true],
      [3, true],
      [4, false],
    ]);
    // 页面靠这个编号知道是不支持，不是参数写错了
    expect(p.told[0]).toMatchObject({ error: { code: -32601 } });
    for (const odd of [null, "x", { method: "ping", id: 1 }, { jsonrpc: "2.0", id: {}, method: "ping" }])
      p.bridge.heard(odd);
    expect(p.told).toHaveLength(4);
    for (let i = 0; i < MAX_WAITING + 1; i++)
      p.say({ id: 10 + i, method: "tools/call", params: { name: "look" } });
    expect(p.calls).toHaveLength(MAX_WAITING);
    expect(p.told.at(-1)).toMatchObject({ id: 10 + MAX_WAITING, error: {} });
  });

  it("页面的内容和回答只交给开着的那一页，不进对话的状态", () => {
    const desk = new PageDesk();
    const heard: unknown[] = [];
    const stop = desk.listen(VIEW, (m) => heard.push(m));
    const opened = { type: "page/opened" as const, uri: VIEW, html: "x" };
    expect(desk.deliver(opened)).toBe(true);
    expect(desk.deliver({ ...opened, uri: "ui://a.viewer/other" })).toBe(true);
    expect(desk.deliver({ type: "page/show", uri: VIEW, result: RESULT })).toBe(false);
    stop();
    desk.deliver(opened);
    expect(heard).toEqual([opened]);
    // 重新打开同一页时，旧的可能后关：不能把新的也关了
    const again: unknown[] = [];
    const old = desk.listen(VIEW, () => {});
    desk.listen(VIEW, (m) => again.push(m));
    old();
    desk.deliver(opened);
    expect(again).toEqual([opened]);
  });
});
