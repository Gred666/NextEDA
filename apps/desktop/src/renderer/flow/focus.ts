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
  /**
   * 正在看的那个流程填到哪了：同意的是哪一份、改过哪几项。放在这里是因为照着提示去设置里填密钥会换掉助手进程，
   * 页面跟着重读一遍，填过的不能没了
   */
  draft: { agreed?: string; edits: Record<string, string> };
  /** 打开过流程页：没有图的时候，右边也要分出来 */
  opened: boolean;
  /** 每次要求翻到流程页加一 */
  turn: number;
  /** 在流程页里换一样看 */
  go(view: FlowView): void;
  pick(step: string | null): void;
  keep(draft: Partial<FlowFocus["draft"]>): void;
  /** 翻到流程页看这个 */
  open(view: FlowView, step?: string): void;
  /** 换了项目 */
  forget(): void;
}

const EMPTY = { edits: {} };
const NOTHING = { view: { at: "list" } as const, step: null, draft: EMPTY, opened: false };

export const useFlowFocus = create<FlowFocus>()((set) => ({
  ...NOTHING,
  turn: 0,
  go: (view) => set({ view, step: null, draft: EMPTY }),
  pick: (step) => set({ step }),
  keep: (draft) => set((s) => ({ draft: { ...s.draft, ...draft } })),
  open: (view, step) =>
    set((s) => ({ view, step: step ?? null, draft: EMPTY, opened: true, turn: s.turn + 1 })),
  forget: () => set(NOTHING),
}));
