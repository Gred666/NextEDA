import { type FormEvent, useEffect, useRef, useState } from "react";
import type { ModelsReport } from "../../shared/agent-protocol";
import { modelLabel, PROVIDER_LABELS } from "../../shared/settings";
import type {
  WorkflowAction,
  WorkflowLimitsView,
  WorkflowListed,
  WorkflowStepPlan,
  WorkflowsState,
} from "../../shared/workflows";
import { Mark } from "../Mark";
import styles from "./Flow.module.css";
import { Failed, FlowBar } from "./Flows";
import { FlowWork } from "./FlowWork";
import { useFlowFocus } from "./focus";
import { inTenThousands, problemWords, stepName, whoDoes, withLabels } from "./words";

/** 停一会儿再核对：每打一个字都核对一遍没有用 */
const CHECK_AFTER_MS = 400;

/** 一个还没跑的流程：左边是它要做的，右边先看过（跟着项目来的）、再填好、开始 */
export function FlowSetup({
  flow,
  state,
  models,
  act,
  onAgree,
}: {
  flow: WorkflowListed;
  state: WorkflowsState;
  models: ModelsReport | null;
  act: (action: WorkflowAction) => void;
  /** 同意以后不用再填，直接接着 */
  onAgree?: () => void;
}) {
  // 同意的是哪一份；开始时带上，文件后来又变了就会再问
  const [agreed, setAgreed] = useState<string>();
  const checked = state.checked?.of === flow.id ? state.checked : undefined;
  // 列出来以后文件又变了，核对时会说要再看一遍
  const approval = checked?.approval ?? flow.approval;
  const unseen = approval !== undefined && approval !== agreed;
  const steps = (checked?.steps ?? flow.steps).map((step) => ({
    ...step,
    text: withLabels(step.text, flow.inputs),
  }));
  const broken = flow.problems.filter((problem) => problem.blocking);
  return (
    <div className={styles.page}>
      <FlowBar
        name={flow.name}
        said={
          broken.length > 0
            ? "写错了，跑不了"
            : !unseen
              ? "还没开始"
              : onAgree
                ? "和你开始时看过的不一样了"
                : "跟着项目来的，你还没看过"
        }
      />
      <div className={styles.notes}>
        <Failed state={state} />
      </div>
      <FlowWork steps={steps}>
        {broken.length > 0 ? (
          <aside className={styles.side} aria-label="哪里写错了">
            <h3>改好才能跑</h3>
            {broken.map((problem) => (
              <p key={`${problem.line}${problem.message}`} className={styles.problem}>
                <Mark kind="fail" />
                <span>{problemWords(problem, steps)}</span>
              </p>
            ))}
            <p className={styles.hint}>{flow.file}</p>
          </aside>
        ) : unseen ? (
          <Consent
            steps={steps}
            limits={checked?.limits ?? flow.limits}
            busy={state.busy === true}
            why={
              onAgree
                ? "要用的角色改过，或者运行记录被动过，和你开始时看过的不一样了。再看一遍，同意了才能接着跑。"
                : "这个流程跟着项目来，不是你写的。看清它要做什么，同意了才能跑。"
            }
            onAgree={() => {
              setAgreed(approval);
              onAgree?.();
            }}
          />
        ) : (
          <StartForm flow={flow} state={state} models={models} act={act} digest={agreed} />
        )}
      </FlowWork>
    </div>
  );
}

const limitWords = ({ steps, tokens, cost }: WorkflowLimitsView) =>
  `最多 ${steps} 次请求、${inTenThousands(tokens)} 万用量${cost === undefined ? "" : `、${cost} 美元`}。`;

