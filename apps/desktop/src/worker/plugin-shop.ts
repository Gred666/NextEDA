// 插件页背后的一头：起插件管理服务（宿主旁边的 `nexteda-pkg`，不在模型用的那条连接上），一次做一件事，
// 把它给的列表和要问人的话整理成界面用的样子。能装什么、装之前问什么都由那个服务定（docs/用户插件.md）。
import { randomUUID } from "node:crypto";
import type { HostConfirmationHandler, HostToolResult } from "@nexteda/agent-runtime";
import type {
  ShopAction,
  ShopAsk,
  ShopEntry,
  ShopMarket,
  ShopPlugin,
  ShopProblem,
  ShopState,
  Withdrawn,
} from "../shared/plugin-shop";

export interface Manager {
  callTool(name: string, args: Record<string, unknown>): Promise<HostToolResult>;
  close(): Promise<void>;
}
type Json = Record<string, unknown>;

const object = (v: unknown): Json =>
  typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Json) : {};
const objects = (v: unknown): Json[] => (Array.isArray(v) ? v.map(object) : []);
const text = (v: unknown, or = ""): string => (typeof v === "string" ? v : or);
const texts = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x) => typeof x === "string") : []);

/** 没有签名、也没有人审过 */
const NOBODY = "没有人审过";
const badge = (endorsement: unknown): string => {
  const { tier, badge: words } = object(endorsement);
  return tier === undefined || tier === "unverified" ? NOBODY : text(words, NOBODY);
};

function problem(v: unknown): ShopProblem {
  const { message, fix, file, line } = object(v);
  const where = text(file) + (typeof line === "number" ? `:${line}` : "");
  return {
    message: text(message, "没有说明原因"),
    ...(text(fix) ? { fix: text(fix) } : {}),
    ...(where ? { where } : {}),
  };
}

function withdrawn(v: unknown): { withdrawn?: Withdrawn } {
  if (!v) return {};
  const { reason, malicious, replacement } = object(v);
  const instead = text(replacement);
  return {
    withdrawn: {
      reason: text(reason),
      malicious: malicious === true,
      ...(instead ? { replacement: instead } : {}),
    },
  };
}

export function plugins(list: Json): { plugins: ShopPlugin[]; problems: ShopProblem[] } {
  return {
    plugins: objects(list.plugins).map((p) => ({
      id: text(p.id),
      name: text(p.name),
      version: text(p.version),
      description: text(p.description),
      unpacked: p.origin === "folder",
      seeded: p.seeded === true,
      // 被撤下的，用户说过「仍要用」才真的在用
      enabled: p.enabled === true && (!p.withdrawn || object(p.withdrawn).allowed === true),
      badge: badge(p.endorsement),
      ...(text(p.market) ? { market: text(p.market) } : {}),
      ...(text(object(p.source).location) ? { from: text(object(p.source).location) } : {}),
      ...withdrawn(p.withdrawn),
    })),
    problems: objects(list.problems).map((p) => ({
      ...problem(p),
      message: [text(p.plugin), problem(p).message].filter(Boolean).join("："),
    })),
  };
}

const entry = (p: Json): ShopEntry => ({
  id: text(p.id),
  name: text(p.name),
  version: text(p.version),
  description: text(p.description),
  badge: badge(p.endorsement),
  update: p.update === true,
  older: p.older === true,
  justReleased: Boolean(p.justReleased),
  ...(text(p.needsApp) ? { needsApp: text(p.needsApp) } : {}),
  ...withdrawn(p.withdrawn),
});

export const markets = (list: Json): ShopMarket[] =>
  objects(list.markets).map((m) => ({
    location: text(m.location),
    official: m.official === true,
    entries: objects(m.plugins).map(entry),
    ...(m.problem ? { problem: problem(m.problem) } : {}),
    ...(m.blocked ? { blocked: problem(m.blocked) } : {}),
  }));

/** 确认卡上的话（字段见 docs/用户插件.md 第六节）；认不出的卡照原文问 */
export function ask(id: string, message: string, v: unknown): ShopAsk {
  const card = object(v);
  const known = { install: "安装", update: "更新", addMarket: "添加", uninstall: "卸载" }[text(card.change)];
  if (!known) return { id, title: "请你确认", description: message, facts: [], agree: "同意" };
  if (known === "添加")
    return {
      id,
      title: "添加这个市场？",
      description: `里面有 ${Number(card.plugins) || 0} 个插件，装每一个之前还会再问你。`,
      facts: [
        { label: "地址", lines: [text(card.location)] },
        { label: "签名", lines: [card.signed === true ? "核对过是谁的市场" : "没有，不知道是谁的"] },
      ],
      agree: known,
    };
  if (known === "卸载")
    return {
      id,
      title: `卸载「${text(card.name)}」？`,
      description: "你给它填过密钥，会一起删掉，再装要重新填。",
      facts: [],
      agree: known,
    };
  const pages = texts(card.views).map((page) => `「${page}」`);
  const from = text(object(card.source).location);
  const facts = [
    {
      label: "退回旧版本",
      lines: card.older === true ? [`现在装的是 ${text(card.previousVersion)}，比它新`] : [],
    },
    { label: "会读", lines: [text(card.reads)] },
    {
      label: "还会",
      lines: [...texts(card.also), ...(pages.length > 0 ? [`在项目上方加一页：${pages.join("、")}`] : [])],
    },
    { label: "不会", lines: [texts(card.wont).join("、")] },
    { label: "比原来多要", lines: texts(card.adds) },
    { label: "来源", lines: [text(card.market) || from, badge(card.endorsement)] },
    {
      label: "注意",
      lines: [
        ...texts(card.brands).map((brand) => `名字或作者里提到了${brand}，没有核实是不是它出的`),
        ...(Number(card.unusedFiles) > 0 ? [`有 ${Number(card.unusedFiles)} 个文件清单里没写，不会装`] : []),
      ],
    },
  ];
  const before = text(card.previousVersion);
  const older = card.older === true;
  const agree = older ? "退回" : known;
  return {
    id,
    title: `${agree}「${text(card.name)}」${before ? `到 ${text(card.version)}` : text(card.version)}？`,
    description: text(card.description),
    facts: facts
      .map(({ label, lines }) => ({ label, lines: lines.filter(Boolean) }))
      .filter(({ lines }) => lines.length > 0),
    agree,
  };
}

