import { type ReactNode, useRef } from "react";
import type { WorkflowStepNow, WorkflowStepPlan } from "../../shared/workflows";
import styles from "./Flow.module.css";
import { FlowGraph } from "./FlowGraph";
import { FlowStep } from "./FlowStep";
import { useFlowFocus } from "./focus";

/** 左边是图，右边一栏：点开了哪一步就说哪一步，没点开时是 `children` */
export function FlowWork({
  steps,
  retry,
  children,
}: {
  steps: readonly (WorkflowStepPlan | WorkflowStepNow)[];
  /** 这一步现在能不能再试 */
  retry?: (step: string) => (() => void) | undefined;
  children?: ReactNode;
}) {
  const { step: picked, pick } = useFlowFocus();
  const work = useRef<HTMLDivElement>(null);
  const step = steps.find(({ id }) => id === picked);
  const close = () => {
    if (!step) return;
    pick(null);
    // 「关上」跟着这一栏消失：焦点回到图上这一步
    work.current?.querySelector<HTMLElement>(`[data-step="${CSS.escape(step.id)}"]`)?.focus();
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 只接里面按钮冒上来的 Esc
    <div ref={work} className={styles.work} onKeyDown={(e) => e.key === "Escape" && close()}>
      <FlowGraph steps={steps} picked={picked} onPick={pick} />
      {step && <FlowStep step={step} steps={steps} onClose={close} onRetry={retry?.(step.id)} />}
      {/* 看某一步的时候只是收起来：填了一半的留着 */}
      {children && (
        <div hidden={step !== undefined} className={styles.sideSlot}>
          {children}
        </div>
      )}
    </div>
  );
}
