// 窗口外壳的顶栏（#115）：系统标题栏去掉后，这一条就是标题栏。空白处拖动窗口，里面的控件照常点；
// 右上（或 macOS 左上）留给系统的窗口按钮，让位按 env(titlebar-area-*) 算，不写死在哪一边。
import type { ReactNode } from "react";
import { BrandMark } from "./BrandMark";
import styles from "./TitleBar.module.css";

export function TitleBar({
  home,
  onHome,
  children,
}: {
  /** 现在就在首页 */
  home: boolean;
  onHome: () => void;
  children?: ReactNode;
}) {
  return (
    <header className={styles.bar}>
      <button
        type="button"
        className={styles.brand}
        aria-label="NextEDA 首页"
        aria-current={home ? "page" : undefined}
        title="我的板子"
        onClick={onHome}
      >
        <BrandMark size={20} />
        <span className={styles.wordmark}>NextEDA</span>
      </button>
      {children}
    </header>
  );
}
