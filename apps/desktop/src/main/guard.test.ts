import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { describe, expect, it } from "vitest";
import { MAX_INPUT_CHARS } from "../shared/paste";
import { externalUrl, MAX_TURN_ID_CHARS, ownPage, parseClientMessage } from "./guard";

const PAGE = join(__dirname, "out", "renderer", "index.html");
const PAGE_URL = pathToFileURL(PAGE).href;

describe("本应用的页面", () => {
  it("非开发时只认自己的 index.html，带 ? 和 # 也认", () => {
    const own = ownPage(PAGE, undefined);
    expect(own(PAGE_URL)).toBe(true);
    expect(own(`${PAGE_URL}?a=1#x`)).toBe(true);
    expect(own(pathToFileURL(join(__dirname, "evil.html")).href)).toBe(false);
    expect(own("http://localhost:5173/")).toBe(false);
    expect(own("不是地址")).toBe(false);
    expect(own(undefined)).toBe(false);
  });

  it("开发时只认开发服务器同源", () => {
    const own = ownPage(PAGE, "http://localhost:5173/");
    expect(own("http://localhost:5173/index.html")).toBe(true);
    expect(own("http://localhost:5174/")).toBe(false);
    expect(own(PAGE_URL)).toBe(false);
  });
});

describe("外部链接", () => {
  it("只放行 http(s)；别的协议、带用户名密码、过长、不是链接的都不放", () => {
    expect(externalUrl("https://example.com/a?b=1#c")).toBe("https://example.com/a?b=1#c");
    expect(externalUrl("http://127.0.0.1:8080/")).toBe("http://127.0.0.1:8080/");
    for (const bad of [
      "javascript:alert(1)",
      "file:///C:/Windows/System32/calc.exe",
      "ms-msdt:/id",
      "data:text/html,x",
      "https://nexteda.com@evil.example/",
      "https://user:pw@example.com/",
      `https://example.com/${"a".repeat(2100)}`,
      "不是链接",
      "",
      42,
      undefined,
    ]) {
      expect(externalUrl(bad)).toBeUndefined();
    }
  });
});

describe("决策卡的回答", () => {
  it("只认字符串编号加布尔的是否同意，多带的字段不透传", () => {
    expect(parseClientMessage({ type: "decision/answer", id: "d1", approved: true, extra: 1 })).toEqual({
      type: "decision/answer",
      id: "d1",
      approved: true,
    });
    expect(parseClientMessage({ type: "decision/answer", id: "d1", approved: "yes" })).toBeUndefined();
    expect(parseClientMessage({ type: "decision/answer", id: "d1" })).toBeUndefined();
    expect(parseClientMessage({ type: "decision/answer", id: "", approved: true })).toBeUndefined();
    expect(parseClientMessage({ type: "decision/answer", id: 5, approved: true })).toBeUndefined();
  });
});

