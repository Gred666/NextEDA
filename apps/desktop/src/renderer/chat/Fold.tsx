import { type ReactNode, useState } from "react";
import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import styles from "./Chat.module.css";

/**
 * 一行字，点开看里面的。用原生 `<details>`（WAI-ARIA 的 disclosure 模式）：键盘、读屏都是现成的。
 * 里面的打开过才画：一场对话能有几千步，收着也全画，页面要占两个多 GB 内存。
 */
export function Fold({ line, children }: { line: ReactNode; children: () => ReactNode }) {
  const [opened, setOpened] = useState(false);
  return (
    <details className={styles.tool} onToggle={(e) => e.currentTarget.open && setOpened(true)}>
      <summary className={`${styles.line} ${styles.toolHead}`}>
        <FoldArrow />
        {line}
      </summary>
      {opened && children()}
    </details>
  );
}

export const FoldArrow = () => (
  <span className={styles.chevron}>
    <Icon glyph={chevronRight} size={20} decorative />
  </span>
);
