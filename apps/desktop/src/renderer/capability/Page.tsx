// EDA 能力页（#101）：EDA 和适配器信息、连接状态、事务等级、最后检测时间，每项能力一行。
// 只吃视图模型；「重新检测」和「跳到覆盖矩阵」都用回调，数据源和路由由外面接。
import { useEffect } from "react";
import { Mark, type MarkKind } from "../Mark";
import type { CoverageKey, CoverageView } from "../verification/model";
import { CapabilityMark } from "./CapabilityMark";
import {
  blindSpots,
  connectionInfo,
  diffSummary,
  evidenceLines,
  formatTime,
  isNewlyVerified,
  originLines,
  rowGroups,
  staleNote,
  statusInfo,
  TRANSACTION,
} from "./derive";
import type { CapabilityReport, CapabilityRow, CapabilityView, Consumer } from "./model";
import styles from "./Page.module.css";

export interface CapabilityPageProps {
  view: CapabilityView;
  /** 核验报告的覆盖行：因能力缺失造成的盲区靠它的 `capability` 键对上 */
  coverage: CoverageView[];
  /** 要高亮并滚到的能力键（从覆盖矩阵跳过来时给） */
  focus: string | null;
  onRedetect?: () => void;
  onOpenCoverage?: (key: CoverageKey) => void;
}

/** 能力行的锚点；覆盖矩阵跳过来时按它滚动 */
export const capabilityAnchor = (key: string): string => `cap-${key}`;

export function CapabilityPage({ view, coverage, focus, onRedetect, onOpenCoverage }: CapabilityPageProps) {
  // 从覆盖矩阵跳过来：滚到这一行。结果还没出来时没有行，出来后再滚一次
  const ready = view.kind === "ready";
  useEffect(() => {
    if (focus !== null && ready)
      document.getElementById(capabilityAnchor(focus))?.scrollIntoView({ block: "center" });
  }, [focus, ready]);
  if (view.kind === "detecting") return <Notice mark="progress" text="正在检测 EDA…" />;
  if (view.kind === "error") return <Notice mark="fail" text={`EDA 能力读不出：${view.text}`} />;
  return (
    <section aria-label="EDA 能力" className={styles.page}>
      <Header report={view.report} detecting={view.detecting} onRedetect={onRedetect} />
      <Diff report={view.report} />
      <Table
        stale={staleNote(view.report) !== null}
        title="这个工程用到的"
        rows={rowGroups(view.report.rows).used}
        {...{ report: view.report, coverage, focus, onOpenCoverage }}
      />
      <Table
        stale={staleNote(view.report) !== null}
        title="没用到的"
        note="M1 只探用到的能力，所以这里多半还没探过"
        rows={rowGroups(view.report.rows).unused}
        {...{ report: view.report, coverage, focus, onOpenCoverage }}
      />
    </section>
  );
}

function Notice({ mark, text }: { mark: MarkKind; text: string }) {
  return (
    <section aria-label="EDA 能力" className={styles.page}>
      <p role="status" className={styles.notice}>
        <Mark kind={mark} />
        {text}
      </p>
    </section>
  );
}

function Header({
  report,
  detecting,
  onRedetect,
}: {
  report: CapabilityReport;
  detecting: boolean;
  onRedetect?: () => void;
}) {
  const connection = connectionInfo(report.connection);
  const transaction = TRANSACTION[report.transaction];
  const { client } = report.eda;
  const [origin = ""] = originLines(report.adapter.origin);
  const note = staleNote(report);
  return (
    <header className={styles.header}>
      <div className={styles.title}>
        <h2>
          {report.eda.name}
          {client && ` ${client.version}`}
        </h2>
        {client && <span className={styles.sub}>构建 {client.build}</span>}
        <button
          type="button"
          className={styles.redetect}
          disabled={detecting || onRedetect === undefined}
          onClick={onRedetect}
        >
          {detecting ? (
            <>
              <Mark kind="progress" />
              检测中…
            </>
          ) : (
            "重新检测"
          )}
        </button>
      </div>
      <dl className={styles.facts}>
        <dt>连接</dt>
        <dd>
          <Mark kind={connection.mark} />
          {connection.text}
        </dd>
        <dt>适配器</dt>
        <dd>
          {report.adapter.id} {report.adapter.version}
          <span className={styles.sub}>{origin}</span>
        </dd>
        <dt>事务等级</dt>
        <dd>
          {transaction.label}
          <span className={styles.sub}>{transaction.note}</span>
        </dd>
        <dt>最后检测</dt>
        <dd>{report.checkedAt === null ? "还没检测过" : formatTime(report.checkedAt)}</dd>
      </dl>
      {note && <p className={styles.stale}>{note}</p>}
    </header>
  );
}

