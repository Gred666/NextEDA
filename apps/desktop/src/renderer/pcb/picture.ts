/** 一张板子的图：净化过的 SVG、上面的器件框和能开关的图层。格式见 docs/插件规范.md「板子的图」 */
import { type Box, union } from "../sheet/camera";
import { readParts } from "../sheet/model";
import { parseColor, sanitizeSheet } from "../sheet/sanitize";
import { boxOf, solid } from "../sheet/svg-box";

export interface Layer {
  key: string;
  name: string;
  color: string;
  /** 画图的插件说先不显示的 */
  shown: boolean;
  /** 走线看不看得清靠它们；别的收在「更多图层」里 */
  main: boolean;
  /** 同一个 key 分成几组写的，一起开关 */
  groups: SVGElement[];
}

export interface Picture {
  svg: SVGSVGElement;
  refs: ReadonlySet<string>;
  layers: Layer[];
}

const SIDES = new Map([
  ["top", "顶层"],
  ["bottom", "底层"],
]);
const PARTS = new Map([
  ["copper", ""],
  ["silk", "丝印"],
  ["mask", "阻焊"],
  ["paste", "钢网"],
]);
const OTHER = new Map([
  ["pads", "焊盘"],
  ["holes", "孔"],
  ["outline", "板框"],
]);

/** `top-copper` 是顶层，`inner-2` 是第 2 个内层；不认得的照原样写 */
export function layerName(key: string): { name: string; main: boolean } {
  const inner = /^inner-(\d{1,2})$/.exec(key);
  if (inner) return { name: `内层 ${Number(inner[1])}`, main: true };
  const [side = "", what = ""] = key.split("-", 2);
  const [on, part] = [SIDES.get(side), PARTS.get(what)];
  if (on !== undefined && part !== undefined && key === `${side}-${what}`)
    return { name: on + part, main: what === "copper" || what === "silk" };
  return { name: OTHER.get(key) ?? key.slice(0, 20), main: false };
}

export function buildPicture(source: string | undefined): Picture | null {
  const svg = source ? sanitizeSheet(source, false) : null;
  if (!svg) return null;
  const layers = new Map<string, Layer>();
  for (const group of svg.querySelectorAll<SVGElement>("g.layer")) {
    const key = [...group.classList].find((c) => c.startsWith("layer-"))?.slice("layer-".length);
    // 这块板子上没有东西的层不列
    if (!key || group.childElementCount === 0) continue;
    const known = layers.get(key);
    if (known) {
      known.groups.push(group);
      continue;
    }
    const color = parseColor(group.getAttribute("fill") ?? "")?.hex ?? "#808080";
    const shown = group.getAttribute("display") !== "none";
    layers.set(key, { key, ...layerName(key), color, shown, groups: [group] });
  }
  // 铜层、丝印在前，其余的在后：点开「更多图层」时前面几个不挪位置。各自从上往下
  const rank = ({ key, main }: Layer) => (!main ? 2 : key.endsWith("-silk") ? 1 : 0);
  const sorted = [...layers.values()].reverse().sort((a, b) => rank(a) - rank(b));
  return { svg, refs: new Set(readParts(svg).keys()), layers: sorted };
}

/** 放进页面以后才量得出来：每个器件在图上的框 */
export function partBoxes({ svg }: Picture): Map<string, Box> {
  const boxes = new Map<string, Box>();
  for (const [ref, part] of readParts(svg)) {
    const box = union(part.groups.map((g) => boxOf(svg, g)).filter(solid));
    if (box) boxes.set(ref, box);
  }
  return boxes;
}
