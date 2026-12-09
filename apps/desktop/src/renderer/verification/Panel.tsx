// 核验结果面板（#63）：闸门行、覆盖矩阵、检查树、报告不可用时的状态。只吃视图模型，不碰协议。
// 补数据和豁免的交互还没接，只按 findingActions 留入口位置（docs/桌面端M1交互.md 第三节）。
import { Mark, type MarkKind } from "../Mark";
import {
  checkTree,
  coverageGroups,
  type FindingAction,
  findingActions,
  type GateItem,
  gateLine,
  type PackNode,
  unavailableTone,
} from "./derive";
import type {
  CoverageStatus,
  CoverageView,
  FindingState,
  FindingView,
  ObjectView,
  PanelView,
  ReportView,
  Standing,
} from "./model";
import styles from "./Panel.module.css";

const STATE: Record<FindingState, { mark: MarkKind | null; text: string }> = {
  pass: { mark: "pass", text: "通过" },
  fail: { mark: "fail", text: "失败" },
  insufficient: { mark: "none", text: "数据不足" },
  // 标记表里没有「不适用」的形状，只写字，不借别的形状
  inapplicable: { mark: null, text: "不适用" },
};

const COVERAGE: Record<CoverageStatus, { mark: MarkKind; text: string }> = {
  full: { mark: "full", text: "已覆盖" },
  partial: { mark: "partial", text: "部分覆盖" },
  blind: { mark: "blind", text: "没覆盖" },
  disabled: { mark: "off", text: "已关闭" },
};

/** 同一器件在原理图和 PCB 上是两个引用，按 label 并在一行（docs/桌面端M1交互.md 第二节） */
function byLabel(objects: ObjectView[]): Map<string, string[]> {
  const rows = new Map<string, string[]>();
  for (const o of objects)
    rows.set(o.label, [...(rows.get(o.label) ?? []), o.place ?? "没有所在页或层，定位不了"]);
  return rows;
}

const ACTION: Record<FindingAction, string> = {
  supply: "补数据",
  notApplicable: "标为不适用",
  waive: "申请豁免",
};

export function VerificationPanel({ view }: { view: PanelView }) {
  if (view.kind === "error") return <Notice mark="fail" text={view.text} />;
  if (view.kind === "unavailable")
    return (
      <Notice mark={unavailableTone(view.reason) === "progress" ? "progress" : "fail"} text={view.text} />
    );
  return <Report report={view.report} />;
}

function Notice({ mark, text }: { mark: MarkKind; text: string }) {
  return (
    <section aria-label="核验结果" className={styles.panel}>
      <p role="status" className={styles.notice}>
        <Mark kind={mark} />
        {text}
      </p>
    </section>
  );
}

function Report({ report }: { report: ReportView }) {
  return (
    <section aria-label="核验结果" className={styles.panel}>
      <StandingNote standing={report.standing} />
      <Gate report={report} />
      <Coverage rows={report.coverage} />
      <Tree nodes={checkTree(report.findings)} />
    </section>
  );
}

function StandingNote({ standing }: { standing: Standing }) {
  if (standing.kind === "current") return null;
  return (
    <p className={styles.historical}>
      {`历史结果：基于交出时的快照（第 ${standing.epoch} 次交出，${new Date(standing.since).toLocaleString("zh-CN")}）。`}
      你改的内容交回后才会重新核验。
    </p>
  );
}

function Gate({ report }: { report: ReportView }) {
  const line = gateLine(report);
  return (
    <div role="status" className={styles.gate}>
      <p className={styles.verdict}>
        <Mark kind={line.pass ? "pass" : "fail"} />
        {line.pass ? "可以定稿" : "不能定稿"}
      </p>
      {line.problem && <p className={styles.problem}>{line.problem}</p>}
      {line.items.map((item) => (
        <GateMembers key={item.kind} item={item} />
      ))}
    </div>
  );
}

function GateMembers({ item }: { item: GateItem }) {
  return (
    <details className={styles.item}>
      <summary>{item.text}</summary>
      <ul>
        {item.findings.map((f) => (
          <li key={f.id}>
            {f.rule.name}：{f.reason}
          </li>
        ))}
        {item.coverage.map((c) => (
          <li key={`${c.pack.id}/${c.rule?.id ?? ""}`}>
            {coverageName(c)}：{c.reason}
          </li>
        ))}
      </ul>
    </details>
  );
}

const coverageName = (c: CoverageView): string => (c.rule ? `${c.pack.name} · ${c.rule.name}` : c.pack.name);

function Coverage({ rows }: { rows: CoverageView[] }) {
  const { ran, requiredOff, optionalOff } = coverageGroups(rows);
  const groups: [string, CoverageView[]][] = [
    ["已跑的", ran],
    ["该开的包被关了：挡签核，重新打开才能定稿", requiredOff],
    ["可选包没开：不挡签核", optionalOff],
  ];
  return (
    <section aria-label="覆盖" className={styles.coverage}>
      {groups
        .filter(([, list]) => list.length > 0)
        .map(([title, list]) => (
          <div key={title}>
            <h3>{title}</h3>
            <ul>
              {list.map((c) => (
                <li key={`${c.pack.id}/${c.rule?.id ?? ""}`} className={styles.row}>
                  <Mark kind={COVERAGE[c.status].mark} />
                  <span className={styles.name}>{coverageName(c)}</span>
                  <span>{COVERAGE[c.status].text}</span>
                  <span className={styles.sub}>{c.reason}</span>
                </li>
              ))}
            </ul>
          </div>
        ))}
    </section>
  );
}

function Tree({ nodes }: { nodes: PackNode[] }) {
  return (
    <section aria-label="检查" className={styles.tree}>
      {nodes.map((node) => (
        <details key={node.pack.id} open>
          <summary>
            {node.pack.name}
            <span className={styles.sub}>
              {(["fail", "insufficient", "pass", "inapplicable"] as const)
                .filter((s) => node.counts[s] > 0)
                .map((s) => `${node.counts[s]} ${STATE[s].text}`)
                .join(" · ")}
            </span>
          </summary>
          <ul>
            {node.findings.map((f) => (
              <Finding key={f.id} f={f} />
            ))}
          </ul>
        </details>
      ))}
    </section>
  );
}

function Finding({ f }: { f: FindingView }) {
  const state = STATE[f.state];
  const { actions, note } = findingActions(f);
  return (
    <li className={styles.finding}>
      <p className={styles.row}>
        {state.mark ? <Mark kind={state.mark} /> : <span className={styles.blank} />}
        <span className={styles.name}>{f.rule.name}</span>
        <span>{state.text}</span>
        <span className={styles.sub}>{f.reason}</span>
      </p>
      {f.measure && (
        <p className={styles.detail}>
          测得 {f.measure.value} {f.measure.unit}，限值 {f.measure.limit} {f.measure.unit}，余量{" "}
          {f.measure.margin} {f.measure.unit}
        </p>
      )}
      {f.objects.length > 0 && (
        <p className={styles.detail}>
          {[...byLabel(f.objects)].map(([label, places]) => (
            <span key={label} className={styles.object}>
              {label} · {places.join(" / ")}
            </span>
          ))}
        </p>
      )}
      {(actions.length > 0 || note) && (
        <p className={styles.detail}>
          {actions.map((a) => (
            <button key={a} type="button" disabled title="等核验协议接入">
              {ACTION[a]}
            </button>
          ))}
          {note && <span className={styles.sub}>{note}</span>}
        </p>
      )}
    </li>
  );
}
