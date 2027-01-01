/**
 * 图纸是插件给的 SVG，属于外部内容。要点选器件就得内联进页面，所以先净化。
 *
 * 两层：DOMPurify（维护中，Apache-2.0 / MPL-2.0）按下面的白名单解析、删掉其余的标签和属性；然后自己过一遍：
 * `style` 拆成呈现属性（CSP `style-src 'self'` 本来就不认标记里的 style，也不为此放宽），带地址的值只许指向本图内部，
 * `<image>` 只许内嵌位图或 SVG（`<img>` 语境里的 SVG 不跑脚本、不外连），id 加前缀免得和页面或另一张图撞名。
 * 选型和实测见 docs/桌面端.md「图纸画布」。
 */
import DOMPurify, { type Config } from "dompurify";

const TAGS = [
  "svg",
  "g",
  "defs",
  "path",
  "line",
  "polyline",
  "polygon",
  "rect",
  "circle",
  "ellipse",
  "text",
  "tspan",
  "title",
  "pattern",
  "mask",
  "clippath",
  "lineargradient",
  "radialgradient",
  "stop",
  "marker",
  "image",
  "#text",
];

/** 可以从 `style` 里拆出来当呈现属性的 */
const PRESENTATION = [
  "fill",
  "stroke",
  "stroke-width",
  "stroke-dasharray",
  "stroke-linecap",
  "stroke-linejoin",
  "fill-opacity",
  "stroke-opacity",
  "opacity",
  "font-family",
  "font-size",
  "font-style",
  "font-weight",
  "vector-effect",
  "shape-rendering",
  "text-anchor",
  "dominant-baseline",
  "display",
  "visibility",
];

const ATTRS = [
  ...PRESENTATION,
  "nx-style",
  "class",
  "id",
  "c_partid",
  "viewbox",
  "preserveaspectratio",
  "width",
  "height",
  "x",
  "y",
  "x1",
  "y1",
  "x2",
  "y2",
  "cx",
  "cy",
  "r",
  "rx",
  "ry",
  "dx",
  "dy",
  "d",
  "points",
  "transform",
  "patternunits",
  "patterncontentunits",
  "patterntransform",
  "maskunits",
  "maskcontentunits",
  "clippathunits",
  "gradientunits",
  "gradienttransform",
  "offset",
  "stop-color",
  "stop-opacity",
  "markerwidth",
  "markerheight",
  "refx",
  "refy",
  "orient",
  "mask",
  "clip-path",
  "marker-start",
  "marker-mid",
  "marker-end",
  "href",
  "xlink:href",
  "xml:space",
  "xmlns",
  "xmlns:xlink",
];

const CONFIG: Config = {
  ALLOWED_TAGS: TAGS,
  ALLOWED_ATTR: ATTRS,
  ALLOW_DATA_ATTR: false,
  ALLOW_ARIA_ATTR: false,
  // DOMPurify 默认只许 http 一类的地址，这里另外放行 data:image；外链在自己那一遍里删掉
  ADD_DATA_URI_TAGS: ["image"],
  // DOMPurify 把 `fill:…` 这样的值当成带协议的地址；原名 `style` 在它的豁免表里，改了名要补上
  ADD_URI_SAFE_ATTR: ["nx-style"],
  NAMESPACE: "http://www.w3.org/1999/xhtml",
  RETURN_DOM: true,
  WHOLE_DOCUMENT: false,
};

/** 嘉立创EDA 导出图里的颜色。认得的打上 `data-fill` / `data-stroke`，暗色下由样式表提亮；认不出的原样 */
const PALETTE: Record<string, string> = {
  "#880000": "pwr",
  "#999999": "dot",
  "#a00000": "part",
  "#008800": "wire",
  "#33cc33": "nc",
  "#0000ff": "label",
  "#000080": "ref",
  "#000000": "pin",
  "#cc0000": "junc",
  "#fffcf8": "paper",
};

/** `#rgb`、`#rrggbb`、`#rrggbbaa`、`rgb()` 归成六位十六进制和透明度；别的写法返回 null */
export function parseColor(value: string): { hex: string; alpha: number } | null {
  const v = value.trim().toLowerCase();
  if (v === "black") return { hex: "#000000", alpha: 1 };
  const short = /^#([0-9a-f])([0-9a-f])([0-9a-f])$/.exec(v);
  if (short) return { hex: `#${short[1]}${short[1]}${short[2]}${short[2]}${short[3]}${short[3]}`, alpha: 1 };
  const long = /^#([0-9a-f]{6})([0-9a-f]{2})?$/.exec(v);
  if (long) return { hex: `#${long[1]}`, alpha: long[2] ? Number.parseInt(long[2], 16) / 255 : 1 };
  const rgb = /^rgb\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})\s*\)$/.exec(v);
  if (rgb) {
    const hex = rgb
      .slice(1)
      .map((n) => Math.min(255, Number(n)).toString(16).padStart(2, "0"))
      .join("");
    return { hex: `#${hex}`, alpha: 1 };
  }
  return null;
}

