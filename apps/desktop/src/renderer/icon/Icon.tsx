// 图标（design/设计.md 7.2.12）：通用图标取 Material Symbols Outlined，EDA 专用图标在同一套 24 网格上自绘。
// 颜色一律跟 currentColor，由用的地方的文字色决定；图标本身不带颜色。
import styles from "./Icon.module.css";

/** 一个图标的几何：填充的轮廓（Material Symbols）或描边的线（自绘），坐标系都是 24 个单位见方 */
export interface Glyph {
  viewBox: string;
  /** 填充的路径 */
  fill?: string;
  /** 描边的路径，线宽 STROKE、方头线端 */
  stroke?: string;
}

/** Material Symbols 的 SVG 是 960 单位见方（viewBox 0 -960 960 960）、只有一条 path */
const SYMBOL_VIEWBOX = "0 -960 960 960";

/**
 * 自绘线宽：照 @material-symbols/svg-400 实量。arrow_back 的横杆是 `h526v60`，60 / 960 × 24 = 1.5，
 * 自绘图标用同样粗的线，和 Material Symbols 并排时不跳。
 */
export const STROKE = 1.5;

/** 从 `?raw` 引进来的 Material Symbols SVG 原文取出路径；包里的格式变了就在构建时报错，不静默画空 */
export function symbol(svg: string): Glyph {
  const viewBox = /viewBox="([^"]+)"/.exec(svg)?.[1];
  const paths = [...svg.matchAll(/<path d="([^"]+)"/g)];
  if (viewBox !== SYMBOL_VIEWBOX || paths.length !== 1 || !paths[0]?.[1])
    throw new Error(`不认识的 Material Symbols SVG：${svg.slice(0, 80)}`);
  return { viewBox, fill: paths[0][1] };
}

/** 20 是桌面密集布局的默认（M3 给桌面的 20 网格），16 跟在 13–14 px 的字旁边，24 只给大块空状态 */
export type IconSize = 16 | 20 | 24;

/**
 * 有意思的图标要给 label，读屏读它（比如只有图标的按钮）；旁边已经有同样意思的文字时写 decorative，对读屏隐藏，
 * 免得读两遍。两样必须选一样，不能漏掉。
 */
type Naming = { label: string; decorative?: never } | { decorative: true; label?: never };

export function Icon({ glyph, size = 20, label }: { glyph: Glyph; size?: IconSize } & Naming) {
  const paths = (
    <>
      {glyph.fill && <path d={glyph.fill} fill="currentColor" />}
      {glyph.stroke && (
        <path
          d={glyph.stroke}
          fill="none"
          stroke="currentColor"
          strokeWidth={STROKE}
          strokeLinecap="square"
          strokeLinejoin="miter"
        />
      )}
    </>
  );
  const box = { className: styles.icon, viewBox: glyph.viewBox, width: size, height: size };
  return label !== undefined ? (
    <svg {...box} role="img" aria-label={label}>
      {paths}
    </svg>
  ) : (
    <svg {...box} aria-hidden="true" focusable="false">
      {paths}
    </svg>
  );
}
