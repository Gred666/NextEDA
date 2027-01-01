// 首页的板子按同一比例摆（design/设计.md 14.9）：大的小的一眼看得出来，旁边一段比例尺。

export interface Size {
  width: number;
  height: number;
}

/** 一块板子最多占这么大（像素） */
export const ROOM: Size = { width: 320, height: 214 };
/** 再小就认不出是哪块 */
const SMALLEST = 64;

/** 图上写的实际尺寸（毫米）；没写就不知道多大。只看开头的 `<svg …>` */
export function sizeOf(svg: string): Size | null {
  const root = /<svg\b[^>]*>/.exec(svg.slice(0, 4096))?.[0] ?? "";
  const mm = (name: string) => Number(new RegExp(`\\s${name}="([\\d.]+)mm"`).exec(root)?.[1]);
  const [width, height] = [mm("width"), mm("height")];
  return width > 0 && height > 0 ? { width, height } : null;
}

/** 放得进 `ROOM` 的最大比例（像素每毫米） */
const fitOne = ({ width, height }: Size) => Math.min(ROOM.width / width, ROOM.height / height);

/** 大家共用的比例。有一块不知道多大，或者大小差太多、小的会看不清，就各按各的，返回 null */
export function sharedScale(sizes: readonly (Size | null)[]): number | null {
  const known = sizes.filter((s) => s !== null);
  if (known.length === 0 || known.length < sizes.length) return null;
  const scale = Math.min(...known.map(fitOne));
  return known.every((s) => Math.max(s.width, s.height) * scale >= SMALLEST) ? scale : null;
}

/** 在首页上画多大（像素）；不知道多大的交给 `max-width`、`max-height` */
export function drawnAt(size: Size | null, shared: number | null): Size | null {
  if (!size) return null;
  const scale = shared ?? fitOne(size);
  return { width: size.width * scale, height: size.height * scale };
}

/** 比例尺取一个整数：不短于 40 像素里最小的 */
export function rulerOf(scale: number): number {
  return [1, 2, 5, 10, 20, 50, 100, 200].find((mm) => mm * scale >= 40) ?? 500;
}
