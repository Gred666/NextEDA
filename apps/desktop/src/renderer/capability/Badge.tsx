// 顶栏小标记（#101）：EDA 名称、版本和「已核 n / 用到 m」，点开进能力页。
import { Mark } from "../Mark";
import styles from "./Badge.module.css";
import { CapabilityMark } from "./CapabilityMark";
import { badge } from "./derive";
import type { CapabilityView } from "./model";

export function CapabilityBadge({ view, onOpen }: { view: CapabilityView; onOpen: () => void }) {
  const { mark, text } = badge(view);
  return (
    <button type="button" className={styles.badge} onClick={onOpen} title="打开 EDA 能力页">
      {mark.family === "capability" ? <CapabilityMark shape={mark.shape} /> : <Mark kind={mark.mark} />}
      {text}
    </button>
  );
}
