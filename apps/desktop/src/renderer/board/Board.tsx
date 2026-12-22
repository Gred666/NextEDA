import type { BoardSnapshot } from "../../shared/agent-protocol";
import { Mark } from "../Mark";
import styles from "./Board.module.css";
import {
  evidenceMark,
  type HostView,
  handoverLabel,
  kindLabel,
  modeLabel,
  signatureLabel,
  sourceLabel,
  staleReason,
} from "./labels";

export interface BoardProps {
  hasProject: boolean;
  host: HostView;
  board: { snapshot: BoardSnapshot | null; error?: string } | null;
  pendingDecisions: number;
  /** 点插件旁的「授权」：宿主给人看插件的工具，同意后助手才能用 */
  onAuthorize?: (pluginId: string) => void;
}

const clock = (at: number) => new Date(at).toLocaleTimeString("zh-CN", { hour12: false });

/** 项目交付与工程状态看板：宿主报上来的真实状态、证据和插件，推送或低频核对后自己刷新 */
export function Board({ hasProject, host, board, pendingDecisions, onAuthorize }: BoardProps) {
  const snapshot = board?.snapshot ?? null;
  const empty = !hasProject
    ? "打开项目文件夹后，这里显示工程状态。"
    : host.state === "failed"
      ? "没能读取这个项目，状态读不到。"
      : host.state === "none"
        ? "没有找到读取工程的程序，请重新安装。"
        : host.state === "stopped"
          ? "助手已退出，状态读不到。"
          : "正在读取工程状态…";
  return (
    <div className={styles.grid}>
      <Card title="工程状态">
        {snapshot ? (
          <Status snapshot={snapshot} error={board?.error} />
        ) : (
          <p className={styles.empty}>{empty}</p>
        )}
      </Card>
      <Card title="证据与实测状态" aside={snapshot ? evidenceSummary(snapshot) : undefined}>
        {snapshot ? <Evidence snapshot={snapshot} /> : <p className={styles.empty}>{empty}</p>}
      </Card>
      <Card title="插件" aside={snapshot ? `${snapshot.plugins.length} 个` : undefined}>
        {snapshot ? (
          <Plugins snapshot={snapshot} onAuthorize={onAuthorize} />
        ) : (
          <p className={styles.empty}>{empty}</p>
        )}
      </Card>
      <Card title="等你决定的事">
        <p className={styles.empty}>
          {pendingDecisions > 0
            ? `${pendingDecisions} 张决策卡在等你回答，在右侧对话里。`
            : "没有等你回答的事。"}
        </p>
      </Card>
    </div>
  );
}

function Card({ title, aside, children }: { title: string; aside?: string; children: React.ReactNode }) {
  return (
    <article className={styles.card}>
      <header className={styles.cardHeader}>
        <h2 className={styles.cardTitle}>{title}</h2>
        {aside && <span className={styles.aside}>{aside}</span>}
      </header>
      {children}
    </article>
  );
}

function Status({ snapshot, error }: { snapshot: BoardSnapshot; error: string | undefined }) {
  const { status } = snapshot;
  const hasDoc = status.docsPresent.includes("project.md");
  return (
    <>
      <dl className={styles.facts}>
        <dt>模式</dt>
        <dd>{modeLabel(status.mode)}</dd>
        <dt>谁在改</dt>
        <dd>{handoverLabel(status)}</dd>
        <dt>授权轮次</dt>
        <dd title="你每次从手改切回让助手改，轮次加一，之前给过的同意全部作废">
          第 {status.approvalEpoch} 轮
        </dd>
        <dt>文件</dt>
        <dd>{status.fileCount} 个</dd>
        <dt>项目文档</dt>
        <dd>{hasDoc ? "project.md" : "缺 project.md"}</dd>
      </dl>
      {error ? (
        <p className={styles.fail} role="alert">
          <Mark kind="fail" />
          读不到最新状态，显示的是 {clock(snapshot.at)} 的：{error}
        </p>
      ) : (
        <p className={styles.meta}>更新于 {clock(snapshot.at)}</p>
      )}
    </>
  );
}

const evidenceSummary = ({ evidence }: BoardSnapshot) => {
  const stale = evidence.filter((e) => e.stale).length;
  return `${evidence.length} 条${stale > 0 ? ` · ${stale} 条已失效` : ""}`;
};

function Evidence({ snapshot }: { snapshot: BoardSnapshot }) {
  if (snapshot.evidence.length === 0) return <p className={styles.empty}>还没有记录证据。</p>;
  return (
    <ul className={styles.list}>
      {snapshot.evidence.map((e) => (
        <li key={e.id} className={styles.row}>
          <Mark kind={evidenceMark(e)} />
          <div className={styles.rowBody}>
            <span className={styles.rowTitle}>{e.subject}</span>
            <span className={styles.rowMeta}>{sourceLabel(e.source)}</span>
            {e.stale && (
              <span className={styles.stale}>
                已失效：{e.staleReasons.map(staleReason).join("；") || "绑定的文件变了"}
              </span>
            )}
          </div>
        </li>
      ))}
    </ul>
  );
}

function Plugins({
  snapshot,
  onAuthorize,
}: {
  snapshot: BoardSnapshot;
  onAuthorize?: (pluginId: string) => void;
}) {
  if (snapshot.plugins.length === 0) return <p className={styles.empty}>没有加载插件。</p>;
  return (
    <ul className={styles.list}>
      {snapshot.plugins.map((p) => (
        <li key={p.id} className={styles.row}>
          <div className={styles.rowBody}>
            <span className={styles.rowTitle}>
              {p.name} <span className={styles.rowMeta}>{p.version}</span>
            </span>
            <span className={styles.rowMeta}>
              {kindLabel(p.kind)} · {signatureLabel(p.signature)}
              {p.authorized === true ? " · 已授权" : ""}
            </span>
            {p.authorized === false && (
              <span className={styles.rowMeta}>还没有授权：授权后助手才能用它的工具。</span>
            )}
          </div>
          {p.authorized === false && onAuthorize && (
            <button type="button" className={styles.rowAction} onClick={() => onAuthorize(p.id)}>
              授权
            </button>
          )}
        </li>
      ))}
    </ul>
  );
}
