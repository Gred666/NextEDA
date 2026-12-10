// 核验结果面板（#63，#115 重排）：闸门结论在最上面，用标题和一行计数说清；下面是列表加详情（M3 list-detail）：
// 窗口 ≥ 840 px 两栏，左边检查和覆盖的列表，右边选中那条的测得值、对象和出处；更窄时只显示一栏，详情带返回。
// 只吃视图模型，不碰协议。补数据和豁免的交互还没接，详情里只写能做什么，不放点不了的按钮。
import { useEffect, useState } from "react";
import { arrowBack, component, net, pad } from "../icon/glyphs";
import { type Glyph, Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import {
  checkTree,
  coverageGroups,
  type FindingAction,
  findingActions,
  gateLine,
  type Notice as NoticeText,
  notice,
} from "./derive";
import { BASELINE, COVERAGE, STATE } from "./marks";
import type {
  CoverageKey,
  CoverageView,
  FindingView,
  Measurement,
  PanelView,
  ReportView,
  Source,
} from "./model";
import styles from "./Panel.module.css";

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
      <div role="status" className={styles.notice}>
        <h2 className={styles.verdict}>
          <Mark kind={text.tone} />
          {text.title}
        </h2>
        <p>{text.why}</p>
        {text.detail && <p className={styles.cause}>{text.detail}</p>}
        <p>{text.todo}</p>
        {onRetry && (
          <button type="button" className={styles.secondary} onClick={onRetry}>
            重新查询
          </button>
        )}
      </div>
    </section>
  );
}

function Report({ report, nav }: { report: ReportView; nav: PanelNav }) {
  const [selected, setSelected] = useState<string | null>(null);
  const finding = report.findings.find((f) => f.id === selected);
  return (
    <section aria-label="核验结果" className={styles.panel} data-selected={finding ? "" : undefined}>
      <Gate report={report} />
      <div className={styles.panes}>
        <div className={styles.list}>
          {checkTree(report.findings).map((node) => (
            <section key={node.pack.id} aria-label={node.pack.name}>
              <h3 className={styles.group}>
                {node.pack.name}
                <span className={styles.count}>
                  {(["fail", "insufficient", "pass", "inapplicable"] as const)
                    .filter((s) => node.counts[s] > 0)
                    .map((s) => `${node.counts[s]} ${STATE[s].text}`)
                    .join(" · ")}
                </span>
              </h3>
              <ul>
                {node.findings.map((f) => (
                  <li key={f.id}>
                    <FindingRow f={f} current={f.id === selected} onSelect={() => setSelected(f.id)} />
                  </li>
                ))}
              </ul>
            </section>
          ))}
          <Coverage rows={report.coverage} nav={nav} />
        </div>
        <div className={styles.detail}>
          {finding ? (
            <Detail f={finding} onBack={() => setSelected(null)} />
          ) : (
            <p className={styles.placeholder}>选一条检查，看测得值、对象和出处</p>
          )}
        </div>
      </div>
    </section>
  );
}

/** 闸门：结论是标题，成员是一行计数，不加框、不折叠；历史结果和明细对不上时各加一行 */
function Gate({ report }: { report: ReportView }) {
  const line = gateLine(report);
  const { standing } = report;
  const counts = line.pass
    ? (["pass", "inapplicable"] as const)
        .map((s) => [report.findings.filter((f) => f.state === s).length, STATE[s].text] as const)
        .filter(([n]) => n > 0)
        .map(([n, text]) => `${n} 项${text}`)
    : line.items.map((item) => item.text);
  return (
    <div role="status" className={styles.gate}>
      <h2 className={styles.verdict}>
        <Mark kind={line.pass ? "pass" : "fail"} />
        {line.pass ? "可以定稿" : "不能定稿"}
      </h2>
      {counts.length > 0 && <p className={styles.counts}>{counts.join(" · ")}</p>}
      {line.problem && <p className={styles.problem}>{line.problem}</p>}
      {standing.kind === "historical" && (
        <p className={styles.counts}>
          {`历史结果：基于第 ${standing.epoch} 次交出时的快照（${new Date(standing.since).toLocaleString("zh-CN")}），你改的内容交回后才会重新核验。`}
        </p>
      )}
    </div>
  );
}

function FindingRow({ f, current, onSelect }: { f: FindingView; current: boolean; onSelect: () => void }) {
  const state = STATE[f.state];
  return (
    <button type="button" className={styles.row} aria-current={current || undefined} onClick={onSelect}>
      <span className={styles.lead}>{state.mark && <Mark kind={state.mark} />}</span>
      <span className={styles.label}>{f.rule.name}</span>
      <span className={styles.trail}>
        {state.text}
        {f.baseline && ` · ${BASELINE[f.baseline](f.state)}`}
      </span>
      <span className={styles.support}>{f.reason}</span>
    </button>
  );
}

const coverageName = (c: CoverageView): string => (c.rule ? `${c.pack.name} · ${c.rule.name}` : c.pack.name);

