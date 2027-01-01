import { type FormEvent, useState } from "react";
import {
  isOver,
  MAX_REQUESTS,
  type WorkflowAction,
  type WorkflowRunNow,
  type WorkflowsState,
} from "../../shared/workflows";
import { Mark } from "../Mark";
import styles from "./Flow.module.css";
import { LimitFields, readLimits } from "./FlowSetup";
import { Failed, FlowBar, type ShownRun } from "./Flows";
import { FlowWork } from "./FlowWork";
import { StopAsk } from "./StopAsk";
import { shownRun, stuckSteps, usedWords } from "./words";

/** 跑着的、停着的或跑完的一次。不是助手手上那一次时只能看，要接着跑先打开它 */
export function FlowRun({
  run,
  cut,
  state,
  act,
  onReopen,
}: ShownRun & {
  state: WorkflowsState;
  act: (action: WorkflowAction) => void;
  onReopen: () => void;
}) {
  const [stopping, setStopping] = useState(false);
  const { runId } = run;
  const { steps, ...said } = shownRun({ run, cut });
  const mine = state.run?.runId === runId;
  const busy = mine && state.busy === true;
  const over = isOver(run);
  const stuck = stuckSteps(run);
  const idle = mine && !busy && run.status === "paused";
  // 还没跑过就停下的没有原因，照样能接着跑
  const paused = idle ? run.paused : undefined;
  const canGoOn =
    idle &&
    (paused?.reason === "host"
      ? stuck.length === 0
      : !["confirm", "budget", "failed", "not_passed"].includes(paused?.reason ?? ""));
  const retry = (id: string) => act({ do: "retry", step: id });
  return (
    <div className={styles.page}>
      <FlowBar
        name={run.name}
        said={
          <span role="status" className={styles.said}>
            <Mark kind={said.mark} />
            {said.text}
          </span>
        }
      >
        <span className={styles.used}>{usedWords(run).join("，")}</span>
        {/* 同一个按钮换个字：按完焦点还在它上面 */}
        {(busy || canGoOn) && (
          <button
            type="button"
            className={busy ? styles.button : styles.solid}
            onClick={() => act({ do: busy ? "pause" : "continue" })}
          >
            {busy ? "停一下" : "接着跑"}
          </button>
        )}
        {!mine && state.unfinished.some((other) => other.runId === runId) && (
          <button type="button" className={styles.button} disabled={state.busy} onClick={onReopen}>
            接着看
          </button>
        )}
        {mine && !over && (
          <button type="button" className={styles.quiet} onClick={() => setStopping(true)}>
            不跑了
          </button>
        )}
      </FlowBar>
      <div className={styles.notes}>
        <Failed state={state} />
        {mine && run.changed && <Changed {...run.changed} />}
        {paused && paused.reason === "budget" && <Raise run={run} act={act} />}
        {paused && ["failed", "not_passed", "host"].includes(paused.reason) && (
          <div className={styles.note}>
            <Mark kind={said.mark} />
            <p>{paused.message}</p>
            {stuck[0] && (
              <button type="button" className={styles.solid} onClick={() => retry(stuck[0]?.id ?? "")}>
                再试一次
              </button>
            )}
          </div>
        )}
      </div>
      <FlowWork
        steps={steps}
        retry={(id) => (paused && stuck.some((step) => step.id === id) ? () => retry(id) : undefined)}
      />
      {stopping && (
        <StopAsk
          onAnswer={(stop) => {
            setStopping(false);
            if (stop) act({ do: "cancel" });
          }}
        />
      )}
    </div>
  );
}

/** 接着跑的那一次：流程或角色后来改过，说清楚照的是哪一份 */
function Changed({ workflow, roles }: NonNullable<WorkflowRunNow["changed"]>) {
  if (!workflow && roles.length === 0) return null;
  const what = [workflow && "流程文件", roles.length > 0 && `角色 ${roles.join("、")}`].filter(Boolean);
  return (
    <div className={styles.note}>
      <Mark kind="none" />
      <p>
        {what.join("和")}后来改过。
        {workflow && "这一次仍照开始时的流程跑，改过的下次开始才用。"}
        {roles.length > 0 && "角色照现在的。"}
      </p>
    </div>
  );
}

/** 到上限了：填个更大的接着跑。只问到了的那几项 */
function Raise({ run, act }: { run: WorkflowRunNow; act: (action: WorkflowAction) => void }) {
  const { limits, spent, paused } = run;
  const reached = (
    [
      ["steps", spent.requests, limits.steps],
      ["tokens", spent.tokens, limits.tokens],
      ["cost", spent.cost ?? 0, limits.cost ?? Number.POSITIVE_INFINITY],
    ] as const
  ).flatMap(([name, used, most]) => (used >= most ? [name] : []));
  // 最后那一次请求可能超出去很多：从已经用掉的往上加，不然加完马上又停
  const past = {
    steps: Math.max(limits.steps, spent.requests),
    tokens: Math.max(limits.tokens, spent.tokens),
    ...(limits.cost === undefined ? {} : { cost: Math.max(limits.cost, spent.cost ?? 0) }),
  };
  const more = (n: number) => Math.ceil(n * 1.5);
  const next = {
    steps: Math.min(MAX_REQUESTS, more(past.steps)),
    tokens: more(past.tokens),
    ...(past.cost === undefined ? {} : { cost: more(past.cost) }),
  };
  const full = reached.includes("steps") && limits.steps >= MAX_REQUESTS;
  const raise = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    act({ do: "raise", limits: readLimits(new FormData(e.currentTarget), limits) });
  };
  return (
    <form className={styles.note} onSubmit={raise}>
      <Mark kind="none" />
      <p>
        {paused?.message}
        {full && `一次流程最多请求 ${MAX_REQUESTS} 次，不能再加了。`}
      </p>
      {/* 有的模型没有单价，费用管不住：加多少都一样，只说原因 */}
      {!full && reached.length > 0 && (
        <>
          <LimitFields limits={next} only={reached} over={past} />
          <button type="submit" className={styles.solid}>
            加到这么多，接着跑
          </button>
        </>
      )}
    </form>
  );
}
