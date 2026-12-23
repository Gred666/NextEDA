import { clock, failed, off, passed, progress, unverified, warning } from "./icon/glyphs";
import { type Glyph, Icon, STROKE } from "./icon/Icon";
import styles from "./Mark.module.css";

// 状态的形状标记，和文字一起用（颜色 + 形状 + 文字三重区分，docs/交互原型.md「信息架构」）。
// 同一个形状只有一种意思：通过是圈里打勾、不通过是圈里打叉、没验是虚线圈（只在检查和物料页）、要留意是三角、
// 等你决定是钟、进行中是一段弧、关掉了是禁止号；覆盖用三格条 ▰▰▰ / ▰▱▱ / ▱▱▱（虚线）。
export type MarkKind =
  | "pass"
  | "fail"
  | "none"
  | "warn"
  | "wait"
  | "progress"
  | "full"
  | "partial"
  | "blind"
  | "off";

const SHAPES: Record<Exclude<MarkKind, "full" | "partial" | "blind">, Glyph> = {
  pass: passed,
  fail: failed,
  none: unverified,
  warn: warning,
  wait: clock,
  progress,
  off,
};

const BARS = { full: 3, partial: 1, blind: 0 } as const;
const isBar = (kind: MarkKind): kind is keyof typeof BARS => kind in BARS;

export function Mark({ kind }: { kind: MarkKind }) {
  const cls = `${styles.mark} ${styles[kind]}`;
  if (isBar(kind)) {
    const filled = BARS[kind];
    // 三格条横向排三格，网格单位和图标一样大，只是更宽（36 × 24 单位，24 × 16 px）
    return (
      <svg aria-hidden="true" focusable="false" className={cls} viewBox="0 0 36 24" width={24} height={16}>
        {[0, 1, 2].map((i) => (
          <rect
            key={i}
            x={3.75 + i * 11}
            y={4.75}
            width={6.5}
            height={14.5}
            rx={1}
            strokeWidth={STROKE}
            className={i < filled ? styles.on : styles.cell}
          />
        ))}
      </svg>
    );
  }
  return (
    <span className={cls}>
      <Icon glyph={SHAPES[kind]} size={16} decorative />
    </span>
  );
}
