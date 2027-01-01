import { useEffect, useId, useMemo, useRef } from "react";
import type { WorkflowStepNow, WorkflowStepPlan } from "../../shared/workflows";
import { edit } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import styles from "./Flow.module.css";
import { layoutFlow, NODE } from "./layout";
import { useNow } from "./useNow";
import { passWords, stepName, stepSaid, whoDoes } from "./words";

const { width: W, height: H } = NODE;
/** 要你确认的一步切掉四角，一眼看得出和别的不一样 */
const CUT = 14;
const SHAPE = {
  role: `M10 .5H${W - 10}a9.5 9.5 0 0 1 9.5 9.5V${H - 10}a9.5 9.5 0 0 1-9.5 9.5H10A9.5 9.5 0 0 1 .5 ${H - 10}V10A9.5 9.5 0 0 1 10 .5Z`,
  confirm: `M${CUT} .5H${W - CUT}L${W - 0.5} ${CUT}V${H - CUT}L${W - CUT} ${H - 0.5}H${CUT}L.5 ${H - CUT}V${CUT}Z`,
};

const isNow = (step: WorkflowStepPlan | WorkflowStepNow): step is WorkflowStepNow => "status" in step;

/** 流程图：步骤是按钮，按文件里的先后排，键盘和读屏照着走；线只是画出来看的 */
export function FlowGraph({
  steps,
  picked,
  onPick,
}: {
  steps: readonly (WorkflowStepPlan | WorkflowStepNow)[];
  picked: string | null;
  onPick: (step: string | null) => void;
}) {
  const now = useNow(steps.some((step) => isNow(step) && step.status === "running"));
  const arrow = useId();
  // 跑着的时候状态一直在变，摆法不变
  const shape = JSON.stringify(steps.map(({ id, kind, needs, redo }) => ({ id, kind, needs, redo })));
  const { width, height, boxes, wires, backs } = useMemo(() => layoutFlow(JSON.parse(shape)), [shape]);
  const running = new Set(steps.filter((s) => isNow(s) && s.status === "running").map(({ id }) => id));
  const world = useRef<HTMLDivElement>(null);
  const show = (id: string, where: ScrollLogicalPosition) =>
    world.current
      ?.querySelector(`[data-step="${CSS.escape(id)}"]`)
      ?.scrollIntoView?.({ block: where, inline: where });
  // 图比画布大时，打开先看得见正在做、等你的那一步；还没跑就从头看
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在打开时挪一次，以后滚到哪由人定
  useEffect(() => {
    const now = steps.find((step) => isNow(step) && !["waiting", "done", "dropped"].includes(step.status));
    const first = now ?? steps[0];
    if (first && !picked) show(first.id, "center");
  }, []);
  // 边栏出来后画布变窄，点的那一步可能跑到外面去
  // biome-ignore lint/correctness/useExhaustiveDependencies: 换了点的那一步才挪
  useEffect(() => {
    if (picked) show(picked, "nearest");
  }, [picked]);

  const vias = new Set(
    wires.flatMap(({ from, to }) => {
      const [a, b] = [boxes.get(from), boxes.get(to)];
      return a && b ? [`${a.x + W / 2} ${a.y + H}`, `${b.x + W / 2} ${b.y}`] : [];
    }),
  );
  return (
    <div className={styles.canvas}>
      <div ref={world} className={styles.world} style={{ width, height }}>
        <svg className={styles.lines} width={width} height={height} aria-hidden="true" focusable="false">
          <defs>
            <marker
              id={arrow}
              viewBox="0 0 8 8"
              refX="6"
              refY="4"
              markerWidth="8"
              markerHeight="8"
              markerUnits="userSpaceOnUse"
              orient="auto"
            >
              <path className={styles.arrow} d="M1 1 6.5 4 1 7" />
            </marker>
          </defs>
          {backs.map(({ from, to, d, label }) => (
            <path
              key={`${from}${to}${label}`}
              className={`${styles.back} ${picked && from.includes(picked) ? styles.hot : ""}`}
              markerEnd={`url(#${arrow})`}
              d={d}
            />
          ))}
          {wires.map(({ from, to, d }) => (
            <path key={`${from} ${to}`} className={styles.wire} d={d} />
          ))}
          {wires
            .filter(({ to }) => running.has(to))
            .map(({ from, to, d }) => (
              <path key={`${from} ${to}`} className={styles.signal} d={d} />
            ))}
          {[...vias].map((at) => (
            <circle key={at} className={styles.via} cx={at.split(" ")[0]} cy={at.split(" ")[1]} r={4.5} />
          ))}
        </svg>
        {/* 每条退回的线写了什么，步骤的情况里也有，不用念两遍 */}
        {backs.map(
          ({ from, to, label, at }) =>
            at && (
              <span
                key={`${from}${to}${label}`}
                className={styles.backLabel}
                style={{ left: at[0], top: at[1] }}
                aria-hidden="true"
              >
                {label}
              </span>
            ),
        )}
        {steps.map((step) => {
          const said = isNow(step) ? stepSaid(step, now) : undefined;
          const { x, y } = boxes.get(step.id) ?? { x: 0, y: 0 };
          return (
            <button
              key={step.id}
              type="button"
              data-step={step.id}
              className={`${styles.node} ${step.kind === "confirm" ? styles.confirm : ""}`}
              aria-pressed={picked === step.id}
              style={{ left: x, top: y, width: W, height: H }}
              onClick={() => onPick(picked === step.id ? null : step.id)}
            >
              <svg className={styles.shape} aria-hidden="true" focusable="false">
                <path d={SHAPE[step.kind]} />
              </svg>
              <span className={styles.nodeName}>
                <span>{stepName(step)}</span>
                {step.mayWrite && <Icon glyph={edit} size={16} label="能改工程" />}
              </span>
              <span className={styles.nodeWho}>{whoDoes(step)}</span>
              <span className={styles.nodeState}>
                {said && <Mark kind={said.mark} />}
                <span>{said?.text ?? passWords(step)}</span>
              </span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
