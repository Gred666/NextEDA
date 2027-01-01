import { block, progressActivity } from "./icon/glyphs";
import { type Glyph, Icon, STROKE } from "./icon/Icon";
import styles from "./Mark.module.css";

// 状态的形状标记，和文字一起用（颜色 + 形状 + 文字三重区分）。
// 同一个形状只有一种意思：
// 通过 ●、失败 ▲、未完成 ◌（虚线）、进行中（环形进度的弧）；覆盖用三格条 ▰▰▰ / ▰▱▱ / ▱▱▱（虚线），关闭 ⊘；
// 流程的步骤另有三种：做完了（没有检查可过，不能用 ●）✓、等你决定 ◆、还没到 ○（细实线）
// 都画在图标的 24 网格上（design/设计.md 7.2.1），16 px 见方，跟在 13–14 px 的字旁边；颜色由类名给 currentColor。
export type MarkKind =
  | "pass"
  | "fail"
  | "none"
  | "progress"
  | "full"
  | "partial"
  | "blind"
  | "off"
  | "done"
  | "ask"
  | "wait";

const BARS = { full: 3, partial: 1, blind: 0 } as const;

/** ● 直径 15 个单位，16 px 下 10 px；▲ 比圆宽高各多一点，面积看上去和圆相当 */
const SHAPES: Record<Exclude<MarkKind, keyof typeof BARS | "none">, Glyph> = {
  pass: { viewBox: "0 0 24 24", fill: "M19.5 12a7.5 7.5 0 1 1-15 0a7.5 7.5 0 1 1 15 0Z" },
  fail: { viewBox: "0 0 24 24", fill: "M12 4 20.5 19h-17Z" },
  progress: progressActivity,
  off: block,
  done: { viewBox: "0 0 24 24", stroke: "m5 12.5 4.5 4.5L19 7.5" },
  ask: { viewBox: "0 0 24 24", fill: "M12 3.5 20.5 12 12 20.5 3.5 12Z" },
  wait: { viewBox: "0 0 24 24", stroke: "M18.75 12a6.75 6.75 0 1 1-13.5 0a6.75 6.75 0 1 1 13.5 0Z" },
};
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
            strokeWidth={STROKE}
            className={i < filled ? styles.on : styles.cell}
          />
        ))}
      </svg>
    );
  }
  if (kind === "none") {
    // ◌：虚线圆，和 ● 一样大。虚线断开处少了墨，线比图标粗一半，16 px 下才不发虚
    return (
      <svg aria-hidden="true" focusable="false" className={cls} viewBox="0 0 24 24" width={16} height={16}>
        <circle
          cx={12}
          cy={12}
          r={6.75}
          fill="none"
          stroke="currentColor"
          strokeWidth={STROKE * 1.5}
          strokeDasharray="3.3 2"
        />
      </svg>
    );
  }
  return (
    <span className={cls}>
      <Icon glyph={SHAPES[kind]} size={16} decorative />
    </span>
  );
}
