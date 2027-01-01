import { useId, useState } from "react";
import type { WorkflowAction, WorkflowRunNow, WorkflowStepNow } from "../../shared/workflows";
import chat from "../chat/Chat.module.css";
import { Mark } from "../Mark";
import styles from "./Flow.module.css";
import { StopAsk } from "./StopAsk";
import { canSendBack, redoWords, stepName, stepSaid } from "./words";

/** 流程停下来问你的那一步：和决定卡一样固定在输入框上方。问的是流程里写的原话，下面是前面几步的结果 */
export function FlowAsk({
  step,
  run,
  chatting,
  notBefore,
  act,
  onAnswered,
}: {
  step: WorkflowStepNow;
  run: WorkflowRunNow;
  /** 助手正在做事：这时答了也接不下去 */
  chatting: boolean;
  /** 上一张卡刚答完：这个时刻之前点的不算，连点两下不能把这一张也点掉 */
  notBefore: number;
  act: (action: WorkflowAction) => void;
  onAnswered: () => void;
}) {
  const [note, setNote] = useState("");
  const [stopping, setStopping] = useState(false);
  const title = useId();
  const back = canSendBack(step, run);
  const before = step.needs.flatMap((id) => run.steps.find((s) => s.id === id) ?? []);
  const answer = (choice: "approve" | "redo" | "cancel") => {
    if (performance.now() < notBefore) return;
    onAnswered();
    act({
      do: "answer",
      step: step.id,
      asked: step.runs,
      choice,
      note: choice === "cancel" ? "" : note.trim(),
    });
  };
  return (
    <section className={chat.decision} aria-labelledby={title}>
      <div className={chat.decisionScroll}>
        <h2 id={title} className={chat.decisionTitle}>
          {step.label ?? step.text}
        </h2>
        {step.label && <p className={styles.question}>{step.text}</p>}
        <ul className={styles.before}>
          {before.map((done) => {
            const said = stepSaid(done);
            return (
              <li key={done.id}>
                <Mark kind={said.mark} />
                <span>
                  {stepName(done)}：{said.text}
                </span>
              </li>
            );
          })}
        </ul>
        {back && (
          <label className={styles.field}>
            <span>要退回的话，写一句改什么</span>
            <textarea rows={2} value={note} onChange={(e) => setNote(e.target.value)} />
          </label>
        )}
        {step.redo && (
          <p className={chat.decisionSource}>
            {back ? redoWords(step, run.steps) : `已经退回过 ${step.redo.times} 次，不能再退回了。`}
          </p>
        )}
        {chatting && <p className={chat.decisionSource}>助手正在做事，等它停下再决定。</p>}
      </div>
      <div className={chat.decisionActions}>
        <button type="button" className={styles.quiet} onClick={() => setStopping(true)}>
          不跑了
        </button>
        {back && (
          <button type="button" className={chat.outlined} disabled={chatting} onClick={() => answer("redo")}>
            退回修改
          </button>
        )}
        <button type="button" className={chat.solid} disabled={chatting} onClick={() => answer("approve")}>
          同意，往下走
        </button>
      </div>
      {stopping && (
        <StopAsk
          onAnswer={(stop) => {
            setStopping(false);
            if (stop) answer("cancel");
          }}
        />
      )}
    </section>
  );
}