const DOING: Record<Exclude<ShopAction["do"], "load">, string> = {
  add: "正在取来检查",
  install: "正在下载检查",
  update: "正在下载检查",
  switch: "正在处理",
  uninstall: "正在卸载",
  addMarket: "正在读这个市场",
  removeMarket: "正在处理",
};

function call(action: Exclude<ShopAction, { do: "load" }>): [string, Json] {
  switch (action.do) {
    case "add":
      return ["plugin_install", { source: action.source }];
    case "install":
      return ["plugin_install", { market: action.market, id: action.id }];
    case "update":
      return ["plugin_update", { id: action.id, ...(action.now ? { acceptJustReleased: true } : {}) }];
    case "switch":
      return [
        "plugin_set_enabled",
        { id: action.id, enabled: action.enabled, ...(action.anyway ? { acceptWithdrawn: true } : {}) },
      ];
    case "uninstall":
      return ["plugin_uninstall", { id: action.id }];
    case "addMarket":
      return ["market_add", { location: action.location }];
    case "removeMarket":
      return ["market_remove", { location: action.location }];
  }
}

export class PluginShop {
  private state: ShopState = {
    plugins: null,
    markets: null,
    problems: [],
    busy: null,
    failed: null,
    asking: null,
  };
  private opened = false;
  private manager: Promise<Manager> | undefined;
  private settle: ((approved: boolean) => void) | undefined;

  constructor(
    private readonly connect: (confirm: HostConfirmationHandler) => Promise<Manager>,
    private readonly publish: (state: ShopState) => void,
  ) {}

  /** 用户打开过这一页才有 */
  latest(): ShopState | undefined {
    return this.opened ? this.state : undefined;
  }

  answer(id: string, approved: boolean): void {
    if (this.state.asking?.id === id) this.settle?.(approved);
  }

  /** 一次做一件：前一件没完就不接新的，按钮那时也是灰的 */
  async act(action: ShopAction): Promise<void> {
    if (this.state.busy) return;
    this.opened = true;
    this.set({ busy: action.do === "load" ? "正在读装着的插件" : DOING[action.do], failed: null });
    try {
      if (action.do !== "load") {
        const said = await this.ask(...call(action));
        if (said.status === "refused") this.set({ failed: problem(said.problem) });
        if (said.status === "unchanged") this.set({ failed: { message: "已经是这一版了" } });
      }
      this.set(plugins(await this.ask("plugin_list", {})));
    } catch (err) {
      this.fail(err);
    }
    this.set({ busy: null });
    // 市场要上网读，慢的时候装着的插件照样能管。开关和卸载不改市场里的东西
    if (action.do !== "switch" && action.do !== "uninstall") await this.readMarkets();
  }

  private async readMarkets(): Promise<void> {
    try {
      this.set({ markets: markets(await this.ask("market_list", {})) });
    } catch (err) {
      this.fail(err);
      this.set({ markets: this.state.markets ?? [] });
    }
  }

  private fail(err: unknown): void {
    // 服务可能已经退出：下次重新起
    void this.manager?.then((m) => m.close()).catch(() => {});
    this.manager = undefined;
    this.set({ failed: { message: err instanceof Error ? err.message : String(err) } });
  }

  private async ask(tool: string, args: Json): Promise<Json> {
    this.manager ??= this.connect((request, { signal }) => this.confirm(request, signal));
    const result = await (await this.manager).callTool(tool, args);
    if (result.isError) throw new Error(result.text);
    return result.structuredContent ?? {};
  }

  private confirm(request: { message: string; card?: unknown }, signal: AbortSignal): Promise<boolean> {
    return new Promise((resolve) => {
      this.settle = (approved) => {
        this.settle = undefined;
        signal.removeEventListener("abort", withdrawn);
        this.set({ asking: null });
        resolve(approved);
      };
      const withdrawn = () => this.settle?.(false);
      signal.addEventListener("abort", withdrawn);
      this.set({ asking: ask(randomUUID(), request.message, request.card) });
    });
  }

  private set(change: Partial<ShopState>): void {
    this.state = { ...this.state, ...change };
    this.publish(this.state);
  }
}