describe("端口消息", () => {
  it("格式不对的丢掉，多带的字段不透传", () => {
    expect(parseClientMessage(null)).toBeUndefined();
    expect(parseClientMessage({ type: "turn/start", turnId: "t", input: 42 })).toBeUndefined();
    expect(parseClientMessage({ type: "turn/start", turnId: "", input: "hi" })).toBeUndefined();
    expect(
      parseClientMessage({ type: "turn/start", turnId: "x".repeat(MAX_TURN_ID_CHARS + 1), input: "hi" }),
    ).toBeUndefined();
    expect(parseClientMessage({ type: "unknown", turnId: "t" })).toBeUndefined();
    expect(parseClientMessage({ type: "turn/start", turnId: "t", input: "hi", extra: 1 })).toEqual({
      type: "turn/start",
      turnId: "t",
      input: "hi",
    });
    expect(parseClientMessage({ type: "turn/cancel", turnId: "t", extra: 1 })).toEqual({
      type: "turn/cancel",
      turnId: "t",
    });
  });

  it("授权插件：插件 id 只认清单里的写法，多带的字段不透传", () => {
    expect(parseClientMessage({ type: "plugin/authorize", pluginId: "nexteda.eda-jlceda", x: 1 })).toEqual({
      type: "plugin/authorize",
      pluginId: "nexteda.eda-jlceda",
    });
    for (const bad of ["", " a", "a b", "../x", "a/b", "a\\b", ".hidden", "x".repeat(65), "a\n"]) {
      expect(
        parseClientMessage({ type: "plugin/authorize", pluginId: bad }),
        JSON.stringify(bad),
      ).toBeUndefined();
    }
    expect(parseClientMessage({ type: "plugin/authorize" })).toBeUndefined();
    expect(parseClientMessage({ type: "plugin/authorize", pluginId: 5 })).toBeUndefined();
  });

  it("插件页面：地址、工具名、参数逐个核对", () => {
    const uri = "ui://nexteda.view-3d/board3d";
    expect(parseClientMessage({ type: "page/open", uri, x: 1 })).toEqual({ type: "page/open", uri });
    for (const bad of ["file:///a", "ui://a", "ui://a/b/c", "ui://a/../b", "ui:///b", 5])
      expect(parseClientMessage({ type: "page/open", uri: bad }), String(bad)).toBeUndefined();
    const call = { type: "page/call", uri, id: "1", method: "tools/call", name: "look", arguments: { a: 1 } };
    expect(parseClientMessage({ ...call, resource: "多带的" })).toEqual(call);
    const read = {
      type: "page/call",
      uri,
      id: "1",
      method: "resources/read",
      resource: "nexteda://run/a/1/b",
    };
    expect(parseClientMessage(read)).toEqual(read);
    for (const bad of [
      { uri: "x" },
      { id: "" },
      { method: "tools/list" },
      { name: "a b" },
      { name: undefined },
      { arguments: [1] },
      { arguments: null },
      { arguments: { a: "x".repeat(200_001) } },
    ])
      expect(parseClientMessage({ ...call, ...bad }), Object.keys(bad)[0]).toBeUndefined();
    expect(parseClientMessage({ ...read, resource: 5 })).toBeUndefined();
    expect(parseClientMessage({ ...read, resource: "x".repeat(2049) })).toBeUndefined();
  });

  it("插件页的动作和回答：格式不对的丢掉", () => {
    const load = { type: "shop/do", action: { do: "load" } };
    expect(parseClientMessage({ ...load, x: 1 })).toEqual(load);
    expect(parseClientMessage({ type: "shop/do", action: { do: "uninstall", id: "../x" } })).toBeUndefined();
    const answer = { type: "shop/answer", id: "1", approved: true };
    expect(parseClientMessage(answer)).toEqual(answer);
    expect(parseClientMessage({ ...answer, approved: "是" })).toBeUndefined();
  });

  it("流程页的动作：格式不对的丢掉，多带的字段不透传", () => {
    const sent = (action: unknown) => parseClientMessage({ type: "workflow/do", action });
    const runId = "0b0b0b0b-1111-4222-8333-444444444444";
    const digest = "a".repeat(64);
    for (const action of [
      { do: "load" },
      { do: "pause" },
      { do: "check", id: "draw", inputs: { 板子: "a" } },
      { do: "start", id: "draw", inputs: {}, digest },
      // 编号就是文件名
      { do: "start", id: "画原理图 v2", inputs: {} },
      { do: "start", id: "draw", inputs: {}, limits: { tokens: 9 } },
      { do: "resume", runId },
      { do: "forget", runId },
      { do: "retry", step: "draw" },
      { do: "answer", step: "ok", asked: 1, choice: "redo", note: "" },
      { do: "raise", limits: { steps: 10 } },
    ])
      expect(sent({ ...action, x: 1 }), action.do).toEqual({ type: "workflow/do", action });
    for (const bad of [
      null,
      { do: "rm" },
      { do: "start", id: "../x", inputs: {} },
      { do: "start", id: "..\\x", inputs: {} },
      { do: "start", id: "", inputs: {} },
      { do: "start", id: "画".repeat(65), inputs: {} },
      { do: "retry", step: "画" },
      { do: "start", id: "draw", inputs: { a: 1 } },
      { do: "start", id: "draw", inputs: { a: "x".repeat(20_001) } },
      { do: "start", id: "draw", inputs: {}, digest: "x" },
      { do: "start", id: "draw", inputs: {}, limits: {} },
      { do: "start", id: "draw", inputs: {}, limits: { steps: "9" } },
      { do: "resume", runId: "../../x" },
      { do: "answer", step: "ok", asked: 1, choice: "yes", note: "" },
      { do: "answer", step: "ok", asked: 1.5, choice: "redo", note: "" },
      { do: "raise", limits: {} },
      { do: "raise", limits: { steps: Number.NaN } },
      { do: "raise", limits: { steps: "9" } },
    ])
      expect(sent(bad), JSON.stringify(bad)).toBeUndefined();
  });

  it("输入正好到上限放行，超一个字或全是空白退回并带原因", () => {
    expect(
      parseClientMessage({ type: "turn/start", turnId: "t", input: "字".repeat(MAX_INPUT_CHARS) }),
    ).toHaveProperty("input");
    expect(
      parseClientMessage({ type: "turn/start", turnId: "t", input: "字".repeat(MAX_INPUT_CHARS + 1) }),
    ).toEqual({
      type: "turn/rejected",
      turnId: "t",
      reason: `输入太长：超过 ${MAX_INPUT_CHARS} 个字`,
    });
    expect(parseClientMessage({ type: "turn/start", turnId: "t", input: " \n " })).toEqual({
      type: "turn/rejected",
      turnId: "t",
      reason: "输入是空的",
    });
  });

  it("粘贴的内容：只收一列文字；只粘贴没打字也算说了话；上限连它一起算", () => {
    const start = (input: string, pastes: unknown) =>
      parseClientMessage({ type: "turn/start", turnId: "t", input, pastes });
    expect(start("看看", ["a", "b"])).toEqual({
      type: "turn/start",
      turnId: "t",
      input: "看看",
      pastes: ["a", "b"],
    });
    expect(start("", ["a"])).toHaveProperty("pastes", ["a"]);
    expect(start("看看", [])).toEqual({ type: "turn/start", turnId: "t", input: "看看" });
    for (const bad of ["a", [1], { 0: "a" }, null]) expect(start("看看", bad)).toBeUndefined();
    expect(start(" ", ["\n"])).toMatchObject({ type: "turn/rejected", reason: "输入是空的" });
    const half = "字".repeat(MAX_INPUT_CHARS / 2);
    expect(start("", [half, half])).toHaveProperty("pastes");
    expect(start("多", [half, half])).toMatchObject({ type: "turn/rejected" });
  });
});
