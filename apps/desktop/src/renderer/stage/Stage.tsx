import { type CSSProperties, type KeyboardEvent, useState } from "react";
import type { BoardEvidence, ChatBoard, CheckRun, PartQuery } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import type { ChatState, Figure } from "../chat/chat-state";
import type { PageLink } from "../chat/useAgentChat";
import { Mark } from "../Mark";
import { PageFrame } from "../page/PageFrame";
import { clock } from "../project/ProjectMenu";
import type { ProjectActions } from "../project/useProjectActions";
import { useSheetFocus } from "../sheet/focus";
import { caveatOf } from "../sheet/pointing";
import { SheetCanvas } from "../sheet/SheetCanvas";
import { Bom } from "./Bom";
import { Checks } from "./Checks";
import { current, requirementSummary, worstMark } from "./rows";
import styles from "./Stage.module.css";

const TABS = [
  ["sch", "原理图"],
  ["pcb", "PCB"],
  ["bom", "物料"],
  ["chk", "检查"],
] as const;
/** 桌面端自己的四页，或者插件页面的地址 */
export type Tab = (typeof TABS)[number][0] | `ui://${string}`;

/**
 * 右边的图和结论：原理图、PCB、物料、检查四页，后面跟着插件带的页，下面一行状态。只放真实数据：
 * 现在图只来自决策卡的改前改后渲染图，检查来自宿主记的证据；没有的照实说没有。
 */
export function Stage({
  figure,
  board,
  facts,
  experience,
  onLookup,
  onAuthorize,
  onRedo,
  offline,
  hasProject,
  actions,
  shown,
  pageLink,
  wanted,
}: {
  figure: Figure | null;
  board: ChatBoard | null;
  facts: ChatState["facts"];
  experience: ChatState["experience"];
  onLookup: (query: PartQuery) => void;
  onAuthorize: (pluginId: string) => void;
  /** 让助手把过期的检查重做一遍；助手没空时不给 */
  onRedo?: (() => void) | undefined;
  offline: boolean;
  hasProject: boolean;
  actions: ProjectActions;
  shown: ChatState["shown"];
  pageLink: PageLink;
  /** 用户在项目菜单里点开的插件页面；每点一次是一个新对象 */
  wanted: { uri: string } | null;
}) {
  const pages = (board?.snapshot?.plugins ?? []).flatMap((p) =>
    (p.pages ?? []).map((page) => ({ ...page, uri: page.uri as `ui://${string}`, by: p.name })),
  );
  const tabs: readonly (readonly [Tab, string])[] = [
    ...TABS,
    ...pages.map((page) => [page.uri, page.title] as const),
  ];
  const [chosen, setTab] = useState<Tab>(figure ? "sch" : "chk");
  // 插件停用或卸掉了，它的页就没了
  const tab = tabs.some(([key]) => key === chosen) ? chosen : "chk";
  // 打开过的插件页面留着，翻回来不用重新加载
  const [opened, setOpened] = useState<readonly string[]>([]);
  if (tab.startsWith("ui://") && !opened.includes(tab)) setOpened([...opened, tab]);
  // 助手做出了插件页面画得了的东西，或者用户在菜单里点了一页：翻过去
  const made = shown.latest ? shown.pages[shown.latest] : undefined;
  const [seenMade, setSeenMade] = useState<typeof made>(undefined);
  if (made !== seenMade) {
    setSeenMade(made);
    if (made) setTab(shown.latest as Tab);
  }
  const [seenWanted, setSeenWanted] = useState<typeof wanted>(null);
  if (wanted !== seenWanted) {
    setSeenWanted(wanted);
    if (wanted) setTab(wanted.uri as Tab);
  }
  // 来了一张新图（新的决策卡）就翻到原理图页；渲染中改自己的状态，免得先画一帧旧页
  const [seen, setSeen] = useState(figure?.id);
  if (figure && figure.id !== seen) {
    setSeen(figure.id);
    setTab("sch");
  }
  // 有人点了位号：翻到原理图页
  const turn = useSheetFocus((s) => s.turn);
  const [heard, setHeard] = useState(turn);
  if (turn !== heard) {
    setHeard(turn);
    setTab("sch");
  }
  const evidence = board?.snapshot?.evidence ?? [];
  const runs = facts?.checks ?? [];
  const worst = worstMark(board?.snapshot ?? null, runs);
  // 检查页左边还看得见图
  const beside = tab === "chk" && figure !== null;
  const at = tabs.findIndex(([key]) => key === tab);
  // M3 / ARIA tabs：左右键换页，焦点跟着走
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    const next =
      e.key === "Home"
        ? 0
        : e.key === "End"
          ? tabs.length - 1
          : step === undefined
            ? undefined
            : (at + step + tabs.length) % tabs.length;
    if (next === undefined) return;
    e.preventDefault();
    const key = tabs[next]?.[0];
    if (!key) return;
    setTab(key);
    e.currentTarget.querySelectorAll<HTMLButtonElement>("[role=tab]")[next]?.focus();
  };
  return (
    <section className={styles.stage} aria-label="图和检查结果">
      <div className={styles.top}>
        <div
          className={styles.tabs}
          style={tabColumns(tabs)}
          role="tablist"
          aria-label="图和检查"
          onKeyDown={onKeyDown}
        >
          {tabs.map(([key, name]) => (
            <button
              key={key}
              id={`stage-tab-${key}`}
              type="button"
              role="tab"
              className={styles.tab}
              aria-selected={tab === key}
              aria-controls={`stage-panel-${key}`}
              tabIndex={tab === key ? 0 : -1}
              onClick={() => setTab(key)}
            >
              {name}
              {key === "chk" && worst && <Mark kind={worst} />}
            </button>
          ))}
          {/* 当前页指示条：每格等宽，只平移，换页时用弹簧滑过去 */}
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
        {(figure?.outdated || board?.stale || facts?.stale) && (
          <p className={styles.outdated} role="status">
            <Mark kind="none" />
            助手退出过，这里是退出前的内容，可能不是最新。
          </p>
        )}
      </div>
      <div className={`${styles.body} ${beside ? styles.withList : ""}`}>
        {/* 图一直留着（只是看不见）：翻页不用重新放，第一次放进页面的那一帧也不落在翻页上 */}
        <div
          id="stage-panel-sch"
          className={styles.sheet}
          role="tabpanel"
          aria-labelledby="stage-tab-sch"
          aria-hidden={(tab !== "sch" && !beside) || undefined}
        >
          <Schematic figure={figure} evidence={evidence} active={tab === "sch" || beside} listed={beside} />
        </div>
        {pages
          .filter((page) => opened.includes(page.uri))
          .map((page) => (
            <div
              key={page.uri}
              id={`stage-panel-${page.uri}`}
              className={styles.panel}
              role="tabpanel"
              aria-labelledby={`stage-tab-${page.uri}`}
              hidden={tab !== page.uri}
            >
              <PageFrame
                uri={page.uri}
                title={page.title}
                by={page.by}
                shown={shown.pages[page.uri]}
                link={pageLink}
                offline={offline}
              />
            </div>
          ))}
        {tab !== "sch" && !tab.startsWith("ui://") && (
          <div
            key={tab}
            id={`stage-panel-${tab}`}
            className={styles.panel}
            role="tabpanel"
            aria-labelledby={`stage-tab-${tab}`}
            // biome-ignore lint/a11y/noNoninteractiveTabindex: ARIA tabs：面板里可能只有文字，要能用键盘滚到
            tabIndex={0}
          >
            {tab === "pcb" && <Blank title="还没有 PCB 图" />}
            {tab === "bom" && (
              <Bom
                figure={figure}
                facts={facts}
                experience={experience}
                offline={offline}
                onLookup={onLookup}
                onAuthorize={onAuthorize}
              />
            )}
            {tab === "chk" && <Checks board={board?.snapshot ?? null} runs={runs} onRedo={onRedo} />}
          </div>
        )}
      </div>
      <Foot board={board} runs={runs} />
    </section>
  );
}

