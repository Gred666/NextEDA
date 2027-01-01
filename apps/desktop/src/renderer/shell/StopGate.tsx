import { useEffect, useRef, useState } from "react";
import type { ProjectView } from "../../shared/project";
import type { WorkflowAction } from "../../shared/workflows";
import type { ChatState } from "../chat/chat-state";
import { Mark } from "../Mark";
import styles from "../project/Project.module.css";

// 换项目、改信任、保存设置都要换掉助手进程，在跑的一轮会跟着没了。这些动作都先过这里（design/设计.md 7.1.20）

export type Leaving = "switch" | "close" | "trust" | "readonly" | "settings";

/** 现在换掉助手进程会丢什么 */
export interface Stake {
  /** 有一轮在跑；不在跑时是有一张不属于任何一轮的卡在等回答 */
  turn: boolean;
  /** 这一轮已经调过工具：这时用户那句话才存进了对话（停在第一次回复之前，运行时会把它撤回去） */
  stepped: boolean;
  /** 对话落盘：只有信任了、又连得上的项目才写 */
  saved: boolean;
  /** 有流程在跑；停在哪一步记在运行记录里，和对话存不存没有关系 */
  flow: boolean;
}

/** 停下最多等这么久；等不到也照做，换进程本来就会把它停掉 */
export const STOP_WAIT_MS = 5000;

export function atStake(state: ChatState, project: ProjectView): Stake | null {
  const turns = state.items.filter((i) => i.kind === "agent");
  const asking = turns.some((i) => i.parts.some((p) => p.type === "decision" && p.state === "pending"));
  const flow = state.workflows?.busy === true;
  if (state.activeTurnId === null && !asking && !flow) return null;
  const current = turns.find((i) => i.id === state.activeTurnId);
  return {
    turn: state.activeTurnId !== null,
    stepped: current?.parts.some((p) => p.type === "tool") ?? false,
    saved:
      project.dir !== null &&
      project.trusted &&
      !(state.worker.phase === "ready" && state.worker.host.state === "failed"),
    flow,
  };
}

const WORDS: Record<Leaving, { title: string; keep: string; go: string }> = {
  switch: { title: "换项目", keep: "先不换", go: "停下并换项目" },
  close: { title: "关闭这个项目", keep: "先不关", go: "停下并关闭" },
  trust: { title: "信任这个项目", keep: "先不信任", go: "停下并信任" },
  readonly: { title: "改为只读", keep: "先不改", go: "停下并改为只读" },
  settings: { title: "保存设置", keep: "先不改", go: "停下并保存" },
};

/** 只有对话里真留得下的，才说「继续」接得上 */
function afterwards(leaving: Leaving, { turn, stepped, saved }: Stake): string {
  if (!saved) return "这段对话没有保存，停下后就丢了。";
  if (!turn) return "";
  if (leaving === "readonly")
    return stepped
      ? "只读时助手读不到这段对话；重新信任这个项目后，说「继续」可以接着做。"
      : "只读时助手读不到这段对话，刚说的话也要重新说。";
  if (!stepped) return "刚说的这句话还没存进对话，要重新说。";
  return leaving === "settings" ? "保存后说「继续」可以接着做。" : "以后打开这个项目，说「继续」可以接着做。";
}

export function stopWords(leaving: Leaving, stake: Stake) {
  const { title, keep, go } = WORDS[leaving];
  if (stake.flow) {
    const back =
      leaving === "settings" || leaving === "trust"
        ? "然后在「流程」里接着跑。"
        : "以后打开这个项目，在「流程」里接着跑。";
    return {
      title: `停下流程，${title}吗？`,
      body: `做完的步骤留着，正在做的那一步以后要重做。${back}`,
      keep,
      go,
    };
  }
  const now = !stake.turn
    ? "有一件事还在等你决定，停下的话它就作废了。"
    : stake.stepped
      ? "已经做完的步骤保留，没做完的不会再做。"
      : "正在写的回答会停在这里。";
  return { title: `停下正在做的事，${title}吗？`, body: now + afterwards(leaving, stake), keep, go };
}

