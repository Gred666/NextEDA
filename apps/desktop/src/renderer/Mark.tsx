import styles from "./Mark.module.css";

// 状态的形状标记，和文字一起用（颜色 + 形状 + 文字三重区分，docs/交互原型.md「信息架构」）。
// 同一个形状只有一种意思，见 docs/桌面端M1交互.md「共同约定」的标记表：
// 通过 ●、失败 ▲、未完成 ○（虚线）、进行中 ↻；覆盖用三格条 ▰▰▰ / ▰▱▱ / ▱▱▱（虚线），关闭 ⊘
export type MarkKind = "pass" | "fail" | "none" | "progress" | "full" | "partial" | "blind" | "off";

const BARS: Partial<Record<MarkKind, number>> = { full: 3, partial: 1, blind: 0 };

export function Mark({ kind }: { kind: MarkKind }) {
  const filled = BARS[kind];
  if (filled !== undefined)
    return (
      <span aria-hidden="true" className={`${styles.bar} ${styles[kind]}`}>
        {[0, 1, 2].map((i) => (
          <span key={i} className={i < filled ? styles.on : styles.cell} />
        ))}
      </span>
    );
  return <span aria-hidden="true" className={`${styles.mark} ${styles[kind]}`} />;
}
