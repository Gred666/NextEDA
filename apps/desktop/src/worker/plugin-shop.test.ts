import type { HostConfirmationHandler, HostToolResult } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import { parseShopAction, type ShopState } from "../shared/plugin-shop";
import { ask, markets, PluginShop, plugins } from "./plugin-shop";

const AT = "https://m.example.com/marketplace.json";
const official = { tier: "official", badge: "[NextEDA 官方]" };

function desk() {
  const sent: ShopState[] = [];
  const called: [string, Record<string, unknown>][] = [];
  const answers: Record<string, unknown> = {
    plugin_list: { plugins: [{ id: "a.b", name: "甲", origin: "installed", enabled: true }], problems: [] },
    market_list: { markets: [] },
  };
  let started = 0;
  let closed = 0;
  let question: { message: string; card?: unknown } | undefined;
  const withdraw = new AbortController();
  const shop = new PluginShop(
    async (confirm: HostConfirmationHandler) => {
      started += 1;
      return {
        close: async () => {
          closed += 1;
        },
        callTool: async (name, args): Promise<HostToolResult> => {
          called.push([name, args]);
          if (name === "plugin_install" && question)
            answers[name] = { status: (await confirm(question, withdraw)) ? "installed" : "declined" };
          const answer = answers[name];
          if (answer instanceof Error) throw answer;
          return { isError: false, text: "", structuredContent: (answer ?? { status: "done" }) as never };
        },
      };
    },
    (state) => sent.push(state),
  );
  const settle = () => new Promise((done) => setTimeout(done));
  return {
    shop,
    sent,
    called,
    answers,
    withdraw,
    settle,
    last: () => sent.at(-1) as ShopState,
    asks: (message: string, card?: unknown) => {
      question = { message, card };
    },
    count: () => ({ started, closed }),
  };
}

