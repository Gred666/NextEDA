// 图标（design/设计.md 第 12 节）：形状在 glyphs.tsx。颜色一律跟 currentColor，由用的地方的文字色决定。
import type { ReactNode } from "react";
import styles from "./Icon.module.css";

/** 一个图标的几何：24 网格里的线条 */
export type Glyph = ReactNode;

export const STROKE = 1.6;

/** 18 给导航，16 跟在 13–14 px 的字旁边，20 是默认和插件行 */
export type IconSize = 16 | 18 | 20;

/**
 * 有意思的图标要给 label，读屏读它（比如只有图标的按钮）；旁边已经有同样意思的文字时写 decorative，对读屏隐藏，
 * 免得读两遍。两样必须选一样，不能漏掉。
 */
type Naming = { label: string; decorative?: never } | { decorative: true; label?: never };

export function Icon({ glyph, size = 20, label }: { glyph: Glyph; size?: IconSize } & Naming) {
  const svg = {
    className: styles.icon,
    viewBox: "0 0 24 24",
    width: size,
    height: size,
    fill: "none",
    stroke: "currentColor",
    strokeWidth: STROKE,
    strokeLinecap: "round",
    strokeLinejoin: "round",
  } as const;
  return label !== undefined ? (
    <svg {...svg} role="img" aria-label={label}>
      {glyph}
    </svg>
  ) : (
    <svg {...svg} aria-hidden="true" focusable="false">
      {glyph}
    </svg>
  );
}
