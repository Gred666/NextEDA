/** 对话和图互相指：图里有哪些位号，现在看着哪几个。原理图和板子各说各的，用的人看合在一起的 */
import { create } from "zustand";
import type { Pointing } from "./pointing";

export interface DrawnPart {
  ref: string;
  value?: string;
}

/** 画着器件的地方：原理图，板子（PCB 页和外观页是同一批器件） */
export type Place = "sheet" | "board";
const NONE: ReadonlySet<string> = new Set();

interface Focus {
  /** 每个地方画着哪些位号，`refs` 是合在一起的 */
  on: Record<Place, ReadonlySet<string>>;
  refs: ReadonlySet<string>;
  focus: readonly string[];
  /** 每次要求看图加一：镜头据此滑过去 */
  asked: number;
  /** 要求看图并且当前页可能看不见时加一：翻到画着它的那一页 */
  turn: number;
  /** 图上现在显示的那一面有哪些器件（物料页的底子） */
  drawn: readonly DrawnPart[];
  /** 正看着的器件里图上画着的那几个，发话时带给助手。两处都有时用原理图的：它知道引脚接到哪 */
  pointing: Pointing | null;
  pointed: Record<Place, Pointing | null>;
  setPointing(place: Place, pointing: Pointing | null): void;
  setRefs(place: Place, refs: ReadonlySet<string>): void;
  setDrawn(drawn: readonly DrawnPart[]): void;
  /** 看这些器件；传空数组是不看了。`stay` 是当前页本来就看得见图（检查页），不翻页 */
  show(focus: readonly string[], stay?: boolean): void;
}

export const useSheetFocus = create<Focus>()((set) => ({
  on: { sheet: NONE, board: NONE },
  refs: NONE,
  focus: [],
  asked: 0,
  turn: 0,
  drawn: [],
  pointing: null,
  pointed: { sheet: null, board: null },
  setPointing: (place, pointing) =>
    set((s) => {
      const pointed = { ...s.pointed, [place]: pointing };
      return { pointed, pointing: pointed.sheet ?? pointed.board };
    }),
  setRefs: (place, mine) =>
    set((s) => {
      const on = { ...s.on, [place]: mine };
      const refs = new Set([...on.sheet, ...on.board]);
      return { on, refs, focus: s.focus.filter((r) => refs.has(r)) };
    }),
  setDrawn: (drawn) => set({ drawn }),
  show: (focus, stay) => set((s) => ({ focus, asked: s.asked + 1, turn: stay ? s.turn : s.turn + 1 })),
}));

/** 点一个位号：没在看它就看它，正看着就取消 */
export function toggleRef(ref: string): void {
  const { focus, show } = useSheetFocus.getState();
  show(focus.length === 1 && focus[0] === ref ? [] : [ref]);
}
