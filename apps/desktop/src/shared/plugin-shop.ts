// 插件页：市场、装、更新、开关、卸载。都是 `nexteda-pkg` 的插件管理服务做的，助手进程转，界面只显示。

export type ShopAction =
  | { do: "load" }
  /** 文件夹、压缩包的路径，或压缩包的 https 地址 */
  | { do: "add"; source: string }
  | { do: "install"; market: string; id: string }
  /** `now`：上架不到一天的新版本，用户说现在就要 */
  | { do: "update"; id: string; now: boolean }
  /** `anyway`：被市场撤下了，用户看过原因还要用 */
  | { do: "switch"; id: string; enabled: boolean; anyway: boolean }
  | { do: "uninstall"; id: string }
  | { do: "addMarket"; location: string }
  | { do: "removeMarket"; location: string };

export interface ShopProblem {
  message: string;
  fix?: string;
  /** 哪个文件的哪一行 */
  where?: string;
}

/** 市场撤下了它 */
export interface Withdrawn {
  reason: string;
  /** 说是恶意的，谁都不能再打开 */
  malicious: boolean;
  /** 市场说改用哪个 */
  replacement?: string;
}

/** 这台电脑上有的 */
export interface ShopPlugin {
  id: string;
  name: string;
  version: string;
  description: string;
  /** 直接从文件夹运行、没有装过的（写插件时用），这一页管不了它 */
  unpacked: boolean;
  /** 安装包带来的；别的和自己装的一样 */
  seeded: boolean;
  enabled: boolean;
  /** 谁给它作保 */
  badge: string;
  /** 从哪个市场装的 */
  market?: string;
  /** 从哪里装的：路径或网址 */
  from?: string;
  withdrawn?: Withdrawn;
}

/** 市场里列着的 */
export interface ShopEntry {
  id: string;
  name: string;
  version: string;
  description: string;
  badge: string;
  /** 装着的不是这一版 */
  update: boolean;
  /** 比装着的旧：维护者退回去了 */
  older: boolean;
  justReleased: boolean;
  /** 这个 NextEDA 太旧，要更新到这一版才能装 */
  needsApp?: string;
  withdrawn?: Withdrawn;
}

export interface ShopMarket {
  location: string;
  official: boolean;
  entries: ShopEntry[];
  /** 读不到；`entries` 还有东西就是上次那份 */
  problem?: ShopProblem;
  /** 现在不从它安装，为什么 */
  blocked?: ShopProblem;
}

/** 要用户点头的事。话是管理服务按插件的清单写的 */
export interface ShopAsk {
  id: string;
  title: string;
  description: string;
  facts: { label: string; lines: string[] }[];
  agree: string;
}

export interface ShopState {
  /** 还没读到时是 null */
  plugins: ShopPlugin[] | null;
  markets: ShopMarket[] | null;
  /** 装着的插件里坏了的 */
  problems: ShopProblem[];
  /** 正在做什么；做完之前不接别的 */
  busy: string | null;
  failed: ShopProblem | null;
  asking: ShopAsk | null;
}

const PLUGIN_ID = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const MAX_PLACE_CHARS = 2048;

/** 界面传来的不可信：逐个核对，多带的字段不透传 */
export function parseShopAction(value: unknown): ShopAction | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const v = value as Record<string, unknown>;
  const place = (p: unknown): p is string =>
    typeof p === "string" && p.trim() !== "" && p.length <= MAX_PLACE_CHARS;
  if (v.do === "load") return { do: v.do };
  if (v.do === "add") return place(v.source) ? { do: v.do, source: v.source.trim() } : undefined;
  if (v.do === "addMarket" || v.do === "removeMarket")
    return place(v.location) ? { do: v.do, location: v.location.trim() } : undefined;
  const { id } = v;
  if (typeof id !== "string" || !PLUGIN_ID.test(id)) return undefined;
  if (v.do === "install") return place(v.market) ? { do: v.do, market: v.market, id } : undefined;
  if (v.do === "update") return { do: v.do, id, now: v.now === true };
  if (v.do === "switch" && typeof v.enabled === "boolean")
    return { do: v.do, id, enabled: v.enabled, anyway: v.anyway === true };
  return v.do === "uninstall" ? { do: v.do, id } : undefined;
}
