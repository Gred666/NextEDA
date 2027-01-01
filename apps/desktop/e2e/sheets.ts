/**
 * e2e 用的图纸：样稿里那张用例 1 真机导出的原理图（嘉立创EDA 3.x），换回导出原色。
 * 样稿把颜色写成了 CSS 变量，这里按 design/设计.md 12.8 的原色表换回来。
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const COLORS: Record<string, string> = {
  pwr: "#880000",
  dot: "#999999",
  part: "#A00000",
  wire: "#008800",
  nc: "#33CC33",
  label: "#0000FF",
  ref: "#000080",
  pin: "#000000",
  junc: "#CC0000",
};

export function realSheet(): string {
  const mockup = readFileSync(
    join(__dirname, "..", "..", "..", "design", "mockups", "331-layout.html"),
    "utf8",
  );
  const data = /id="sheet-data"[^>]*>([^<]*)</.exec(mockup)?.[1] ?? "";
  return Buffer.from(data.trim(), "base64")
    .toString("utf8")
    .replace(/var\(--s-([a-z]+)\)/g, (all, name: string) => COLORS[name] ?? all);
}

/** 从图上拿掉这几个器件，当「改前」 */
export function withoutParts(svg: string, refs: readonly string[]): string {
  let out = svg;
  for (const ref of refs) {
    const at = out.indexOf(`>${ref}</tspan>`);
    const start = out.lastIndexOf('<g c_partid="part"', at);
    if (at < 0 || start < 0) throw new Error(`图上没有 ${ref}`);
    // 从这一组的开头数 <g 和 </g>，找到它自己的结尾
    const tag = /<g\b[^>]*?(\/?)>|<\/g>/g;
    tag.lastIndex = start;
    let depth = 0;
    for (let m = tag.exec(out); m; m = tag.exec(out)) {
      if (m[0] === "</g>") depth--;
      else if (m[1] !== "/") depth++;
      if (depth === 0) {
        out = out.slice(0, start) + out.slice(tag.lastIndex);
        break;
      }
    }
  }
  return out;
}

/** 把这张图的器件、网络标记和导线平铺 `copies` 份，位号改成不重复的：量大图性能用的合成图 */
export function tiled(svg: string, copies: number): string {
  const head = svg.indexOf('<g c_partid="part"');
  const body = svg.slice(head, svg.lastIndexOf("</svg>"));
  const root = /<svg\b[^>]*>/.exec(svg)?.[0] ?? "";
  const defs = /<defs\b[\s\S]*?<\/defs\s*>/.exec(svg)?.[0] ?? "";
  const cols = Math.ceil(Math.sqrt(copies));
  const tiles = Array.from({ length: copies }, (_, i) => {
    const renamed = body.replace(
      />([A-Z]{1,4})(\d{1,2})<\/tspan>/g,
      (_all, kind: string, n: string) => `>${kind}${i * 100 + Number(n)}</tspan>`,
    );
    return `<g transform="translate(${(i % cols) * 1200}, ${Math.floor(i / cols) * 900})">${renamed}</g>`;
  }).join("");
  const rows = Math.ceil(copies / cols);
  const open = root
    .replace(/viewBox="[^"]*"/, `viewBox="0 -850 ${cols * 1200} ${rows * 900}"`)
    .replace(/ (x|y)="[^"]*"/g, "");
  return `${open}${defs}${tiles}</svg>`;
}

/** 用例 1 的生产文件画出来的图 */
export async function drawnBoard(file: "pcb.svg" | "board-top.svg"): Promise<string> {
  const plugin = join(__dirname, "..", "..", "..", "plugins", "mfg-check", "lib");
  const { drawBoard } = await import(pathToFileURL(join(plugin, "draw.mjs")).href);
  const { inspectPack } = await import(pathToFileURL(join(plugin, "crosscheck.mjs")).href);
  const gerberDir = join(__dirname, "../../../testcases/01-mcu-sht40-board/fixtures/export/mfg");
  return drawBoard(inspectPack({ gerberDir })).files.get(file);
}

/** 那张 PCB 图平铺 `copies` 份（位号不重复）：量大板子的性能用 */
export async function realBoard(copies: number): Promise<string> {
  const svg = await drawnBoard("pcb.svg");
  const [, defs = "", body = ""] = /<svg[^>]*>(<defs>.*?<\/defs>)?(.*)<\/svg>/s.exec(svg) ?? [];
  const cols = Math.ceil(Math.sqrt(copies));
  const tiles = Array.from({ length: copies }, (_, i) => {
    const own = body.replace(
      />([A-Z]+)(\d+)<\/text>/g,
      (_all, kind, n) => `>${kind}${i * 100 + Number(n)}</text>`,
    );
    return `<g transform="translate(${(i % cols) * 54}, ${Math.floor(i / cols) * 38})">${own}</g>`;
  });
  const size = `-2 -2 ${cols * 54} ${Math.ceil(copies / cols) * 38}`;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${size}">${defs}${tiles.join("")}</svg>`;
}
