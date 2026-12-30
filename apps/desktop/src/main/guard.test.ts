import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { describe, expect, it } from "vitest";
import { externalUrl, MAX_INPUT_CHARS, MAX_TURN_ID_CHARS, ownPage, parseClientMessage } from "./guard";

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

  it("检查嘉立创和授权插件：插件 id 只认清单里的写法，多带的字段不透传", () => {
    expect(parseClientMessage({ type: "experience/query", lcsc: "C25804", model: "0603WAF", x: 1 })).toEqual({
      type: "experience/query",
      lcsc: "C25804",
      model: "0603WAF",
    });
    // 料号格式不对、型号太长或空白的丢掉；两个都没有就整条不认
    expect(
      parseClientMessage({ type: "experience/query", lcsc: "25804", model: "x".repeat(101) }),
    ).toBeUndefined();
    expect(parseClientMessage({ type: "experience/query", model: "  " })).toBeUndefined();
    expect(parseClientMessage({ type: "experience/query", lcsc: 1, model: "m" })).toEqual({
      type: "experience/query",
      model: "m",
    });
    expect(parseClientMessage({ type: "eda/recheck", extra: 1 })).toEqual({ type: "eda/recheck" });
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
});
