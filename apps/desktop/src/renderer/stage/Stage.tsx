import { type ReactNode, useState } from "react";
import type { BoardEvidence, ChatBoard, PartQuery } from "../../shared/agent-protocol";
import type { ChatState, Figure } from "../chat/chat-state";
import { Mark } from "../Mark";
import { SheetCanvas } from "../sheet/SheetCanvas";
import { Bom } from "./Bom";
import { Checks } from "./Checks";
import styles from "./Stage.module.css";
import { TitleBlock } from "./TitleBlock";
import type { StageTab } from "./useStageTab";

/**
 * 铺满右边的图和结论，页签在标题栏里。只放真实数据：现在图只来自决策卡的改前改后渲染图，
 * 检查来自宿主记的证据；没有的照实说没有。
 */
export function Stage({
  tab,
  onPick,
  onAsk,
  onRun,
  canRun,
  figure,
  board,
  facts,
  experience,
  onLookup,
  offline,
  hasProject,
}: {
  tab: StageTab;
  onPick: (tab: StageTab) => void;
  /** 空页上的那个动作：把一句话放进输入框，发不发由人定 */
  onAsk: (text: string) => void;
  /** 页面上的动作按钮：点了就把这句话发给团队 */
  onRun: (text: string) => void;
  /** 现在能不能发（助手没就绪、正在干活时不能） */
  canRun: boolean;
  figure: Figure | null;
  board: ChatBoard | null;
  facts: ChatState["facts"];
  experience: ChatState["experience"];
  onLookup: (query: PartQuery) => void;
  offline: boolean;
  hasProject: boolean;
}) {
  const evidence = board?.snapshot?.evidence ?? [];
  const runs = facts?.checks ?? [];
  // 检查页左边还看得见图
  const beside = tab === "chk" && figure !== null;
  const drawing = tab === "sch" || tab === "pcb" || tab === "look";
  return (
    <section className={styles.stage} aria-label="图和检查结果">
      {(figure?.outdated || board?.stale || facts?.stale) && (
        <p className={styles.outdated} role="status">
          <Mark kind="warn" />
          助手退出过，这里是退出前的内容，可能不是最新。
        </p>
      )}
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
        {tab !== "sch" && (
          <div
            key={tab}
            id={`stage-panel-${tab}`}
            className={styles.panel}
            role="tabpanel"
            aria-labelledby={`stage-tab-${tab}`}
            // biome-ignore lint/a11y/noNoninteractiveTabindex: ARIA tabs：面板里可能只有文字，要能用键盘滚到
            tabIndex={0}
          >
            {tab === "pcb" && (
              <Blank title="还没有 PCB 图">
                <button
                  type="button"
                  className={styles.ask}
                  onClick={() => onAsk("帮我把这块板的 PCB 画出来。")}
                >
                  让团队画 PCB
                </button>
              </Blank>
            )}
            {tab === "look" && (
              <Blank title="还看不到做出来的样子">
                <button
                  type="button"
                  className={styles.ask}
                  onClick={() => onAsk("帮我出这块板的生产文件。")}
                >
                  先出生产文件
                </button>
              </Blank>
            )}
            {tab === "bom" && (
              <Bom
                figure={figure}
                facts={facts}
                experience={experience}
                offline={offline}
                onLookup={onLookup}
                onRead={canRun ? () => onRun("读一次原理图。") : undefined}
              />
            )}
            {tab === "chk" && (
              <Checks
                evidence={evidence}
                runs={runs}
                onRunAll={canRun ? () => onRun("把能做的检查都跑一遍。") : undefined}
              />
            )}
          </div>
        )}
      </div>
      {drawing && <TitleBlock board={board} runs={runs} hasProject={hasProject} onPick={onPick} />}
    </section>
  );
}

function Blank({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className={styles.blank}>
      <h2>{title}</h2>
      {children}
    </div>
  );
}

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
    return (
      <Blank title="还没有原理图">
        <p>助手改了原理图、请你决定时，这里显示改前和改后的图。</p>
      </Blank>
    );
  const key = `${figure.id}-${figure.state}`;
  const wanted = chosen?.key === key ? chosen.side : settled ? "before" : "after";
  const side = figure[wanted] ? wanted : wanted === "after" ? "before" : "after";
  // 决定完，图回到平常的样子：改前改后只在等你拿主意时给
  const comparing = figure.state === "pending" && Boolean(figure.before && figure.after);
  return (
    <figure className={styles.figure}>
      {comparing && (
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
            toggled={comparing}
          />
        </div>
      ) : (
        <Blank title="这张图显示不了" />
      )}
      {figure.interrupted && <figcaption>助手退出前在问的改动，写没写进去以工程里的为准。</figcaption>}
    </figure>
  );
}
