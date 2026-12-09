// 核验结果面板（#63）：闸门行、覆盖矩阵、检查树、报告不可用时的状态。只吃视图模型，不碰协议。
// 补数据和豁免的交互还没接，只按 findingActions 留入口位置（docs/桌面端M1交互.md 第三节）。
import { useEffect } from "react";
import { Mark } from "../Mark";
import {
  checkTree,
  coverageGroups,
  type FindingAction,
  findingActions,
  type GateItem,
  gateLine,
  type Notice as NoticeText,
  notice,
  type PackNode,
} from "./derive";
import { BASELINE, COVERAGE, STATE } from "./marks";
import type {
  CoverageKey,
  CoverageView,
  FindingView,
  Measurement,
  ObjectView,
  PanelView,
  ReportView,
  Standing,
} from "./model";
import styles from "./Panel.module.css";

/** 同一器件在原理图和 PCB 上是两个引用，按 label 并在一行（docs/桌面端M1交互.md 第二节） */
function byLabel(objects: ObjectView[]): Map<string, string[]> {
  const rows = new Map<string, string[]>();
  for (const o of objects)
    rows.set(o.label, [...(rows.get(o.label) ?? []), o.place ?? "没有所在页或层，定位不了"]);
  return rows;
}

/** 值、限值、余量缺哪项就不写哪项 */
function measureText({ value, limit, margin, unit }: Measurement): string {
  return [
    value !== undefined && `测得 ${value} ${unit}`,
    limit !== undefined && `限值 ${limit} ${unit}`,
    margin !== undefined && `余量 ${margin} ${unit}`,
  ]
    .filter(Boolean)
    .join("，");
}

const ACTION: Record<FindingAction, string> = {
  supply: "补数据",
  notApplicable: "标为不适用",
  waive: "申请豁免",
};

export interface PanelNav {
  /** 点盲区原因文字时：跳到这项能力的那一行（EDA 能力页，#101）。不给就只显示文字 */
  onOpenCapability?: (key: string) => void;
  /** 从能力页跳过来时要高亮并滚到的覆盖行 */
  focus?: CoverageKey | null;
  /** 报告拿不到时给「重新查询」按钮；不给就不显示 */
  onRetry?: () => void;
}

/** 覆盖行的锚点；能力页跳过来时按它滚动 */
export const coverageAnchor = (key: CoverageKey): string => `cov-${key.pack}/${key.rule ?? ""}`;

export function VerificationPanel({ view, nav = {} }: { view: PanelView; nav?: PanelNav }) {
  // 从能力页跳过来：滚到这一行。报告还没出来时没有行，出来后再滚一次
  const anchor = nav.focus ? coverageAnchor(nav.focus) : null;
  const ready = view.kind === "ready";
  useEffect(() => {
    if (anchor !== null && ready) document.getElementById(anchor)?.scrollIntoView({ block: "center" });
  }, [anchor, ready]);
  if (view.kind === "ready") return <Report report={view.report} nav={nav} />;
  return <Notice text={notice(view)} onRetry={nav.onRetry} />;
}

function Notice({ text, onRetry }: { text: NoticeText; onRetry: (() => void) | undefined }) {
  return (
    <section aria-label="核验结果" className={styles.panel}>
      <div role="status" className={styles.unavailable}>
        <p className={styles.notice}>
          <Mark kind={text.tone} />
          <strong>{text.title}</strong>
        </p>
        <p>{text.why}</p>
        {text.detail && <p className={styles.cause}>{text.detail}</p>}
        <p>{text.todo}</p>
        {onRetry && (
          <button type="button" onClick={onRetry}>
            重新查询
          </button>
        )}
      </div>
    </section>
  );
}

function Report({ report, nav }: { report: ReportView; nav: PanelNav }) {
  return (
    <section aria-label="核验结果" className={styles.panel}>
      <StandingNote standing={report.standing} />
      <Gate report={report} nav={nav} />
      <Coverage rows={report.coverage} nav={nav} />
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

function Gate({ report, nav }: { report: ReportView; nav: PanelNav }) {
  const line = gateLine(report);
  return (
    <div role="status" className={styles.gate}>
      <p className={styles.verdict}>
        <Mark kind={line.pass ? "pass" : "fail"} />
        {line.pass ? "可以定稿" : "不能定稿"}
      </p>
      {line.problem && <p className={styles.problem}>{line.problem}</p>}
      {line.items.map((item) => (
        <GateMembers key={item.kind} item={item} nav={nav} />
      ))}
    </div>
  );
}

function GateMembers({ item, nav }: { item: GateItem; nav: PanelNav }) {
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
            {coverageName(c)}：<Reason row={c} nav={nav} />
          </li>
        ))}
      </ul>
    </details>
  );
}

const isFocused = (focus: CoverageKey | null | undefined, c: CoverageView): boolean =>
  focus != null && focus.pack === c.pack.id && focus.rule === c.rule?.id;

const coverageName = (c: CoverageView): string => (c.rule ? `${c.pack.name} · ${c.rule.name}` : c.pack.name);

/** 盲区的原因：缺某项能力造成的，文字可点，跳到那项能力（#101） */
function Reason({ row, nav }: { row: CoverageView; nav: PanelNav }) {
  const { capability } = row;
  if (capability === undefined || nav.onOpenCapability === undefined) return <>{row.reason}</>;
  return (
    <button
      type="button"
      className={styles.link}
      title={`看能力 ${capability}`}
      onClick={() => nav.onOpenCapability?.(capability)}
    >
      {row.reason}
    </button>
  );
}

function Coverage({ rows, nav }: { rows: CoverageView[]; nav: PanelNav }) {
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
                <li
                  key={`${c.pack.id}/${c.rule?.id ?? ""}`}
                  id={coverageAnchor({ pack: c.pack.id, rule: c.rule?.id })}
                  className={`${styles.row} ${isFocused(nav.focus, c) ? styles.focused : ""}`}
                >
                  <Mark kind={COVERAGE[c.status].mark} />
                  <span className={styles.name}>{coverageName(c)}</span>
                  <span>{COVERAGE[c.status].text}</span>
                  <span className={styles.sub}>
                    <Reason row={c} nav={nav} />
                  </span>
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
        {f.baseline && <span className={styles.baseline}>{BASELINE[f.baseline](f.state)}</span>}
        <span className={styles.sub}>{f.reason}</span>
      </p>
      {f.measure && <p className={styles.detail}>{measureText(f.measure)}</p>}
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
