import { type ReactNode, useEffect, useMemo, useState } from "react";
import type { BoardDrawing, BoardEvidence, PartFact } from "../../shared/agent-protocol";
import { useSheetFocus } from "../sheet/focus";
import { painted } from "../sheet/svg-box";
import stage from "../stage/Stage.module.css";
import { BoardCanvas } from "./BoardCanvas";
import { buildPicture, type Picture } from "./picture";

const VIEWS = ["pcb", "top", "bottom"] as const;
type Pictures = Record<(typeof VIEWS)[number], Picture | null>;

/** 画好的板子，两页共用。图一到就净化好：对话里的位号马上能点，翻到这页不用等 */
export interface Board {
  drawing: BoardDrawing | null;
  /** 净化完之前是 null */
  pictures: Pictures | null;
  values: ReadonlyMap<string, string>;
}

const NOWHERE: ReadonlySet<string> = new Set();

export function useBoard(
  drawing: BoardDrawing | null,
  parts: { list: Readonly<Record<string, PartFact>>; edited?: true } | null,
): Board {
  const { pcb, top, bottom } = drawing ?? {};
  const [pictures, setPictures] = useState<Pictures | null>(null);
  useEffect(() => {
    let live = true;
    void (async () => {
      const made: Pictures = { pcb: null, top: null, bottom: null };
      for (const view of VIEWS) {
        // 一张几十毫秒：中间让界面画一帧
        await painted();
        if (!live) return;
        made[view] = buildPicture({ pcb, top, bottom }[view]);
      }
      setPictures(pcb || top || bottom ? made : null);
    })();
    return () => {
      live = false;
    };
  }, [pcb, top, bottom]);

  const refs = useMemo(
    () => (pictures ? new Set(VIEWS.flatMap((view) => [...(pictures[view]?.refs ?? [])])) : NOWHERE),
    [pictures],
  );
  useEffect(() => {
    useSheetFocus.getState().setRefs("board", refs);
    return () => useSheetFocus.getState().setRefs("board", NOWHERE);
  }, [refs]);

  const values = useMemo(
    () =>
      new Map(
        Object.entries(parts?.list ?? {}).flatMap(([ref, part]) => {
          const value = part.value ?? part.model;
          return value && !parts?.edited ? [[ref, value] as const] : [];
        }),
      ),
    [parts],
  );

  // 正看着的器件告诉输入框。板子的图上没有引脚接到哪，只说位号和值
  const focus = useSheetFocus((s) => s.focus);
  const edited = drawing?.edited ?? false;
  useEffect(() => {
    const on = focus.filter((ref) => refs.has(ref));
    useSheetFocus.getState().setPointing(
      "board",
      on.length === 0
        ? null
        : {
            parts: on.map((ref) => {
              const value = values.get(ref);
              return { ref, ...(value ? { value } : {}), pins: [] };
            }),
            caveat: edited ? "PCB 图是工程改动之前画的" : undefined,
          },
    );
    return () => useSheetFocus.getState().setPointing("board", null);
  }, [focus, refs, values, edited]);

  return { drawing, pictures, values };
}

interface PageProps {
  board: Board;
  evidence: readonly BoardEvidence[];
  active: boolean;
  /** 让助手把现在的板子画出来；助手没空或没开项目时不给 */
  onDraw?: (() => void) | undefined;
}

/** PCB 页：布好线的板子，图层可以开关 */
export function PcbPage(props: PageProps) {
  const { board, evidence, active } = props;
  return (
    <Page
      {...props}
      view="pcb"
      empty="还没有 PCB 图"
      about="助手导出生产文件、画出板子以后，这里能一层一层看走线。"
    >
      {(picture) => (
        <BoardCanvas
          picture={picture}
          name="PCB"
          active={active}
          toggled={false}
          values={board.values}
          evidence={evidence}
        />
      )}
    </Page>
  );
}

const SIDES = { top: "正面", bottom: "背面" } as const;

/** 外观页：做出来是什么样，正反两面 */
export function LookPage(props: PageProps) {
  const { board, evidence, active } = props;
  const [chosen, setSide] = useState<keyof typeof SIDES>("top");
  const sides = (["top", "bottom"] as const).filter((side) => board.pictures?.[side]);
  const side = sides.includes(chosen) ? chosen : (sides[0] ?? "top");
  const both = sides.length === 2;
  return (
    <Page
      {...props}
      view={side}
      empty="还没有外观图"
      about="助手导出生产文件、画出板子以后，这里能看做出来的正反两面。"
      note={board.drawing?.maskColorChosen ? undefined : "阻焊颜色还没选，先按默认的颜色画。"}
    >
      {(picture) => (
        <>
          {both && (
            <div className={stage.toggle}>
              {sides.map((s) => (
                <button key={s} type="button" aria-pressed={side === s} onClick={() => setSide(s)}>
                  {SIDES[s]}
                </button>
              ))}
            </div>
          )}
          <BoardCanvas
            key={side}
            picture={picture}
            name={`板子${SIDES[side]}`}
            active={active}
            toggled={both}
            plain
            values={board.values}
            evidence={evidence}
          />
        </>
      )}
    </Page>
  );
}

function Page({
  board,
  view,
  empty,
  about,
  note,
  onDraw,
  children,
}: PageProps & {
  view: keyof Pictures;
  empty: string;
  about: string;
  note?: string | undefined;
  children: (picture: Picture) => ReactNode;
}) {
  const { drawing, pictures } = board;
  if (!drawing?.[view])
    return (
      <div className={stage.blank}>
        <h2>{empty}</h2>
        <p>{about}</p>
        {onDraw && (
          <button type="button" className={stage.recheckAction} onClick={onDraw}>
            让助手画出来
          </button>
        )}
      </div>
    );
  const picture = pictures?.[view];
  if (!picture)
    return (
      <div className={stage.blank} role="status">
        {pictures ? <h2>这张图显示不了</h2> : <p>正在准备图</p>}
      </div>
    );
  return (
    <figure className={stage.figure}>
      <div className={stage.canvasSlot}>{children(picture)}</div>
      {(drawing.edited || note) && (
        <figcaption>
          {drawing.edited ? "画完以后工程又改过，这是改之前的样子。" : note}
          {drawing.edited && onDraw && (
            <button type="button" className={stage.textToggle} onClick={onDraw}>
              重新画
            </button>
          )}
        </figcaption>
      )}
    </figure>
  );
}