const LOCAL_URL = /^url\(\s*(['"]?)#([\w.:-]+)\1\s*\)(\s+none)?$/;
const COLOR_FUNCTION = /^(rgba?|hsla?)\([\d\s.,%/+-]*\)$/;
const GEOMETRY = new Set([
  "d",
  "points",
  "transform",
  "patternTransform",
  "gradientTransform",
  "font-family",
]);
const DATA_IMAGE = /^data:image\/(png|jpeg|gif|webp|svg\+xml);base64,[A-Za-z0-9+/=\s]+$/;

let purifier: ReturnType<typeof DOMPurify> | undefined;
let sheets = 0;

/** 值里有没有可能让浏览器去取东西的写法。反斜杠一律不要：CSS 转义能把 `url` 藏起来 */
function safeValue(name: string, value: string): boolean {
  if (value.includes("\\")) return false;
  if (GEOMETRY.has(name) || !value.includes("(")) return true;
  return LOCAL_URL.test(value) || COLOR_FUNCTION.test(value);
}

function declarations(style: string): [string, string][] {
  return style.split(";").flatMap((part): [string, string][] => {
    const at = part.indexOf(":");
    if (at < 0) return [];
    return [
      [
        part.slice(0, at).trim().toLowerCase(),
        part
          .slice(at + 1)
          .replace(/!important/i, "")
          .trim(),
      ],
    ];
  });
}

/**
 * CSP 连净化时的惰性文档都管：解析器一见到 `style`、`on*` 就记一条违规（实测 DOMParser 的几种用法都一样）。
 * 解析前把它们改个名、把 `<style>` 整块去掉。这只是让日志干净，挡不挡得住不靠它：漏掉的照样过下面的白名单。
 */
function quiet(source: string): string {
  return source
    .replace(/<style\b[\s\S]*?<\/style\s*>/gi, "")
    .replace(/(\s)style(\s*=\s*["'])/gi, "$1nx-style$2")
    .replace(/(\s)on[a-z]+(\s*=\s*["'])/gi, "$1nx-on$2");
}

/**
 * 净化成一个可以放进页面的 `<svg>`；解析不出来返回 null，调用方退回 `<img>`。
 * `recolor`：原理图暗色下要提亮。PCB 的颜色是图层，不能动。
 */
export function sanitizeSheet(source: string, recolor = true): SVGSVGElement | null {
  purifier ??= DOMPurify(window);
  if (!purifier.isSupported) return null;
  let root: Element | null;
  try {
    const body = purifier.sanitize(quiet(source), CONFIG) as unknown as Element;
    root = body.querySelector("svg");
  } catch {
    return null;
  }
  if (!root || !(root.getAttribute("viewBox") || Number(root.getAttribute("width")) > 0)) return null;

  const prefix = `s${++sheets}-`;
  const elements = [root, ...root.querySelectorAll("*")];
  // 嘉立创的网格和纸面底色：画布自己有点阵，不要它们
  for (const id of ["gridBg", "fillBg"]) root.querySelector(`#${id}`)?.remove();

  const transforms: [Element, string][] = [];
  for (const el of elements) {
    const style = el.getAttribute("nx-style");
    el.removeAttribute("nx-style");
    for (const [name, value] of declarations(style ?? "")) {
      if (PRESENTATION.includes(name)) el.setAttribute(name, value);
      else if (name === "transform" && safeValue(name, value)) transforms.push([el, value]);
    }
    for (const { name, value } of [...el.attributes]) {
      if (name === "href" || name === "xlink:href") {
        const image = el.localName === "image" && DATA_IMAGE.test(value);
        if (image) continue;
        if (/^#[\w.:-]+$/.test(value) && el.localName !== "image") {
          el.setAttribute(name, `#${prefix}${value.slice(1)}`);
        } else el.removeAttribute(name);
      } else if (!safeValue(name, value)) {
        el.removeAttribute(name);
      } else {
        const local = LOCAL_URL.exec(value);
        if (local) el.setAttribute(name, `url(#${prefix}${local[2]})${local[3] ?? ""}`);
      }
    }
    if (el.id) el.id = `${prefix}${el.id}`;
    // 蒙版和图案里的颜色决定的是透明度，不能换
    if (!recolor || el.closest("mask, pattern")) continue;
    for (const paint of ["fill", "stroke"] as const) {
      const color = parseColor(el.getAttribute(paint) ?? "");
      const role = color && PALETTE[color.hex];
      if (!color || !role) continue;
      el.setAttribute(`data-${paint}`, role);
      if (color.alpha < 1) el.setAttribute(`${paint}-opacity`, color.alpha.toFixed(2));
    }
  }

  const svg = document.importNode(root, true) as SVGSVGElement;
  // `transform` 写在 style 里的（嘉立创标题栏的图标），经 CSSOM 补回；这条路 CSP 不拦
  const all = [root, ...root.querySelectorAll("*")];
  const imported = [svg, ...svg.querySelectorAll("*")];
  for (const [el, value] of transforms) {
    const at = all.indexOf(el);
    const target = imported[at] as SVGElement | undefined;
    if (target) target.style.transform = value;
  }
  if (!svg.getAttribute("viewBox")) {
    svg.setAttribute("viewBox", `0 0 ${svg.getAttribute("width")} ${svg.getAttribute("height")}`);
  }
  for (const name of ["x", "y", "width", "height"]) svg.removeAttribute(name);
  return svg;
}