/** 跟着项目来的流程是别人写的：看清每一步要做什么，同意了才能跑 */
function Consent({
  steps,
  limits,
  busy,
  why,
  onAgree,
}: {
  steps: readonly WorkflowStepPlan[];
  limits: WorkflowLimitsView;
  busy: boolean;
  why: string;
  onAgree: () => void;
}) {
  const go = useFlowFocus((s) => s.go);
  return (
    <aside className={styles.side} aria-label="先看过再跑">
      <h3>先看过再跑</h3>
      <p className={styles.prose}>{why}</p>
      <ol className={styles.plan}>
        {steps.map((step) => (
          <li key={step.id}>
            {stepName(step)}
            {step.mayWrite && "，能改工程"}
            <small>{step.kind === "confirm" ? `停下来问你：${step.text}` : whoDoes(step)}</small>
            {step.kind === "role" && <small>{step.text}</small>}
          </li>
        ))}
      </ol>
      <p className={styles.prose}>{limitWords(limits)}改工程前照常问你。</p>
      <p className={styles.hint}>以后它的内容变了，会再让你看一遍。</p>
      <div className={styles.actions}>
        <button type="button" className={styles.solid} disabled={busy} onClick={onAgree}>
          同意
        </button>
        <button type="button" className={styles.button} onClick={() => go({ at: "list" })}>
          先不跑
        </button>
      </div>
    </aside>
  );
}

function StartForm({
  flow,
  state,
  models,
  act,
  digest,
}: {
  flow: WorkflowListed;
  state: WorkflowsState;
  models: ModelsReport | null;
  act: (action: WorkflowAction) => void;
  digest: string | undefined;
}) {
  const { id, inputs, limits } = flow;
  const [filled, setFilled] = useState(() =>
    Object.fromEntries(inputs.map((input) => [input.name, input.default ?? ""])),
  );
  const ready = inputs.every((input) => !input.required || filled[input.name]?.trim());
  // 填齐了就照着核对一遍：每一步实际用哪个模型、有没有跑不了的地方。刚打开时不用等
  const given = JSON.stringify(filled);
  const first = useRef(true);
  useEffect(() => {
    if (!ready) return;
    const timer = setTimeout(
      () => act({ do: "check", id, inputs: JSON.parse(given) }),
      first.current ? 0 : CHECK_AFTER_MS,
    );
    first.current = false;
    return () => clearTimeout(timer);
  }, [act, id, given, ready]);

  const problems = ready && state.checked?.of === id ? state.checked.problems : [];
  const start = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const wanted = new FormData(e.currentTarget);
    const changed = readLimits(wanted, limits);
    act({
      do: "start",
      id,
      inputs: filled,
      ...(Object.keys(changed).length > 0 ? { limits: changed } : {}),
      ...(digest ? { digest } : {}),
    });
  };
  return (
    <aside className={styles.side} aria-label="开始前填好">
      <form onSubmit={start}>
        {inputs.length > 0 && <h3>开始前填好</h3>}
        {inputs.map((input) => {
          const props = {
            id: `flow-input-${input.name}`,
            value: filled[input.name] ?? "",
            required: input.required,
            onChange: (e: { target: { value: string } }) =>
              setFilled({ ...filled, [input.name]: e.target.value }),
          };
          return (
            <label key={input.name} htmlFor={props.id} className={styles.field}>
              <span>{input.label ?? input.name}</span>
              {input.model && models ? (
                <ModelSelect {...props} usual={input.default} models={models} />
              ) : (
                <input {...props} />
              )}
            </label>
          );
        })}
        {problems.map((problem) => (
          <p key={`${problem.step}${problem.message}`} className={styles.problem}>
            <Mark kind={problem.blocking ? "fail" : "none"} />
            <span>{problemWords(problem, flow.steps)}</span>
          </p>
        ))}
        <h3>最多花多少</h3>
        <LimitFields limits={limits} />
        <p className={styles.hint}>
          {limits.cost === undefined &&
            "没有限费用：现在只有 OpenRouter 的模型有公开单价，别家只能限次数和用量。"}
          到了上限会停下来问你。
        </p>
        <div className={styles.actions}>
          <button
            type="submit"
            className={styles.solid}
            disabled={state.busy || problems.some((problem) => problem.blocking)}
          >
            {state.busy ? "正在核对" : "开始跑"}
          </button>
        </div>
      </form>
    </aside>
  );
}

