import { block, progressActivity } from "./icon/glyphs";
import { type Glyph, Icon, STROKE } from "./icon/Icon";
import styles from "./Mark.module.css";

// 状态的形状标记，和文字一起用（颜色 + 形状 + 文字三重区分，docs/交互原型.md「信息架构」）。
// 同一个形状只有一种意思，见 docs/桌面端M1交互.md「共同约定」的标记表：
// 通过 ●、失败 ▲、未完成 ◌（虚线，灰）、数据不足 ◌（同一形状，琥珀色）、进行中（环形进度的弧）；覆盖用三格条 ▰▰▰ / ▰▱▱ / ▱▱▱（虚线），关闭 ⊘
// 都画在图标的 24 网格上（design/设计.md 7.2.1），16 px 见方，跟在 13–14 px 的字旁边；颜色由类名给 currentColor。
export type MarkKind =
  | "pass"
  | "fail"
  | "none"
  | "insufficient"
  | "progress"
  | "full"
  | "partial"
  | "blind"
  | "off";

/** ● 直径 15 个单位，16 px 下 10 px；▲ 比圆宽高各多一点，面积看上去和圆相当 */
const SHAPES: Record<"pass" | "fail" | "progress" | "off", Glyph> = {
  pass: { viewBox: "0 0 24 24", fill: "M19.5 12a7.5 7.5 0 1 1-15 0a7.5 7.5 0 1 1 15 0Z" },
  fail: { viewBox: "0 0 24 24", fill: "M12 4 20.5 19h-17Z" },
  progress: progressActivity,
  off: block,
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
            strokeWidth={STROKE}
            className={i < filled ? styles.on : styles.cell}
          />
        ))}
      </svg>
    );
  }
  if (kind === "none" || kind === "insufficient") {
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
