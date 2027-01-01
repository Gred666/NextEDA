import type { WorkflowRunNow } from "../../shared/workflows";
import chat from "../chat/Chat.module.css";
import { Mark } from "../Mark";
import styles from "./Flow.module.css";
import { useFlowFocus } from "./focus";
import { useNow } from "./useNow";
import { shownRun, stepName, stepSaid } from "./words";

/**
 * 对话里的一次流程：每步一行，点了到流程页看那一步。状态一直在变，不让读屏跟着念；
 * 跑到哪了由流程页顶上那一句报。
 */
export function FlowTrail({ run, cut }: { run: WorkflowRunNow; cut?: true | undefined }) {
  const open = useFlowFocus((s) => s.open);
  const now = useNow(run.status === "running" && !cut);
  const { steps, ...said } = shownRun({ run, cut });
  const at = { at: "run", runId: run.runId } as const;
  return (
    <section className={styles.trail} aria-live="off" aria-label={`流程「${run.name}」`}>
      <p>流程「{run.name}」</p>
      <ul>
        {steps.map((step) => {
          const { mark, text } = stepSaid(step, now);
          return (
            <li key={step.id}>
              <button type="button" onClick={() => open(at, step.id)}>
                <Mark kind={mark} />
                <span>{stepName(step)}</span>
                <small>{text}</small>
              </button>
            </li>
          );
        })}
      </ul>
      <p className={chat.line}>
        <Mark kind={said.mark} />
        {said.text}
      </p>
    </section>
  );
}
