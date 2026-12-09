import styles from "./Mark.module.css";

// 状态的形状标记，和文字一起用（颜色 + 形状 + 文字三重区分，docs/交互原型.md「信息架构」）：
// 通过 ●、失败 ▲、未完成 ○（虚线）；别的形状等用到时照图例再加
export type MarkKind = "pass" | "fail" | "none";

export function Mark({ kind }: { kind: MarkKind }) {
  return <span aria-hidden="true" className={`${styles.mark} ${styles[kind]}`} />;
}
