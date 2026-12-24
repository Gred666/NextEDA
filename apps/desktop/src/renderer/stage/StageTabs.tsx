import type { KeyboardEvent } from "react";
import type { EvidenceMark } from "../board/labels";
import { Mark } from "../Mark";
import styles from "./Stage.module.css";
import { STAGE_TABS, type StageTab } from "./useStageTab";

/** 标题栏中间的几页。`worst` 跟在「检查」后面：有问题或结果旧了时看得见 */
export function StageTabs({
  tab,
  worst,
  onPick,
}: {
  tab: StageTab;
  worst: EvidenceMark | null;
  onPick: (tab: StageTab) => void;
}) {
  const at = STAGE_TABS.findIndex(([key]) => key === tab);
  // M3 / ARIA tabs：左右键换页，焦点跟着走
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    const next =
      e.key === "Home"
        ? 0
        : e.key === "End"
          ? STAGE_TABS.length - 1
          : step === undefined
            ? undefined
            : (at + step + STAGE_TABS.length) % STAGE_TABS.length;
    const key = next === undefined ? undefined : STAGE_TABS[next]?.[0];
    if (!key) return;
    e.preventDefault();
    onPick(key);
    e.currentTarget.querySelector<HTMLButtonElement>(`#stage-tab-${key}`)?.focus();
  };
  return (
    <div className={styles.tabs} role="tablist" aria-label="图和检查" onKeyDown={onKeyDown}>
      {STAGE_TABS.map(([key, name]) => (
        <button
          key={key}
          id={`stage-tab-${key}`}
          type="button"
          role="tab"
          className={styles.tab}
          aria-selected={tab === key}
          aria-controls={`stage-panel-${key}`}
          tabIndex={tab === key ? 0 : -1}
          onClick={() => onPick(key)}
        >
          {name}
          {key === "chk" && worst && <Mark kind={worst} />}
        </button>
      ))}
      {/* 当前页指示条：几格等宽，只平移，换页时用弹簧滑过去 */}
      <span className={styles.indicator} style={{ transform: `translateX(${at * 100}%)` }} />
    </div>
  );
}
