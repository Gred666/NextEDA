/** 流程页现在看着什么。对话里点一步、点「去看看」都经这里翻到那一页 */
import { create } from "zustand";

export type FlowView =
  | { at: "list" }
  /** 一个流程，还没跑：看它要做什么，填好了开始 */
  | { at: "flow"; id: string }
  | { at: "run"; runId: string }
  /** 正在打开上次没跑完的；打开了就翻到 `run` */
  | { at: "resume"; runId: string };

interface FlowFocus {
  view: FlowView;
  /** 正看着哪一步 */
  step: string | null;
  /** 打开过流程页：没有图的时候，右边也要分出来 */
  opened: boolean;
  /** 每次要求翻到流程页加一 */
  turn: number;
  /** 在流程页里换一样看 */
  go(view: FlowView): void;
  pick(step: string | null): void;
  /** 翻到流程页看这个 */
  open(view: FlowView, step?: string): void;
  /** 换了项目 */
  forget(): void;
}

const NOTHING = { view: { at: "list" } as const, step: null, opened: false };

export const useFlowFocus = create<FlowFocus>()((set) => ({
  ...NOTHING,
  turn: 0,
  go: (view) => set({ view, step: null }),
  pick: (step) => set({ step }),
  open: (view, step) => set((s) => ({ view, step: step ?? null, opened: true, turn: s.turn + 1 })),
  forget: () => set(NOTHING),
}));
