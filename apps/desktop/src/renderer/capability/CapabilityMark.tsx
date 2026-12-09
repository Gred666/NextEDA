import styles from "./CapabilityMark.module.css";
import type { CapabilityShape } from "./derive";

// 能力状态的形状（#101）：方块，和核验四态的圆、三角区分开。
// 只有「本机已核」是实线实心；声明（点线）、在场（虚线）都画虚线；探过没过是虚线加斜杠；适配器没声明只有一条短横。
// 不用绿色，也不用 ●：能力已核不等于设计通过。
export function CapabilityMark({ shape }: { shape: CapabilityShape }) {
  return <span aria-hidden="true" className={`${styles.mark} ${styles[shape]}`} />;
}