/** `ask` 在没有东西会丢时立刻放行；否则弹框问，同意就先按停止、等这一轮结束再放行 */
export function useStopGate(
  chat: { state: ChatState; cancel: () => void; flow: (action: WorkflowAction) => void },
  project: ProjectView,
) {
  const [asked, setAsked] = useState<{ leaving: Leaving; answer: (go: boolean) => void } | null>(null);
  const pending = useRef<((go: boolean) => void) | null>(null);
  const stake = atStake(chat.state, project);
  // 框开着时这一轮自己做完了：用户可能还在读，字不动
  const last = useRef(stake);
  if (stake) last.current = stake;

  useEffect(
    () => () => {
      pending.current?.(false);
    },
    [],
  );

  const ask = (leaving: Leaving) => {
    // 已有确认框在等回答时不再顶掉它，也不允许趁这一轮刚结束绕过未关的框
    if (pending.current) return Promise.resolve(false);
    if (!stake) return Promise.resolve(true);
    return new Promise<boolean>((resolve) => {
      const answer = (go: boolean) => {
        if (pending.current !== answer) return;
        pending.current = null;
        setAsked(null);
        resolve(go);
      };
      pending.current = answer;
      setAsked({ leaving, answer });
    });
  };

  const dialog = asked && last.current && (
    <StopDialog
      words={stopWords(asked.leaving, last.current)}
      running={chat.state.activeTurnId !== null || chat.state.workflows?.busy === true}
      onStop={() => (chat.state.workflows?.busy ? chat.flow({ do: "pause" }) : chat.cancel())}
      onAnswer={asked.answer}
    />
  );
  return { ask, dialog };
}

function StopDialog({
  words,
  running,
  onStop,
  onAnswer,
}: {
  words: ReturnType<typeof stopWords>;
  running: boolean;
  onStop: () => void;
  onAnswer: (go: boolean) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [stopping, setStopping] = useState(false);
  const stoppingRef = useRef(false);
  const settled = useRef(false);
  const answer = useRef(onAnswer);
  answer.current = onAnswer;

  useEffect(() => {
    const el = dialog.current;
    if (el && !el.open) el.showModal();
  }, []);

  // 自己关掉再回话：对话框还在页面上时 close()，焦点才回得到原处；settled 挡住原生 close 事件和超时竞态重复回话
  const finish = useRef((go: boolean) => {
    if (settled.current) return;
    settled.current = true;
    dialog.current?.close();
    answer.current(go);
  }).current;

  useEffect(() => {
    if (!stopping) return;
    const timer = setTimeout(() => finish(true), STOP_WAIT_MS);
    return () => clearTimeout(timer);
  }, [stopping, finish]);
  useEffect(() => {
    if (stopping && !running) finish(true);
  }, [stopping, running, finish]);

  return (
    <dialog
      ref={dialog}
      className={styles.dialog}
      aria-labelledby="stop-title"
      aria-describedby="stop-body"
      // 停止已经发出去了，这时按 Esc 收不回来
      onCancel={(e) => stoppingRef.current && e.preventDefault()}
      onClose={() => !stoppingRef.current && finish(false)}
    >
      <form
        className={styles.dialogForm}
        onSubmit={(e) => {
          e.preventDefault();
          if (stoppingRef.current || settled.current) return;
          if (!running) return finish(true);
          stoppingRef.current = true;
          onStop();
          setStopping(true);
        }}
      >
        <h2 id="stop-title" className={styles.dialogTitle}>
          {words.title}
        </h2>
        <p id="stop-body" className={styles.dialogBody}>
          {words.body}
        </p>
        {stopping && (
          <p className={styles.exportLine} role="status">
            <Mark kind="progress" />
            正在停下…
          </p>
        )}
        <div className={styles.actions}>
          <button type="button" className={styles.text} disabled={stopping} onClick={() => finish(false)}>
            {words.keep}
          </button>
          <button type="submit" className={styles.solid} disabled={stopping}>
            {words.go}
          </button>
        </div>
      </form>
    </dialog>
  );
}