/** 一次最多请求这么多次，和运行时的上限一样 */
export const MAX_REQUESTS = 500;

/** 上限的几个格子；`only` 是只要填哪几个 */
export function LimitFields({
  limits,
  only = ["steps", "tokens", "cost"],
}: {
  limits: WorkflowLimitsView;
  only?: readonly (keyof WorkflowLimitsView)[];
}) {
  return (
    <div className={styles.limits}>
      {only.includes("steps") && (
        <label className={styles.field}>
          <span>请求次数</span>
          <input name="steps" type="number" required min={1} max={MAX_REQUESTS} defaultValue={limits.steps} />
        </label>
      )}
      {only.includes("tokens") && (
        <label className={styles.field}>
          <span>用量（万）</span>
          <input
            name="tokens"
            type="number"
            required
            min={0.1}
            step="any"
            defaultValue={inTenThousands(limits.tokens)}
          />
        </label>
      )}
      {only.includes("cost") && limits.cost !== undefined && (
        <label className={styles.field}>
          <span>费用（美元）</span>
          <input name="cost" type="number" required min={0.01} step="any" defaultValue={limits.cost} />
        </label>
      )}
    </div>
  );
}

/** 格子里填的上限；和原来一样的不带 */
export function readLimits(form: FormData, limits: WorkflowLimitsView): Partial<WorkflowLimitsView> {
  const number = (name: string) => (form.has(name) ? Number(form.get(name)) : undefined);
  const [steps, tens, cost] = [number("steps"), number("tokens"), number("cost")];
  return {
    ...(steps !== undefined && steps !== limits.steps ? { steps } : {}),
    // 格子里按万写、只留一位小数：没动过的别当成改过
    ...(tens !== undefined && String(tens) !== inTenThousands(limits.tokens)
      ? { tokens: Math.round(tens * 10_000) }
      : {}),
    ...(cost !== undefined && cost !== limits.cost ? { cost } : {}),
  };
}

function ModelSelect({
  value,
  usual,
  models,
  ...rest
}: {
  value: string;
  /** 流程里写的那个，排在最前 */
  usual: string | undefined;
  models: ModelsReport;
  id: string;
  required: boolean;
  onChange: (e: { target: { value: string } }) => void;
}) {
  const own = {
    inherit: `和主程一样（${modelLabel(models.lead.id)}）`,
    reviewer: models.reviewer ? `设置里的复核模型（${modelLabel(models.reviewer.id)}）` : "设置里的复核模型",
  };
  const listed = new Set(models.providers.flatMap((p) => p.models.map((m) => `${p.provider}/${m.id}`)));
  // 流程里写的可能没配密钥，不在清单里：照样列出来，核对时会说缺什么
  const extra = [...new Set([usual, value])].filter(
    (spec): spec is string => !!spec && !(spec in own) && !listed.has(spec),
  );
  return (
    <select value={value} {...rest}>
      {extra.map((spec) => (
        <option key={spec} value={spec}>
          {modelLabel(spec.replace(/#.*$/, "").slice(spec.indexOf("/") + 1))}（流程里写的）
        </option>
      ))}
      {Object.entries(own).map(([spec, label]) => (
        <option key={spec} value={spec}>
          {label}
        </option>
      ))}
      {models.providers
        .filter((p) => p.models.length > 0)
        .map(({ provider, models: all }) => (
          <optgroup
            key={provider}
            label={
              provider in PROVIDER_LABELS
                ? PROVIDER_LABELS[provider as keyof typeof PROVIDER_LABELS]
                : provider
            }
          >
            {all.map((model) => (
              <option key={model.id} value={`${provider}/${model.id}`}>
                {model.name ?? modelLabel(model.id)}
              </option>
            ))}
          </optgroup>
        ))}
    </select>
  );
}
