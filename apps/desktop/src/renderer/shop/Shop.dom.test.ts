// @vitest-environment jsdom
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { ShopPlugin, ShopState } from "../../shared/plugin-shop";
import { Mine, Shop } from "./Shop";

const AT = "https://m.example.com/marketplace.json";
const entry = {
  name: "",
  version: "2.0",
  description: "",
  badge: "没有人审过",
  update: false,
  older: false,
  justReleased: false,
};
const state = (over: Partial<ShopState>): ShopState => ({
  plugins: [],
  markets: [],
  problems: [],
  busy: null,
  failed: null,
  asking: null,
  ...over,
});
const html = (shown: ShopState | null, ready = true) =>
  renderToStaticMarkup(createElement(Shop, { state: shown, ready, act: () => {}, onClose: () => {} }));

it("市场页：撤下的、要更新 NextEDA 的没有安装按钮，都说原因；市场读不到、不让装都说", () => {
  const market = {
    location: AT,
    official: true,
    entries: [
      { ...entry, id: "a.b", name: "好的" },
      {
        ...entry,
        id: "c.d",
        name: "撤的",
        withdrawn: { reason: "有洞", malicious: false, replacement: "a.b" },
      },
      { ...entry, id: "e.f", name: "新的", needsApp: "0.3.0" },
    ],
  };
  const shown = html(state({ markets: [market] }));
  expect(shown.match(/>安装</g)).toHaveLength(1);
  expect(shown).toContain("要先把 NextEDA 更新到 0.3.0");
  expect(shown).toContain("市场撤下了它：有洞。改用 a.b");
  expect(shown).not.toContain("去掉"); // 官方市场去不掉
  const old = html(
    state({ markets: [{ ...market, problem: { message: "断网" }, blocked: { message: "签名过期" } }] }),
  );
  expect(old).toContain("这是上次读到的，现在读不到：断网");
  expect(old).toContain("现在不从这个市场安装：签名过期");
});

it("维护者退回去的，按钮写「退回」，不说成更新", () => {
  const mine = { id: "a.b", name: "甲", version: "1.1", description: "", badge: "" };
  const plugins = [{ ...mine, unpacked: false, seeded: false, enabled: true, market: AT }];
  const listed = { ...entry, id: "a.b", name: "甲", version: "1.0", update: true };
  const shown = (over: object) =>
    html(state({ plugins, markets: [{ location: AT, official: false, entries: [{ ...listed, ...over }] }] }));
  expect(shown({ older: true })).toContain(">退回到 1.0<");
  expect(shown({ older: true })).not.toContain("更新到");
  expect(shown({ older: true, justReleased: true })).toContain("建议明天再退回");
  expect(shown({})).toContain(">更新到 1.0<");
});

it("忙着时按钮都是灰的；助手没在运行时说清楚", () => {
  const market = { location: AT, official: false, entries: [{ ...entry, id: "a.b", name: "甲" }] };
  const busy = html(state({ markets: [market], busy: "正在卸载" }));
  expect(busy).toContain("正在卸载…");
  for (const words of ["安装", "去掉", "加一个市场"])
    expect(busy).toMatch(new RegExp(`disabled=""[^>]*>${words}<`));
  expect(html(null, false)).toContain("助手没在运行");
});

it("我的：安装包带来的和自己装的一样能停、能卸；没有装、直接从文件夹运行的只列出来", () => {
  const mine = (over: Partial<ShopPlugin>): ShopPlugin => ({
    id: "a.b",
    name: "甲",
    version: "1.0",
    description: "",
    unpacked: false,
    seeded: false,
    enabled: true,
    badge: "没有人审过",
    ...over,
  });
  const shown = (p: ShopPlugin) => {
    const page = document.createElement("div");
    page.innerHTML = renderToStaticMarkup(
      createElement(Mine, { state: state({ plugins: [p] }), busy: false, act: () => {}, wanted: () => true }),
    );
    const group = page.querySelectorAll("section")[1];
    return [
      group?.querySelector("h2")?.textContent,
      ...[...(group?.querySelectorAll("button") ?? [])].map(
        (b) => b.textContent || b.getAttribute("aria-label"),
      ),
    ];
  };
  expect(shown(mine({ from: "D:/a" }))).toEqual(["自己加的", "重新取一次", "卸载", "使用「甲」"]);
  expect(shown(mine({ market: AT }))).toEqual(["市场装的", "卸载", "使用「甲」"]);
  expect(shown(mine({ seeded: true, market: AT }))).toEqual(["安装包带来的", "卸载", "使用「甲」"]);
  expect(shown(mine({ unpacked: true }))).toEqual(["没有装，直接从文件夹运行"]);
});