const isFocused = (focus: CoverageKey | null | undefined, c: CoverageView): boolean =>
  focus != null && focus.pack === c.pack.id && focus.rule === c.rule?.id;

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
    ["覆盖", ran],
    ["该开的包被关了：挡签核，重新打开才能定稿", requiredOff],
    ["可选包没开：不挡签核", optionalOff],
  ];
  return groups
    .filter(([, list]) => list.length > 0)
    .map(([title, list]) => (
      <section key={title} aria-label={title}>
        <h3 className={styles.group}>{title}</h3>
        <ul>
          {list.map((c) => (
            <li
              key={`${c.pack.id}/${c.rule?.id ?? ""}`}
              id={coverageAnchor({ pack: c.pack.id, rule: c.rule?.id })}
              className={isFocused(nav.focus, c) ? `${styles.row} ${styles.focused}` : styles.row}
            >
              <span className={styles.lead}>
                <Mark kind={COVERAGE[c.status].mark} />
              </span>
              <span className={styles.label}>{coverageName(c)}</span>
              <span className={styles.trail}>{COVERAGE[c.status].text}</span>
              <span className={styles.support}>
                <Reason row={c} nav={nav} />
              </span>
            </li>
          ))}
        </ul>
      </section>
    ));
}

const ACTION: Record<FindingAction, string> = {
  supply: "补数据",
  notApplicable: "标为不适用",
  waive: "申请豁免",
};

/** 对象的类型（协议的 kind）对应的图标；不认识的类型不配图标，只写名字 */
const KIND: Record<string, Glyph> = { component, net, pad };

/** 拆成整数和小数两段，分在两列里，小数点就对齐了；负数用真正的减号 */
function digits(n: number): [string, string] {
  const [whole = "", fraction] = `${Math.abs(n)}`.split(".");
  return [`${n < 0 ? "−" : ""}${whole}`, fraction === undefined ? "" : `.${fraction}`];
}

function Detail({ f, onBack }: { f: FindingView; onBack: () => void }) {
  const state = STATE[f.state];
  const { actions, note } = findingActions(f);
  const objects = new Map<string, { kind: string; places: string[] }>();
  // 同一器件在原理图和 PCB 上是两个引用，按 label 并成一行（docs/桌面端M1交互.md 第二节）
  for (const o of f.objects) {
    const row = objects.get(o.label) ?? { kind: o.kind, places: [] };
    row.places.push(o.place ?? "没有所在页或层，定位不了");
    objects.set(o.label, row);
  }
  const sources = [
    ...f.sources.rule.map((s) => ["规则", s] as const),
    ...f.sources.fact.map((s) => ["事实", s] as const),
  ];
  return (
    <article aria-label={`${f.rule.name}的详情`} className={styles.body}>
      <button type="button" className={styles.back} onClick={onBack}>
        <Icon glyph={arrowBack} size={20} decorative />
        返回列表
      </button>
      <h3 className={styles.title}>{f.rule.name}</h3>
      <p className={styles.meta}>
        {state.mark && <Mark kind={state.mark} />}
        {[state.text, f.baseline && BASELINE[f.baseline](f.state), f.pack.name].filter(Boolean).join(" · ")}
      </p>
      <p>{f.reason}</p>
      {f.measure && <Measure m={f.measure} />}
      {objects.size > 0 && (
        <dl className={styles.facts}>
          <dt>对象</dt>
          {[...objects].map(([label, { kind, places }]) => (
            <dd key={label}>
              {KIND[kind] && <Icon glyph={KIND[kind]} size={16} decorative />}
              <span className={styles.code}>{label}</span>
              <span className={styles.place}>{places.join(" / ")}</span>
            </dd>
          ))}
        </dl>
      )}
      {sources.length > 0 && (
        <dl className={styles.facts}>
          <dt>出处</dt>
          {sources.map(([role, s]) => (
            <dd key={`${role}${s.document}${s.locator ?? ""}`}>
              <span className={styles.place}>{role}</span>
              {sourceText(s)}
            </dd>
          ))}
        </dl>
      )}
      {actions.length > 0 && (
        <p className={styles.place}>
          {`可以${actions.map((a) => ACTION[a]).join("或")}，等核验协议接入后在这里操作`}
        </p>
      )}
      {note && <p className={styles.place}>{note}</p>}
    </article>
  );
}

/** 测得值、限值、余量：标签、数值、单位三列，数值用等宽数字、按小数点对齐，余量为负（超限）用失败色；缺哪项就不写哪项 */
function Measure({ m }: { m: Measurement }) {
  const rows = [
    ["测得", m.value],
    ["限值", m.limit],
    ["余量", m.margin],
  ] as const;
  return (
    <dl className={styles.measure}>
      {rows
        .flatMap(([name, n]) => (n === undefined ? [] : [[name, n] as const]))
        .map(([name, n]) => {
          const [whole, fraction] = digits(n);
          return (
            <div key={name} className={name === "余量" && n < 0 ? styles.over : undefined}>
              <dt>{name}</dt>
              <dd className={styles.whole}>{whole}</dd>
              <dd>{fraction}</dd>
              <dd className={styles.unit}>{m.unit}</dd>
            </div>
          );
        })}
    </dl>
  );
}

function sourceText(s: Source): string {
  return [`${s.document}（${s.revision}）`, s.page !== undefined && `第 ${s.page} 页`, s.locator]
    .filter(Boolean)
    .join(" ");
}
