import type { ReactNode } from "react";
import type { WorkflowStepNow, WorkflowStepPlan } from "../../shared/workflows";
import { Fold } from "../chat/Fold";
import { Markdown } from "../chat/Markdown";
import { summarizeCall } from "../chat/tool-summary";
import { close } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark, type MarkKind } from "../Mark";
import { Technical } from "../Technical";
import styles from "./Flow.module.css";
import { useNow } from "./useNow";
import { inTenThousands, redoWords, roleName, runsOnLabel, stepName, stepSaid } from "./words";

const CALL_MARK: Record<WorkflowStepNow["calls"][number]["state"], MarkKind> = {
  running: "progress",
  done: "done",
  error: "fail",
  blocked: "off",
};

/** 右边栏：点开的那一步。还没跑时说它要做什么，跑了说做得怎样 */
export function FlowStep({
  step,
  steps,
  onClose,
  onRetry,
}: {
  step: WorkflowStepPlan | WorkflowStepNow;
  steps: readonly WorkflowStepPlan[];
  onClose: () => void;
  /** 这一步没过，现在可以再试 */
  onRetry?: (() => void) | undefined;
}) {
  const at = "status" in step ? step : undefined;
  const now = useNow(at?.status === "running");
  const said = at && stepSaid(at, now);
  const redo = redoWords(step, steps);
  const after = step.needs.map((id) => `「${stepName(steps.find((s) => s.id === id) ?? { id })}」`).join("");
  return (
    <aside className={styles.side} aria-label={`「${stepName(step)}」的情况`}>
      <div className={styles.sideHead}>
        <h3>{stepName(step)}</h3>
        <button type="button" className={styles.iconButton} aria-label="关上" title="关上" onClick={onClose}>
          <Icon glyph={close} decorative />
        </button>
      </div>
      {said && (
        <p className={styles.said}>
          <Mark kind={said.mark} />
          {said.text}
        </p>
      )}
      <dl className={styles.facts}>
        <Fact name="谁来做">{step.kind === "confirm" ? "你" : roleName(step.role ?? "")}</Fact>
        {step.runsOn && <Fact name="模型">{runsOnLabel(step.runsOn)}</Fact>}
        {step.mayWrite && <Fact name="能改工程">能，改之前照常问你</Fact>}
        {after && <Fact name="排在后面">{after}做完才开始</Fact>}
        {at && at.requests > 0 && (
          <Fact name="用了">
            {at.requests} 次请求，{inTenThousands(at.tokens)} 万
          </Fact>
        )}
      </dl>
      {at && <Outcome step={at} onRetry={onRetry} />}
      <section>
        <h4>{step.kind === "confirm" ? "要问你的" : "交代的事"}</h4>
        <p className={styles.prose}>{step.text}</p>
        {step.pass && (
          <p className={styles.hint}>
            要过：
            {step.pass.map((check) => (check === "review" ? "复核没查出问题" : check)).join("、")}。
          </p>
        )}
        {redo && <p className={styles.hint}>{redo}</p>}
      </section>
    </aside>
  );
}

function Fact({ name, children }: { name: string; children: ReactNode }) {
  return (
    <>
      <dt>{name}</dt>
      <dd>{children}</dd>
    </>
  );
}

/** 做出了什么：没过的原因、结果、要照着改的、留下的文件、一步步做过的 */
function Outcome({ step, onRetry }: { step: WorkflowStepNow; onRetry?: (() => void) | undefined }) {
  const { why, detail, result, feedback, calls } = step;
  const files = [...new Set((result?.links ?? []).map(({ uri }) => fileName(uri)))];
  // 没通过时原因就是复核写的结论，结果里是同一份
  const text = result?.text && result.text !== why ? result.text : undefined;
  if (!why && !text && !feedback && files.length === 0 && calls.length === 0 && !onRetry) return null;
  return (
    <>
      {(why || text || files.length > 0 || onRetry) && (
        <section>
          <h4>结果</h4>
          {why && (
            <div className={styles.markdown}>
              <Markdown text={why} />
            </div>
          )}
          <Technical detail={detail} />
          {text && (
            <div className={styles.markdown}>
              <Markdown text={text} />
            </div>
          )}
          {files.length > 0 && <p className={styles.hint}>留下的文件：{files.join("、")}</p>}
          {onRetry && (
            <div className={styles.actions}>
              <button type="button" className={styles.button} onClick={onRetry}>
                再试一次
              </button>
            </div>
          )}
        </section>
      )}
      {feedback && (
        <section>
          <h4>这一次要改的</h4>
          <div className={styles.markdown}>
            <Markdown text={feedback} />
          </div>
        </section>
      )}
      {calls.length > 0 && (
        <section>
          <Fold line={`做过的事，${calls.length} 步`}>
            {() => (
              <ul className={styles.calls}>
                {calls.map((call, n) => (
                  // biome-ignore lint/suspicious/noArrayIndexKey: 只追加，太多时从头去掉；状态都从外面来
                  <li key={n}>
                    <Mark kind={CALL_MARK[call.state]} />
                    {summarizeCall(call)}
                  </li>
                ))}
              </ul>
            )}
          </Fold>
        </section>
      )}
    </>
  );
}

/** 只写名字：完整的路径在窄栏里占好几行 */
function fileName(uri: string): string {
  const last = uri.split(/[?#]/, 1)[0]?.split(/[\\/]/).filter(Boolean).at(-1) ?? uri;
  try {
    return decodeURIComponent(last);
  } catch {
    return last;
  }
}