describe("插件页背后", () => {
  it("没打开过就什么都没有；打开时先给装着的，市场读完再给", async () => {
    const d = desk();
    expect(d.shop.latest()).toBeUndefined();
    await d.shop.act({ do: "load" });
    const withPlugins = d.sent.findIndex((s) => s.plugins !== null);
    expect(d.sent[withPlugins]).toMatchObject({ markets: null, plugins: [{ id: "a.b", enabled: true }] });
    expect(d.last()).toMatchObject({ markets: [], busy: null, failed: null });
    expect(d.shop.latest()).toEqual(d.last());
  });

  it("每个动作交给管理服务的哪个工具", async () => {
    const d = desk();
    const sent = async (action: Parameters<PluginShop["act"]>[0]) => {
      d.called.length = 0;
      await d.shop.act(action);
      return [d.called[0], d.called.some(([name]) => name === "market_list")];
    };
    const id = "a.b";
    expect(await sent({ do: "add", source: "D:/x" })).toEqual([["plugin_install", { source: "D:/x" }], true]);
    expect(await sent({ do: "install", market: AT, id })).toEqual([
      ["plugin_install", { market: AT, id }],
      true,
    ]);
    expect(await sent({ do: "update", id, now: false })).toEqual([["plugin_update", { id }], true]);
    expect(await sent({ do: "update", id, now: true })).toEqual([
      ["plugin_update", { id, acceptJustReleased: true }],
      true,
    ]);
    // 开关、卸载不改市场里的东西，不用再上网读一遍
    expect(await sent({ do: "switch", id, enabled: false, anyway: false })).toEqual([
      ["plugin_set_enabled", { id, enabled: false }],
      false,
    ]);
    expect(await sent({ do: "switch", id, enabled: true, anyway: true })).toEqual([
      ["plugin_set_enabled", { id, enabled: true, acceptWithdrawn: true }],
      false,
    ]);
    expect(await sent({ do: "uninstall", id })).toEqual([["plugin_uninstall", { id }], false]);
    expect(await sent({ do: "addMarket", location: AT })).toEqual([["market_add", { location: AT }], true]);
    expect(await sent({ do: "removeMarket", location: AT })).toEqual([
      ["market_remove", { location: AT }],
      true,
    ]);
  });

  it("问人的时候等着，不接别的动作；答的不是这一张不算；服务撤回就收起来", async () => {
    const d = desk();
    d.asks("装吗", { change: "install", name: "甲", version: "1.0" });
    const doing = d.shop.act({ do: "add", source: "D:/x" });
    await d.settle();
    const asking = d.last().asking;
    expect(asking?.title).toBe("安装「甲」1.0？");
    await d.shop.act({ do: "uninstall", id: "a.b" });
    d.shop.answer("别的", true);
    expect(d.last()).toMatchObject({ asking: { id: asking?.id }, busy: "正在取来检查" });
    d.shop.answer(asking?.id ?? "", true);
    await doing;
    expect(d.last()).toMatchObject({ asking: null, busy: null });
    expect(d.answers.plugin_install).toEqual({ status: "installed" });
    expect(d.called.map(([name]) => name)).not.toContain("plugin_uninstall");

    const again = d.shop.act({ do: "add", source: "D:/x" });
    await d.settle();
    d.withdraw.abort();
    await again;
    expect(d.last().asking).toBeNull();
    expect(d.answers.plugin_install).toEqual({ status: "declined" });
  });

  it("没做成的说原因、哪一行、怎么改；下一个动作开始就清掉", async () => {
    const d = desk();
    const why = { message: "写错了", fix: "改成 pack", file: "nexteda-plugin.json", line: 3, plugin: "x" };
    d.answers.plugin_update = { status: "refused", problem: why };
    await d.shop.act({ do: "update", id: "a.b", now: false });
    expect(d.last().failed).toEqual({ message: "写错了", fix: "改成 pack", where: "nexteda-plugin.json:3" });
    d.answers.plugin_update = { status: "unchanged" };
    await d.shop.act({ do: "update", id: "a.b", now: false });
    expect(d.last().failed?.message).toContain("已经是这一版");
    await d.shop.act({ do: "load" });
    expect(d.last().failed).toBeNull();
  });

  it("服务退出了：说出来，关掉旧的，下次另起一个；上次读到的市场留着", async () => {
    const d = desk();
    d.answers.market_list = { markets: [{ location: AT, plugins: [] }] };
    await d.shop.act({ do: "load" });
    d.answers.market_list = new Error("connection closed");
    await d.shop.act({ do: "load" });
    expect(d.last()).toMatchObject({ failed: { message: "connection closed" }, markets: [{ location: AT }] });
    d.answers.market_list = { markets: [] };
    await d.shop.act({ do: "load" });
    expect(d.count()).toEqual({ started: 2, closed: 1 });
    expect(d.last()).toMatchObject({ failed: null, markets: [] });
  });
});

