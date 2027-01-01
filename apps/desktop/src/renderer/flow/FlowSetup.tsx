import { type FormEvent, useEffect, useRef } from "react";
import type { ModelsReport } from "../../shared/agent-protocol";
import { modelLabel, PROVIDER_LABELS } from "../../shared/settings";
import {
  MAX_REQUESTS,
  type WorkflowAction,
  type WorkflowLimitsView,
  type WorkflowListed,
  type WorkflowStepPlan,
  type WorkflowsState,
} from "../../shared/workflows";
import { Mark } from "../Mark";
import styles from "./Flow.module.css";
import { Failed, FlowBar } from "./Flows";
import { FlowWork } from "./FlowWork";
import { useFlowFocus } from "./focus";
import { inTenThousands, passNames, problemWords, stepName, whoDoes, withLabels } from "./words";

/** 停一会儿再核对：每打一个字都核对一遍没有用 */
const CHECK_AFTER_MS = 400;

/** 为什么要先看一遍：顶上说一句，边栏里说全 */
const ASK = {
  first: ["跟着项目来的，你还没看过", "这个流程跟着项目来，不是你写的。看清它要做什么，同意了才能跑。"],
  changed: ["你看过以后又变了", "你看过以后，它的内容又变了。再看一遍，同意了才能跑。"],
  resumed: [
    "和你开始时看过的不一样了",
    "要用的角色改过，或者运行记录被动过，和你开始时看过的不一样了。再看一遍，同意了才能接着跑。",
  ],
} as const;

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
  const { draft, keep } = useFlowFocus();
  // 同意的是哪一份；开始时带上，文件后来又变了就会再问
  const { agreed } = draft;
  const { approval } = flow;
  const unseen = approval !== undefined && approval !== agreed;
  const checked = state.checked?.of === flow.id ? state.checked : undefined;
  // 要同意的那一份，看的就是它；以前核对过的可能是改之前的内容
  const steps = ((!unseen && checked?.steps) || flow.steps).map((step) => ({
    ...step,
    text: withLabels(step.text, flow.inputs),
  }));
  const broken = flow.problems.filter((problem) => problem.blocking);
  const [ask, why] = ASK[onAgree ? "resumed" : agreed ? "changed" : "first"];
  return (
    <div className={styles.page}>
      <FlowBar name={flow.name} said={broken.length > 0 ? "写错了，跑不了" : unseen ? ask : "还没开始"} />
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
            limits={flow.limits}
            why={why}
            onAgree={onAgree ?? (() => approval && keep({ agreed: approval }))}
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
  why,
  onAgree,
}: {
  steps: readonly WorkflowStepPlan[];
  limits: WorkflowLimitsView;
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
            {step.pass && <small>{passNames(step)}</small>}
          </li>
        ))}
      </ol>
      <p className={styles.prose}>{limitWords(limits)}改工程前照常问你。</p>
      <p className={styles.hint}>以后它的内容变了，会再让你看一遍。</p>
      <div className={styles.actions}>
        <button type="button" className={styles.solid} onClick={onAgree}>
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
  // 只记改过的：文件后来加了输入、换了默认值，没动过的跟着变
  const {
    draft: { edits },
    keep,
  } = useFlowFocus();
  const filled = Object.fromEntries(
    inputs.map((input) => [input.name, edits[input.name] ?? input.default ?? ""]),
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
  const going = state.busy && state.run?.status === "running" ? state.run.name : undefined;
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
              keep({ edits: { ...edits, [input.name]: e.target.value } }),
          };
          return (
            <label key={input.name} htmlFor={props.id} className={styles.field}>
              <span>{input.label ?? input.name}</span>
              {input.model && models ? (
                <ModelSelect {...props} usual={input.default} models={models} />
              ) : (
                <input {...props} {...(input.required ? NOT_BLANK : {})} />
              )}
            </label>
          );
        })}
        {/* 一直在页面里，核对出来的才念得到 */}
        <div role="status" className={styles.checked}>
          {problems.map((problem) => (
            <p key={`${problem.step}${problem.message}`} className={styles.problem}>
              <Mark kind={problem.blocking ? "fail" : "none"} />
              <span>{problemWords(problem, flow.steps)}</span>
            </p>
          ))}
        </div>
        <h3>最多花多少</h3>
        <LimitFields limits={limits} />
        <p className={styles.hint}>
          {limits.cost === undefined &&
            "没有限费用：现在只有 OpenRouter 的模型有公开单价，别家只能限次数和用量。"}
          到了上限会停下来问你。
        </p>
        {going && <p className={styles.hint}>「{going}」正在跑，等它停下才能开始。</p>}
        <div className={styles.actions}>
          <button
            type="submit"
            className={styles.solid}
            disabled={state.busy || problems.some((problem) => problem.blocking)}
          >
            {state.busy && !going ? "正在核对" : "开始跑"}
          </button>
        </div>
      </form>
    </aside>
  );
}

/** 必填的不能只填空格 */
const NOT_BLANK = { pattern: ".*\\S.*", title: "不能只填空格" };

/** 上限的几个格子；`only` 是只要填哪几个，`over` 是要比它大 */
export function LimitFields({
  limits,
  only = ["steps", "tokens", "cost"],
  over = { steps: 0, tokens: 0 },
}: {
  limits: WorkflowLimitsView;
  only?: readonly (keyof WorkflowLimitsView)[];
  over?: WorkflowLimitsView;
}) {
  return (
    <div className={styles.limits}>
      {only.includes("steps") && (
        <label className={styles.field}>
          <span>请求次数</span>
          <input
            name="steps"
            type="number"
            required
            min={over.steps + 1}
            max={MAX_REQUESTS}
            defaultValue={limits.steps}
          />
        </label>
      )}
      {only.includes("tokens") && (
        <label className={styles.field}>
          <span>用量（万）</span>
          <input
            name="tokens"
            type="number"
            required
            min={(Math.floor(over.tokens / 1000) + 1) / 10}
            step="any"
            defaultValue={inTenThousands(limits.tokens)}
          />
        </label>
      )}
      {only.includes("cost") && limits.cost !== undefined && (
        <label className={styles.field}>
          <span>费用（美元）</span>
          <input
            name="cost"
            type="number"
            required
            min={(Math.round((over.cost ?? 0) * 100) + 1) / 100}
            step="any"
            defaultValue={limits.cost}
          />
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
      {/* 没有这一项时，还没选也会显示成选了第一个 */}
      {value === "" && <option value="">选一个模型</option>}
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
