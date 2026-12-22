/** 对话和图互相指：图里有哪些位号，现在看着哪几个 */
import { create } from "zustand";

interface Focus {
  refs: ReadonlySet<string>;
  focus: readonly string[];
  /** 每次要求看图加一：右边据此翻到原理图页 */
  asked: number;
  setRefs(refs: ReadonlySet<string>): void;
  /** 看这些器件；传空数组是不看了 */
  show(focus: readonly string[]): void;
}

export const useSheetFocus = create<Focus>()((set) => ({
  refs: new Set(),
  focus: [],
  asked: 0,
  setRefs: (refs) => set((s) => ({ refs, focus: s.focus.filter((r) => refs.has(r)) })),
  show: (focus) => set((s) => ({ focus, asked: s.asked + 1 })),
}));

/** 点一个位号：没在看它就看它，正看着就取消 */
export function toggleRef(ref: string): void {
  const { focus, show } = useSheetFocus.getState();
  show(focus.length === 1 && focus[0] === ref ? [] : [ref]);
}
