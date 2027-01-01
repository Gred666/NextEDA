import { type CSSProperties, type KeyboardEvent, useState } from "react";
import type { BoardDrawing, BoardEvidence, ChatBoard } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import type { ChatState, Figure } from "../chat/chat-state";
import type { PageLink } from "../chat/useAgentChat";
import { Mark } from "../Mark";
import { PageFrame } from "../page/PageFrame";
import { LookPage, PcbPage, useBoard } from "../pcb/BoardPages";
import { clock } from "../project/ProjectMenu";
import { openLabel, type ProjectActions } from "../project/useProjectActions";
import { type Place, useSheetFocus } from "../sheet/focus";
import { caveatOf } from "../sheet/pointing";
import { SheetCanvas } from "../sheet/SheetCanvas";
import { Bom } from "./Bom";
import { Checks } from "./Checks";
import { current, requirementSummary, worstMark } from "./rows";
import styles from "./Stage.module.css";

const TABS = [
  ["sch", "原理图"],
  ["pcb", "PCB"],
  ["look", "外观"],
  ["bom", "物料"],
  ["chk", "检查"],
] as const;
const BOARD_PAGES = { pcb: PcbPage, look: LookPage };
/** 桌面端自己的五页，或者插件页面的地址 */
export type Tab = (typeof TABS)[number][0] | `ui://${string}`;

/**
 * 右边的图和结论：原理图、PCB、外观、物料、检查五页，后面跟着插件带的页，下面一行状态。只放真实数据：
 * 原理图来自决策卡的改前改后渲染图，板子来自画生产文件的插件，检查来自宿主记的证据；没有的照实说没有。
 */
export function Stage({
  figure,
  board,
  parts,
  drawing,
  onRedo,
  onDraw,
  offline,
  hasProject,
  actions,
  shown,
  pageLink,
  wanted,
  onAuthorize,
}: {
  figure: Figure | null;
  board: ChatBoard | null;
  parts: ChatState["parts"];
  drawing: BoardDrawing | null;
  /** 让助手把过期的检查重做一遍；助手没空时不给 */
  onRedo?: (() => void) | undefined;
  /** 让助手把现在的板子画出来；助手没空、没打开项目时不给 */
  onDraw?: (() => void) | undefined;
  offline: boolean;
  hasProject: boolean;
  actions: ProjectActions;
  shown: ChatState["shown"];
  pageLink: PageLink;
  /** 用户在项目菜单里点开的插件页面；每点一次是一个新对象 */
  wanted: { uri: string } | null;
  onAuthorize: (pluginId: string) => void;
}) {
  const open = openLabel(board?.snapshot?.plugins);
  const pages = (board?.snapshot?.plugins ?? []).flatMap((p) =>
    (p.pages ?? []).map((page) => ({ ...page, uri: page.uri as `ui://${string}`, by: p.name, plugin: p })),
  );
  const tabs: readonly (readonly [Tab, string])[] = [
    ...TABS,
    ...pages.map((page) => [page.uri, page.title] as const),
  ];
  // 上次留下的原理图和板子都在：看更靠后的板子
  const drawingFirst = Boolean(figure?.kept && drawing);
  // 画板子的插件可能只画了成品两面
  const boardTab = drawing?.pcb ? "pcb" : "look";
  const [chosen, setTab] = useState<Tab>(figure && !drawingFirst ? "sch" : drawing ? boardTab : "chk");
  // 插件停用或卸掉了，它的页就没了
  const tab = tabs.some(([key]) => key === chosen) ? chosen : "chk";
  // 打开过的插件页面和板子留着，翻回来不用重新加载，镜头也还在原处
  const [opened, setOpened] = useState<readonly string[]>([]);
  const lasting = (key: Tab) => key in BOARD_PAGES || key.startsWith("ui://");
  if (lasting(tab) && !opened.includes(tab)) setOpened([...opened, tab]);
  const pictures = useBoard(drawing, parts);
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
    if (!drawingFirst) setTab("sch");
  }
  // 助手画好了板子：翻到 PCB 页。有改动在等用户决定时不翻走，正看着外观就留在外观
  const [drawn, setDrawn] = useState(drawing);
  if (drawing !== drawn) {
    setDrawn(drawing);
    const fresh = drawing && !sameBoard(drawing, drawn);
    if (fresh && figure?.state !== "pending" && !(tab in BOARD_PAGES)) setTab(boardTab);
  }
  // 有人点了位号：正开着的板子上有就不翻，没有就翻到画着它的那一页，先找原理图
  const turn = useSheetFocus((s) => s.turn);
  const [heard, setHeard] = useState(turn);
  if (turn !== heard) {
    setHeard(turn);
    const { focus, on } = useSheetFocus.getState();
    const has = (place: Place) => focus.some((ref) => on[place].has(ref));
    if (!has("board")) setTab("sch");
    else if (!(tab in BOARD_PAGES)) setTab(has("sheet") ? "sch" : boardTab);
  }
  const evidence = board?.snapshot?.evidence ?? [];
  const worst = worstMark(board?.snapshot ?? null);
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
            {open && (
              <button type="button" className={styles.quiet} onClick={() => actions.setPicking(true)}>
                {open}
              </button>
            )}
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
        {(figure?.outdated || board?.stale || parts?.stale) && (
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
                // 授权过了，重新打开：没授权时问过的都没有结果
                key={String(page.plugin.authorized)}
                onAuthorize={page.plugin.authorized === false ? () => onAuthorize(page.plugin.id) : undefined}
                uri={page.uri}
                title={page.title}
                by={page.by}
                shown={shown.pages[page.uri]}
                link={pageLink}
                offline={offline}
              />
            </div>
          ))}
        {(["pcb", "look"] as const)
          .filter((key) => opened.includes(key))
          .map((key) => {
            const Page = BOARD_PAGES[key];
            return (
              <div
                key={key}
                id={`stage-panel-${key}`}
                className={styles.panel}
                role="tabpanel"
                aria-labelledby={`stage-tab-${key}`}
                hidden={tab !== key}
              >
                <Page board={pictures} evidence={evidence} active={tab === key} onDraw={onDraw} />
              </div>
            );
          })}
        {tab !== "sch" && !lasting(tab) && (
          <div
            key={tab}
            id={`stage-panel-${tab}`}
            className={styles.panel}
            role="tabpanel"
            aria-labelledby={`stage-tab-${tab}`}
            // biome-ignore lint/a11y/noNoninteractiveTabindex: ARIA tabs：面板里可能只有文字，要能用键盘滚到
            tabIndex={0}
          >
            {tab === "bom" && <Bom figure={figure} parts={parts} evidence={evidence} />}
            {tab === "chk" && <Checks board={board?.snapshot ?? null} onRedo={onRedo} />}
          </div>
        )}
      </div>
      <Foot board={board} />
    </section>
  );
}

