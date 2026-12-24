import type { BoardPlugin, BoardSnapshot, ChatBoard } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import { type HostView, handoverLabel, kindLabel, modeLabel, signatureLabel } from "../board/labels";
import { chevronRight, eye, shield } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import { Technical } from "../Technical";
import styles from "./Project.module.css";
import { baseName } from "./ProjectDialogs";
import type { useProject } from "./useProject";
import type { ProjectActions } from "./useProjectActions";

export const PROJECT_MENU_ID = "project-menu";

/** 顶栏里的项目按钮：名字和信任状态；点开是项目菜单 */
export function ProjectButton({
  dir,
  trusted,
  talk,
}: {
  dir: string;
  trusted: boolean;
  /** 现在这个对话的名字；首页上不写 */
  talk?: string | undefined;
}) {
  return (
    <button type="button" className={styles.current} popoverTarget={PROJECT_MENU_ID} title={dir}>
      <span className={styles.name}>{baseName(dir)}</span>
      {talk && <span className={styles.talk}>{talk}</span>}
      {/* 信任是常态，不用一直写；读屏仍念得到 */}
      {trusted ? (
        <span className={styles.srOnly}>已信任</span>
      ) : (
        <span className={styles.trust}>
          <Icon glyph={eye} size={16} decorative />
          只读
        </span>
      )}
      <span className={styles.chevron}>
        <Icon glyph={chevronRight} size={16} decorative />
      </span>
    </button>
  );
}

/**
 * 项目菜单：对项目做的事（信任、在嘉立创打开、导出、更换、关闭）和退到需要时才看的工程状态、插件。
 * 用原生 popover：点外面、按 Esc 就收起，键盘顺序接在项目按钮后面。
 */
export function ProjectMenu({
  dir,
  trusted,
  run,
  actions,
  host,
  board,
  onAuthorize,
}: {
  dir: string;
  trusted: boolean;
  run: ReturnType<typeof useProject>["run"];
  actions: ProjectActions;
  host: HostView;
  board: ChatBoard | null;
  onAuthorize: (pluginId: string) => void;
}) {
  const snapshot = board?.snapshot ?? null;
  // 点了菜单里的动作就收起菜单
  const close = { popoverTarget: PROJECT_MENU_ID, popoverTargetAction: "hide" } as const;
  return (
    <section id={PROJECT_MENU_ID} popover="auto" className={styles.menu} aria-label="项目">
      <header className={styles.menuHead}>
        <h2 className={styles.menuName}>{baseName(dir)}</h2>
        <p className={styles.path}>{dir}</p>
        <p className={styles.trust}>
          <Icon glyph={trusted ? shield : eye} size={16} decorative />
          {trusted ? "已信任" : "只读"}
        </p>
      </header>
      <div className={styles.menuActions}>
        {trusted ? (
          <button
            {...close}
            type="button"
            className={styles.item}
            onClick={() => run(() => window.nexteda.project.setTrusted(false))}
          >
            改为只读
          </button>
        ) : (
          <button
            {...close}
            type="button"
            className={styles.item}
            onClick={() => actions.setTrustAsked(true)}
          >
            信任此项目
          </button>
        )}
        <button {...close} type="button" className={styles.item} onClick={() => actions.setOpenInEda(true)}>
          在嘉立创打开
        </button>
        <button
          {...close}
          type="button"
          className={styles.item}
          disabled={actions.exportBusy}
          onClick={actions.exportBundle}
        >
          导出交付包
        </button>
        <button
          {...close}
          type="button"
          className={styles.item}
          onClick={() => run(() => window.nexteda.project.open())}
        >
          换一个项目文件夹
        </button>
        <button
          {...close}
          type="button"
          className={styles.item}
          onClick={() => run(() => window.nexteda.project.close())}
        >
          关闭这个项目（文件保留）
        </button>
      </div>
      <section className={styles.group} aria-label="工程状态">
        <h3 className={styles.groupTitle}>工程状态</h3>
        {snapshot ? (
          <Status snapshot={snapshot} error={board?.error} />
        ) : (
          <p className={styles.quiet}>{emptyStatus(host)}</p>
        )}
      </section>
      {snapshot && (
        <section className={styles.group} aria-label="插件">
          <h3 className={styles.groupTitle}>
            插件 <span className={styles.quiet}>{snapshot.plugins.length} 个</span>
          </h3>
          <Plugins plugins={snapshot.plugins} onAuthorize={onAuthorize} close={close} />
        </section>
      )}
      <p className={styles.quiet}>助手的改动先在副本里做，你同意后才写进工程。</p>
    </section>
  );
}

const emptyStatus = (host: HostView) =>
  host.state === "failed"
    ? `没能读取这个项目，状态读不到。${explainProblem(host.message).text}`
    : host.state === "none"
      ? "没有找到读取工程的程序，请重新安装。"
      : host.state === "stopped"
        ? "助手已退出，状态读不到。"
        : "正在读取工程状态…";

export const clock = (at: number) => new Date(at).toLocaleTimeString("zh-CN", { hour12: false });

function Status({ snapshot, error }: { snapshot: BoardSnapshot; error: string | undefined }) {
  const { status } = snapshot;
  return (
    <>
      <dl className={styles.facts}>
        <dt>谁在改</dt>
        <dd>{handoverLabel(status)}</dd>
        <dt>文件</dt>
        <dd>{status.fileCount} 个</dd>
        <dt>项目文档</dt>
        <dd>{status.docsPresent.includes("project.md") ? "project.md" : "缺 project.md"}</dd>
      </dl>
      <details className={styles.more}>
        <summary>内部状态</summary>
        <dl className={styles.facts}>
          <dt>模式</dt>
          <dd>{modeLabel(status.mode)}</dd>
          <dt>授权轮次</dt>
          <dd title="你每次从手改切回让助手改，轮次加一，之前给过的同意全部作废">
            第 {status.approvalEpoch} 轮
          </dd>
        </dl>
      </details>
      {error ? (
        <p className={styles.exportLine} role="alert">
          <Mark kind="fail" />
          读不到最新状态，显示的是 {clock(snapshot.at)} 的。{explainProblem(error).text}
        </p>
      ) : (
        <p className={styles.quiet}>更新于 {clock(snapshot.at)}</p>
      )}
      <Technical detail={error ? explainProblem(error).detail : undefined} />
    </>
  );
}

function Plugins({
  plugins,
  onAuthorize,
  close,
}: {
  plugins: BoardPlugin[];
  onAuthorize: (pluginId: string) => void;
  close: { popoverTarget: string; popoverTargetAction: "hide" };
}) {
  if (plugins.length === 0) return <p className={styles.quiet}>没有加载插件。</p>;
  return (
    <ul className={styles.plugins}>
      {plugins.map((p) => (
        <li key={p.id} className={styles.plugin}>
          <div>
            <p>
              {p.name} <span className={styles.quiet}>{p.version}</span>
            </p>
            <p className={styles.quiet}>
              {kindLabel(p.kind)} · {signatureLabel(p.signature)}
              {p.authorized === true ? " · 已授权" : ""}
            </p>
            {p.authorized === false && <p className={styles.quiet}>还没有授权：授权后助手才能用它的工具。</p>}
          </div>
          {p.authorized === false && (
            <button {...close} type="button" className={styles.outlined} onClick={() => onAuthorize(p.id)}>
              授权
            </button>
          )}
        </li>
      ))}
    </ul>
  );
}