describe("管理服务给的，界面怎么说", () => {
  it("谁作保照宿主核过的说，没有就是没人审过；坏了的写明是哪个插件", () => {
    const read = plugins({
      plugins: [
        { id: "n.x", origin: "folder", enabled: true },
        {
          id: "a.b",
          origin: "installed",
          seeded: true,
          endorsement: official,
          market: AT,
          source: { location: "https://z/x.zip" },
        },
        { id: "c.d", origin: "installed", endorsement: { tier: "unverified", badge: "第三方 / 未背书" } },
        {
          id: "e.f",
          origin: "installed",
          enabled: true,
          withdrawn: { reason: "有洞", malicious: false, allowed: false, replacement: "a.b" },
        },
        {
          id: "g.h",
          origin: "installed",
          enabled: true,
          withdrawn: { reason: "有洞", malicious: false, allowed: true },
        },
      ],
      problems: [{ plugin: "a.b", message: "内容变了", file: "a.md" }],
    });
    expect(read.plugins.map((p) => [p.unpacked, p.seeded, p.badge])).toEqual([
      [true, false, "没有人审过"],
      [false, true, "[NextEDA 官方]"],
      [false, false, "没有人审过"],
      [false, false, "没有人审过"],
      [false, false, "没有人审过"],
    ]);
    expect(read.plugins[1]).toMatchObject({ market: AT, from: "https://z/x.zip" });
    // 撤下的，说过「仍要用」才算开着
    expect(read.plugins.slice(3)).toMatchObject([
      { enabled: false, withdrawn: { reason: "有洞", malicious: false, replacement: "a.b" } },
      { enabled: true },
    ]);
    expect(read.problems).toEqual([{ message: "a.b：内容变了", where: "a.md" }]);
  });

  it("市场读不到、不让装时说原因，上次那份还在", () => {
    const listed = {
      id: "a.b",
      name: "甲",
      version: "2",
      endorsement: official,
      update: true,
      justReleased: { clockBehind: false },
    };
    const market = {
      location: AT,
      official: true,
      plugins: [listed, { id: "c.d", justReleased: null }],
      problem: { message: "断网" },
      blocked: { message: "签名过期", fix: "" },
    };
    expect(markets({ markets: [market] })).toMatchObject([
      {
        official: true,
        problem: { message: "断网" },
        blocked: { message: "签名过期" },
        entries: [
          { badge: "[NextEDA 官方]", update: true, justReleased: true },
          { justReleased: false, update: false },
        ],
      },
    ]);
  });

  it("确认卡：会读、还会、不会、比原来多要、来源、注意，没有的不写", () => {
    const card = {
      change: "update",
      name: "甲",
      version: "2.0",
      previousVersion: "1.0",
      description: "看板子",
      reads: "插件自己的文件夹",
      also: ["联网，只查 a.com"],
      wont: ["改你的文件", "运行别的程序"],
      adds: ["联网查 a.com"],
      views: ["3D"],
      source: { location: "D:/x" },
      brands: ["嘉立创"],
      unusedFiles: 2,
      endorsement: { tier: "unverified" },
    };
    const shown = ask("1", "原文", card);
    expect([shown.title, shown.agree]).toEqual(["更新「甲」到 2.0？", "更新"]);
    expect(Object.fromEntries(shown.facts.map((f) => [f.label, f.lines]))).toEqual({
      会读: ["插件自己的文件夹"],
      还会: ["联网，只查 a.com", "在项目上方加一页：「3D」"],
      不会: ["改你的文件、运行别的程序"],
      比原来多要: ["联网查 a.com"],
      来源: ["D:/x", "没有人审过"],
      注意: ["名字或作者里提到了嘉立创，没有核实是不是它出的", "有 2 个文件清单里没写，不会装"],
    });
    const back = ask("2", "原文", { ...card, version: "0.9", older: true });
    expect([back.title, back.agree]).toEqual(["退回「甲」到 0.9？", "退回"]);
    expect(back.facts[0]).toEqual({ label: "退回旧版本", lines: ["现在装的是 1.0，比它新"] });
    const gone = ask("3", "原文", { change: "uninstall", id: "li.stock", name: "李家的库存" });
    expect(gone).toMatchObject({ title: "卸载「李家的库存」？", agree: "卸载", facts: [] });
    expect(gone.description).toContain("密钥");
    const market = ask("2", "原文", { change: "addMarket", location: AT, plugins: 9, signed: true });
    expect(market.description).toContain("9 个插件");
    expect(market.facts[0]?.lines).toEqual([AT]);
    // 不认识的卡：原文一个字不少地给人看
    expect(ask("3", "原文", { change: "别的" })).toMatchObject({ description: "原文", facts: [] });
  });
});

it("界面传来的动作逐个核对，多带的字段不透传", () => {
  const id = "a.b";
  for (const good of [
    { do: "load" },
    { do: "add", source: "D:/x" },
    { do: "install", market: AT, id },
    { do: "update", id, now: true },
    { do: "switch", id, enabled: true, anyway: false },
    { do: "uninstall", id },
    { do: "addMarket", location: AT },
    { do: "removeMarket", location: AT },
  ])
    expect(parseShopAction({ ...good, extra: 1 })).toEqual(good);
  for (const bad of [
    null,
    "load",
    { do: "别的" },
    { do: "add", source: " " },
    { do: "add", source: "x".repeat(2049) },
    { do: "install", id },
    { do: "uninstall", id: "../x" },
    { do: "switch", id, enabled: "是" },
    { do: "addMarket", location: 5 },
  ])
    expect(parseShopAction(bad), JSON.stringify(bad)).toBeUndefined();
});