/** 只是「旧没旧」变了，图还是那一张 */
const sameBoard = (a: BoardDrawing, b: BoardDrawing | null) =>
  a.pcb === b?.pcb && a.top === b?.top && a.bottom === b?.bottom;

/** 每格一样宽：短标题照旧，插件的长标题让整排宽一点，再长就截断 */
function tabColumns(tabs: readonly (readonly [Tab, string])[]) {
  // 汉字一个 14 px，字母数字约 9 px
  const wide = (name: string) => [...name].reduce((sum, c) => sum + (c > "\u007f" ? 14 : 9), 0);
  const longest = Math.max(...tabs.map(([, name]) => wide(name)));
  const width = Math.min(120, Math.max(72, longest + 24));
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
            kept={figure.kept}
            evidence={evidence}
            active={active}
            listed={listed}
            toggled={Boolean(figure.before && figure.after)}
            caveat={caveatOf(side, figure.state, figure.outdated ?? figure.edited)}
          />
        </div>
      ) : (
        <Blank title="这张图显示不了" />
      )}
      <figcaption>
        {figure.kept ? "上次写进工程的原理图。" : `${name}：`}
        {figure.interrupted
          ? "助手退出前在问的改动，写没写进去以工程里的为准。"
          : !figure.kept && FIGURE_NOTE[figure.state]}
        {figure.edited && "之后工程又改过，这是改之前的样子。"}
      </figcaption>
    </figure>
  );
}

function Foot({ board }: { board: ChatBoard | null }) {
  const snapshot = board?.snapshot;
  const evidence = current(snapshot?.evidence ?? []);
  const requirements = snapshot?.requirements ?? [];
  const stale = evidence.filter((e) => e.stale).length;
  const summary =
    [
      evidence.length > 0 && `${evidence.length} 条检查记录`,
      stale > 0 && `${stale} 条已失效`,
      requirements.length > 0 && `需求 ${requirementSummary(requirements)}`,
    ]
      .filter(Boolean)
      .join(" · ") || "还没有检查结论";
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