/** 每格一样宽：短标题照旧，插件的长标题让整排宽一点，再长就截断 */
function tabColumns(tabs: readonly (readonly [Tab, string])[]) {
  const longest = Math.max(...tabs.map(([, name]) => name.length));
  const width = Math.min(120, Math.max(72, longest * 14 + 24));
  return { "--tab-width": `${width}px`, "--tab-count": tabs.length } as CSSProperties;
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

function Schematic({
  figure,
  evidence,
  active,
  listed,
}: {
  figure: Figure | null;
  evidence: BoardEvidence[];
  active: boolean;
  listed: boolean;
}) {
  // 拒绝或失效了，工程还是改前的样子
  const settled = figure?.state === "declined" || figure?.state === "expired";
  const [chosen, setChosen] = useState<{ key: string; side: "before" | "after" } | null>(null);
  if (!figure)
    return <Blank title="还没有原理图">助手改了原理图、请你决定时，这里显示改前和改后的图。</Blank>;
  const key = `${figure.id}-${figure.state}`;
  const wanted = chosen?.key === key ? chosen.side : settled ? "before" : "after";
  const side = figure[wanted] ? wanted : wanted === "after" ? "before" : "after";
  const name = side === "before" ? "改前" : "改后";
  return (
    <figure className={styles.figure}>
      {figure.before && figure.after && (
        <div className={styles.toggle} inert={!active}>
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
      {figure.before || figure.after ? (
        <div className={styles.canvasSlot}>
          <SheetCanvas
            key={figure.id}
            before={figure.before}
            after={figure.after}
            side={side}
            pending={figure.state === "pending"}
            evidence={evidence}
            active={active}
            listed={listed}
            toggled={Boolean(figure.before && figure.after)}
            caveat={caveatOf(side, figure.state, figure.outdated)}
          />
        </div>
      ) : (
        <Blank title="这张图显示不了" />
      )}
      <figcaption>
        {name}：
        {figure.interrupted ? "助手退出前在问的改动，写没写进去以工程里的为准。" : FIGURE_NOTE[figure.state]}
      </figcaption>
    </figure>
  );
}

function Foot({ board, runs }: { board: ChatBoard | null; runs: CheckRun[] }) {
  const snapshot = board?.snapshot;
  const evidence = current(snapshot?.evidence ?? []);
  const requirements = snapshot?.requirements ?? [];
  const stale = evidence.filter((e) => e.stale).length;
  const summary =
    [
      runs.length > 0 && `跑过 ${runs.length} 项检查`,
      evidence.length > 0 && `${evidence.length} 条检查记录`,
      stale > 0 && `${stale} 条已失效`,
      requirements.length > 0 && `需求 ${requirementSummary(requirements)}`,
    ]
      .filter(Boolean)
      .join(" · ") || "检查：没跑";
  return (
    <p className={styles.foot}>
      <span>{summary}</span>
      {board?.error ? (
        <span className={styles.stale} title={explainProblem(board.error).text}>
          读不到最新状态
        </span>
      ) : (
        snapshot && <span>更新于 {clock(snapshot.at)}</span>
      )}
    </p>
  );
}
