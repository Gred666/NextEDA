import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { describe, expect, it } from "vitest";
import { BAD_PARAMS, MAX_INPUT_CHARS, ownPage, turnParams } from "./guard";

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

describe("turn/start 参数", () => {
  it("类型不对回参数不对，多带的字段不透传", () => {
    expect(turnParams({ threadId: "t", input: 42 })).toBe(BAD_PARAMS);
    expect(turnParams(null)).toBe(BAD_PARAMS);
    expect(turnParams({ threadId: "t", input: "hi", extra: 1 })).toEqual({ threadId: "t", input: "hi" });
  });

  it("输入正好到上限放行，超一个字回输入太长", () => {
    expect(turnParams({ threadId: "t", input: "字".repeat(MAX_INPUT_CHARS) })).toHaveProperty("input");
    expect(turnParams({ threadId: "t", input: "字".repeat(MAX_INPUT_CHARS + 1) })).toEqual({
      ok: false,
      reason: `输入太长：超过 ${MAX_INPUT_CHARS} 个字`,
    });
  });
});
