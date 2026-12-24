// 窗口外壳的顶栏（#115）：系统标题栏去掉后，这一条就是标题栏。空白处拖动窗口，里面的控件照常点；
// 右上（或 macOS 左上）留给系统的窗口按钮，让位按 env(titlebar-area-*) 算，不写死在哪一边。
import type { ReactNode } from "react";
import { BrandMark } from "./BrandMark";
import styles from "./TitleBar.module.css";

export function TitleBar({
  children,
  center,
  onHome,
}: {
  children?: ReactNode;
  /** 图那一块上方正中的东西（几页的页签） */
  center?: ReactNode;
  /** 干活时只留标志，点它回首页；首页上是整个字标 */
  onHome?: (() => void) | undefined;
}) {
  return (
    <header className={styles.bar}>
      {onHome ? (
        <button type="button" className={styles.home} aria-label="回首页" title="回首页" onClick={onHome}>
          <BrandMark size={22} />
        </button>
      ) : (
        <span className={styles.brand}>
          <BrandMark size={20} />
          <span className={styles.wordmark}>NextEDA</span>
        </span>
      )}
      {children}
      {center && <div className={styles.center}>{center}</div>}
    </header>
  );
}
