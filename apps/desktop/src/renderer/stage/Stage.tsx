import { type KeyboardEvent, useState } from "react";
import type { BoardEvidence, ChatBoard } from "../../shared/agent-protocol";
import { evidenceMark, sourceLabel, staleReason } from "../board/labels";
import type { Figure } from "../chat/chat-state";
import { imageSrc } from "../chat/DecisionCard";
import { Mark } from "../Mark";
import { clock } from "../project/ProjectMenu";
import type { ProjectActions } from "../project/useProjectActions";
import styles from "./Stage.module.css";

const TABS = [
  ["sch", "原理图"],
  ["pcb", "PCB"],
  ["bom", "物料"],
  ["chk", "检查"],
] as const;
type Tab = (typeof TABS)[number][0];

/**
 * 右边的图和结论：原理图、PCB、物料、检查四页，下面一行状态。只放真实数据：
 * 现在图只来自决策卡的改前改后渲染图，检查来自宿主记的证据；没有的照实说没有。
 */
export function Stage({
  figure,
  board,
  hasProject,
  actions,
}: {
  figure: Figure | null;
  board: ChatBoard | null;
  hasProject: boolean;
  actions: ProjectActions;
}) {
  const [tab, setTab] = useState<Tab>(figure ? "sch" : "chk");
  // 来了一张新图（新的决策卡）就翻到原理图页；渲染中改自己的状态，免得先画一帧旧页
  const [seen, setSeen] = useState(figure?.id);
  if (figure && figure.id !== seen) {
    setSeen(figure.id);
    setTab("sch");
  }
  const evidence = board?.snapshot?.evidence ?? [];
  const worst = evidence.some((e) => !e.stale && e.verdict === "fail")
    ? "fail"
    : evidence.some((e) => e.stale)
      ? "none"
      : null;
  const at = TABS.findIndex(([key]) => key === tab);
  // M3 / ARIA tabs：左右键换页，焦点跟着走
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    const next =
      e.key === "Home"
        ? 0
        : e.key === "End"
          ? TABS.length - 1
          : step === undefined
            ? undefined
            : (at + step + TABS.length) % TABS.length;
    if (next === undefined) return;
    e.preventDefault();
    const key = TABS[next]?.[0];
    if (!key) return;
    setTab(key);
    e.currentTarget.querySelector<HTMLButtonElement>(`#stage-tab-${key}`)?.focus();
  };
  return (
    <section className={styles.stage} aria-label="图和检查结果">
      <div className={styles.top}>
        <div className={styles.tabs} role="tablist" aria-label="图和检查" onKeyDown={onKeyDown}>
          {TABS.map(([key, name]) => (
            <button
              key={key}
              id={`stage-tab-${key}`}
              type="button"
              role="tab"
              className={styles.tab}
              aria-selected={tab === key}
              aria-controls="stage-panel"
              tabIndex={tab === key ? 0 : -1}
              onClick={() => setTab(key)}
            >
              {name}
              {key === "chk" && worst && <Mark kind={worst} />}
            </button>
          ))}
          {/* 当前页指示条：四格等宽，只平移，换页时用弹簧滑过去 */}
          <span className={styles.indicator} style={{ transform: `translateX(${at * 100}%)` }} />
        </div>
        {hasProject && (
          <div className={styles.tools}>
            <button type="button" className={styles.quiet} onClick={() => actions.setOpenInEda(true)}>
              在嘉立创打开
            </button>
            <button
              type="button"
              className={styles.quiet}
              disabled={actions.exportBusy}
              onClick={actions.exportBundle}
            >
              导出交付包
            </button>
          </div>
        )}
      </div>
      <div
        key={tab}
        id="stage-panel"
        className={styles.panel}
        role="tabpanel"
        aria-labelledby={`stage-tab-${tab}`}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: ARIA tabs：面板里可能只有图和文字，要能用键盘滚到
        tabIndex={0}
      >
        {tab === "sch" && <Schematic figure={figure} />}
        {tab === "pcb" && <Blank title="还没有 PCB 图" />}
        {tab === "bom" && <Blank title="还没有物料表" />}
        {tab === "chk" && <Checks evidence={evidence} />}
      </div>
      <Foot board={board} />
    </section>
  );
}

function Blank({ title, children }: { title: string; children?: string }) {
  return (
    <div className={styles.blank}>
      <h2>{title}</h2>
      {children && <p>{children}</p>}
    </div>
  );
}

const FIGURE_NOTE: Record<Figure["state"], string> = {
  pending: "这处改动在等你决定，还没写进工程。",
  approved: "你同意了这处改动。",
  declined: "你拒绝了这处改动，工程没有改。",
  expired: "这张决策卡已失效，改动没有写进工程。",
};

function Schematic({ figure }: { figure: Figure | null }) {
  // 拒绝或失效了，工程还是改前的样子
  const settled = figure?.state === "declined" || figure?.state === "expired";
  const [chosen, setChosen] = useState<{ key: string; side: "before" | "after" } | null>(null);
  if (!figure)
    return <Blank title="还没有原理图">助手改了原理图、请你决定时，这里显示改前和改后的图。</Blank>;
  const key = `${figure.id}-${figure.state}`;
  const wanted = chosen?.key === key ? chosen.side : settled ? "before" : "after";
  const side = figure[wanted] ? wanted : wanted === "after" ? "before" : "after";
  const image = figure[side];
  const src = image ? imageSrc(image) : undefined;
  const name = side === "before" ? "改前" : "改后";
  return (
    <figure className={styles.figure}>
      {figure.before && figure.after && (
        <div className={styles.toggle}>
          {(["before", "after"] as const).map((s) => (
            <button
              key={s}
              type="button"
              aria-pressed={side === s}
              onClick={() => setChosen({ key, side: s })}
            >
              {s === "before" ? "改前" : "改后"}
            </button>
          ))}
        </div>
      )}
      {src ? (
        <img className={styles.image} src={src} alt={`原理图（${name}）`} />
      ) : (
        <Blank title="这张图显示不了" />
      )}
      <figcaption>
        {name}：{FIGURE_NOTE[figure.state]}
      </figcaption>
    </figure>
  );
}

function Checks({ evidence }: { evidence: BoardEvidence[] }) {
  if (evidence.length === 0) return <Blank title="还没有跑过检查">还没有记录证据。</Blank>;
  return (
    <ul className={styles.checks}>
      {evidence.map((e) => (
        <li key={e.id}>
          <Mark kind={evidenceMark(e)} />
          <div>
            <p className={styles.subject}>{e.subject}</p>
            <p className={styles.meta}>{sourceLabel(e.source)}</p>
            {e.stale && (
              <p className={styles.stale}>
                已失效：{e.staleReasons.map(staleReason).join("；") || "绑定的文件变了"}
              </p>
            )}
          </div>
        </li>
      ))}
    </ul>
  );
}

function Foot({ board }: { board: ChatBoard | null }) {
  const snapshot = board?.snapshot;
  const evidence = snapshot?.evidence ?? [];
  const stale = evidence.filter((e) => e.stale).length;
  const summary =
    evidence.length === 0
      ? "检查：没跑"
      : `${evidence.length} 条检查记录${stale > 0 ? ` · ${stale} 条已失效` : ""}`;
  return (
    <p className={styles.foot}>
      <span>{summary}</span>
      {board?.error ? (
        <span className={styles.stale} title={board.error}>
          读不到最新状态
        </span>
      ) : (
        snapshot && <span>更新于 {clock(snapshot.at)}</span>
      )}
    </p>
  );
}
