import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { ShopState } from "../../shared/plugin-shop";
import { Shop } from "./Shop";

const AT = "https://m.example.com/marketplace.json";
const entry = {
  name: "",
  version: "2.0",
  description: "",
  badge: "没有人审过",
  update: false,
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

it("市场页：撤下的没有安装按钮，说原因和改用哪个；市场读不到、不让装都说", () => {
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
    ],
  };
  const shown = html(state({ markets: [market] }));
  expect(shown.match(/>安装</g)).toHaveLength(1);
  expect(shown).toContain("市场撤下了它：有洞。改用 a.b");
  expect(shown).not.toContain("去掉"); // 官方市场去不掉
  const old = html(
    state({ markets: [{ ...market, problem: { message: "断网" }, blocked: { message: "签名过期" } }] }),
  );
  expect(old).toContain("这是上次读到的，现在读不到：断网");
  expect(old).toContain("现在不从这个市场安装：签名过期");
});

it("忙着时按钮都是灰的；助手没在运行时说清楚", () => {
  const market = { location: AT, official: false, entries: [{ ...entry, id: "a.b", name: "甲" }] };
  const busy = html(state({ markets: [market], busy: "正在卸载" }));
  expect(busy).toContain("正在卸载…");
  for (const words of ["安装", "去掉", "加一个市场"])
    expect(busy).toMatch(new RegExp(`disabled=""[^>]*>${words}<`));
  expect(html(null, false)).toContain("助手没在运行");
});
