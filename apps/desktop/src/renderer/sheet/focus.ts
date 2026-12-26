/** 对话和图互相指：图里有哪些位号，现在看着哪几个 */
import { create } from "zustand";
import type { Pointing } from "./pointing";

export interface DrawnPart {
  ref: string;
  value?: string;
}

interface Focus {
  refs: ReadonlySet<string>;
  focus: readonly string[];
  /** 每次要求看图加一：镜头据此滑过去 */
  asked: number;
  /** 要求看图并且要翻到原理图页时加一 */
  turn: number;
  /** 图上现在显示的那一面有哪些器件（物料页的底子） */
  drawn: readonly DrawnPart[];
  /** 正看着的器件里图上画着的那几个，发话时带给助手 */
  pointing: Pointing | null;
  setPointing(pointing: Pointing | null): void;
  setRefs(refs: ReadonlySet<string>): void;
  setDrawn(drawn: readonly DrawnPart[]): void;
  /** 看这些器件；传空数组是不看了。`stay` 是当前页本来就看得见图（检查页），不翻页 */
  show(focus: readonly string[], stay?: boolean): void;
}

export const useSheetFocus = create<Focus>()((set) => ({
  refs: new Set(),
  focus: [],
  asked: 0,
  turn: 0,
  drawn: [],
  pointing: null,
  setPointing: (pointing) => set({ pointing }),
  setRefs: (refs) => set((s) => ({ refs, focus: s.focus.filter((r) => refs.has(r)) })),
  setDrawn: (drawn) => set({ drawn }),
  show: (focus, stay) => set((s) => ({ focus, asked: s.asked + 1, turn: stay ? s.turn : s.turn + 1 })),
}));

/** 点一个位号：没在看它就看它，正看着就取消 */
export function toggleRef(ref: string): void {
  const { focus, show } = useSheetFocus.getState();
  show(focus.length === 1 && focus[0] === ref ? [] : [ref]);
}
