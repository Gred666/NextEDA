// 窗口外壳的顶栏（#115）：系统标题栏去掉后，这一条就是标题栏。空白处拖动窗口，里面的控件照常点；
// 右上（或 macOS 左上）留给系统的窗口按钮，让位按 env(titlebar-area-*) 算，不写死在哪一边。
import type { ReactNode } from "react";
import { BrandMark } from "./BrandMark";
import styles from "./TitleBar.module.css";

export function TitleBar({ children }: { children?: ReactNode }) {
  return (
    <header className={styles.bar}>
      <span className={styles.brand}>
        <BrandMark size={20} />
        <span className={styles.wordmark}>
          Next<span className={styles.eda}>EDA</span>
        </span>
      </span>
      {children}
    </header>
  );
}

/** 顶栏里的视图切换：同一层级的几个页面，当前页用下划线加颜色标出（M3 tabs 的 active indicator） */
export function ViewTabs<V extends string>({
  views,
  current,
  onSelect,
}: {
  views: readonly (readonly [V, string])[];
  current: V;
  onSelect: (view: V) => void;
}) {
  return (
    <nav aria-label="视图" className={styles.tabs}>
      {views.map(([key, label]) => (
        <button
          key={key}
          type="button"
          className={styles.tab}
          aria-current={current === key ? "page" : undefined}
          onClick={() => onSelect(key)}
        >
          {label}
        </button>
      ))}
    </nav>
  );
}