function Diff({ report }: { report: CapabilityReport }) {
  const summary = diffSummary(report);
  if (summary === null || report.diff === null) return null;
  const { from, to } = report.diff;
  const methods: [string, string[]][] = [
    ["新增的方法", summary.methods.added],
    ["删掉的方法", summary.methods.removed],
    ["改了签名的方法", summary.methods.changed],
  ];
  return (
    <details open className={styles.diff}>
      <summary>
        客户端从 {from.version} 升到 {to.version}，和上次检测比有这些变化
      </summary>
      <dl>
        {methods
          .filter(([, list]) => list.length > 0)
          .map(([title, list]) => (
            <div key={title}>
              <dt>{title}</dt>
              <dd>{list.join("、")}</dd>
            </div>
          ))}
        {summary.newlyVerified.length > 0 && (
          <div>
            <dt>新变成已核</dt>
            <dd>{summary.newlyVerified.join("、")}</dd>
          </div>
        )}
        {summary.dropped.length > 0 && (
          <div>
            <dt>不再已核</dt>
            <dd>{summary.dropped.join("、")}</dd>
          </div>
        )}
      </dl>
    </details>
  );
}

const CONSUMER: Record<Consumer["kind"], string> = { pack: "规则包", gate: "闸门", feature: "功能" };

function Table({
  stale,
  title,
  note,
  rows,
  report,
  coverage,
  focus,
  onOpenCoverage,
}: {
  /** 没连上：下面的状态是旧的，画淡一点 */
  stale: boolean;
  title: string;
  note?: string;
  rows: CapabilityRow[];
  report: CapabilityReport;
  coverage: CoverageView[];
  focus: string | null;
  onOpenCoverage?: (key: CoverageKey) => void;
}) {
  if (rows.length === 0) return null;
  return (
    <section className={styles.group}>
      <h3>
        {title}
        {note && <span className={styles.sub}>{note}</span>}
      </h3>
      <table className={`${styles.table} ${stale ? styles.old : ""}`}>
        <thead>
          <tr>
            <th>能力</th>
            <th>状态</th>
            <th>依据</th>
            <th>谁在用</th>
            <th>不够时的影响</th>
            <th>来源和信任等级</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <Row
              key={row.key}
              row={row}
              newlyVerified={isNewlyVerified(report, row.key)}
              focused={focus === row.key}
              spots={blindSpots(row.key, coverage)}
              onOpenCoverage={onOpenCoverage}
            />
          ))}
        </tbody>
      </table>
    </section>
  );
}

function Row({
  row,
  newlyVerified,
  focused,
  spots,
  onOpenCoverage,
}: {
  row: CapabilityRow;
  newlyVerified: boolean;
  focused: boolean;
  spots: CoverageView[];
  onOpenCoverage?: (key: CoverageKey) => void;
}) {
  const status = statusInfo(row.status);
  return (
    <tr id={capabilityAnchor(row.key)} className={focused ? styles.focused : undefined}>
      <td data-label="能力">
        <span className={styles.name}>{row.name}</span>
        <code>{row.key}</code>
      </td>
      <td data-label="状态">
        <span className={styles.status}>
          <CapabilityMark shape={status.shape} />
          {status.label}
        </span>
        {newlyVerified && <span className={styles.fresh}>升级后新变成已核</span>}
      </td>
      <td data-label="依据">
        {evidenceLines(row).map((line) => (
          <p key={line}>{line}</p>
        ))}
      </td>
      <td data-label="谁在用">
        {row.usedBy.length === 0 ? (
          <span className={styles.sub}>没用到</span>
        ) : (
          row.usedBy.map((c) => (
            <p key={`${c.kind}/${c.name}`}>
              <span className={styles.sub}>{CONSUMER[c.kind]}</span> {c.name}
            </p>
          ))
        )}
      </td>
      <td data-label="不够时的影响">
        {row.impact && <p>{row.impact}</p>}
        {spots.map((c) => (
          <button
            key={`${c.pack.id}/${c.rule?.id ?? ""}`}
            type="button"
            className={styles.link}
            disabled={onOpenCoverage === undefined}
            onClick={() => onOpenCoverage?.({ pack: c.pack.id, rule: c.rule?.id })}
          >
            覆盖矩阵：{c.rule ? `${c.pack.name} · ${c.rule.name}` : c.pack.name}
          </button>
        ))}
      </td>
      <td data-label="来源和信任等级">
        {originLines(row.origin).map((line, i) => (
          <p key={line} className={i > 0 ? styles.sub : undefined}>
            {line}
          </p>
        ))}
      </td>
    </tr>
  );
}
