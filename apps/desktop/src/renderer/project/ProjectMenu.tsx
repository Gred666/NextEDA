import type { BoardPlugin, BoardSnapshot, ChatBoard } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import type { ProjectView } from "../../shared/project";
import { type HostView, handoverLabel, kindLabel, modeLabel } from "../board/labels";
import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import type { Leaving } from "../shell/StopGate";
import { Technical } from "../Technical";
import styles from "./Project.module.css";
import { baseName } from "./ProjectDialogs";
import { openLabel, type ProjectActions } from "./useProjectActions";

export const PROJECT_MENU_ID = "project-menu";

/** 打开项目菜单，停在第一个「授权」上 */
export function showPlugins(): void {
  const menu = document.getElementById(PROJECT_MENU_ID);
  menu?.showPopover();
  menu?.querySelector<HTMLElement>("button[data-authorize]")?.focus();
}

/** 顶栏里的项目按钮：名字和信任状态；点开是项目菜单 */
export function ProjectButton({ dir, trusted }: { dir: string; trusted: boolean }) {
  return (
    <button type="button" className={styles.current} popoverTarget={PROJECT_MENU_ID} title={dir}>
      <span className={styles.name}>{baseName(dir)}</span>
      {/* 信任是常态，不用一直写；读屏仍念得到 */}
      {trusted ? (
        <span className={styles.srOnly}>已信任</span>
      ) : (
        <span className={styles.trust}>
          <Mark kind="none" />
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
 * 项目菜单：对项目做的事（信任、打开工程文件、导出、更换、关闭）和退到需要时才看的工程状态、插件。
 * 用原生 popover：点外面、按 Esc 就收起，键盘顺序接在项目按钮后面。
 */
export function ProjectMenu({
  dir,
  trusted,
  change,
  actions,
  host,
  board,
  onAuthorize,
  onOpenPage,
}: {
  dir: string;
  trusted: boolean;
  change: (leaving: Leaving, action: () => Promise<ProjectView | null>) => void;
  actions: ProjectActions;
  host: HostView;
  board: ChatBoard | null;
  onAuthorize: (pluginId: string) => void;
  onOpenPage: (uri: string) => void;
}) {
  const snapshot = board?.snapshot ?? null;
  const open = openLabel(snapshot?.plugins);
  // 先收起菜单再做事：焦点回到顶栏的项目按钮，接着弹的对话框关掉时才有地方回（docs/PITFALLS/desktop.md）
  const closing = (act: () => void) => () => {
    document.getElementById(PROJECT_MENU_ID)?.hidePopover();
    act();
  };
  return (
    <section id={PROJECT_MENU_ID} popover="auto" className={styles.menu} aria-label="项目">
      <header className={styles.menuHead}>
        <h2 className={styles.menuName}>{baseName(dir)}</h2>
        <p className={styles.path}>{dir}</p>
        <p className={styles.trust}>
          <Mark kind={trusted ? "pass" : "none"} />
          {trusted ? "已信任" : "只读"}
        </p>
      </header>
      <div className={styles.menuActions}>
        {trusted ? (
          <button
            type="button"
            className={styles.item}
            onClick={closing(() => change("readonly", () => window.nexteda.project.setTrusted(false)))}
          >
            改为只读
          </button>
        ) : (
          <button type="button" className={styles.item} onClick={closing(() => actions.setTrustAsked(true))}>
            信任此项目
          </button>
        )}
        {open && (
          <button type="button" className={styles.item} onClick={closing(() => actions.setPicking(true))}>
            {open}
          </button>
        )}
        <button
          type="button"
          className={styles.item}
          disabled={actions.exportBusy}
          onClick={closing(actions.exportBundle)}
        >
          导出交付包
        </button>
        <button
          type="button"
          className={styles.item}
          onClick={closing(() => change("switch", () => window.nexteda.project.open()))}
        >
          换一个项目文件夹
        </button>
        <button
          type="button"
          className={styles.item}
          onClick={closing(() => change("close", () => window.nexteda.project.close()))}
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
          <Plugins
            plugins={snapshot.plugins}
            onAuthorize={(id) => closing(() => onAuthorize(id))()}
            onOpenPage={(uri) => closing(() => onOpenPage(uri))()}
          />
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
  onOpenPage,
}: {
  plugins: BoardPlugin[];
  onAuthorize: (pluginId: string) => void;
  onOpenPage: (uri: string) => void;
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
              {kindLabel(p.kind)} · {p.vouched}
              {p.authorized === true ? " · 已授权" : ""}
            </p>
            {p.authorized === false && <p className={styles.quiet}>还没有授权：授权后助手才能用它的工具。</p>}
          </div>
          {p.pages?.map((page) => (
            <button
              key={page.uri}
              type="button"
              className={styles.outlined}
              onClick={() => onOpenPage(page.uri)}
            >
              打开「{page.title}」
            </button>
          ))}
          {/* 排在最后，各行对齐在行尾 */}
          {p.authorized === false && (
            <button
              type="button"
              className={styles.outlined}
              data-authorize
              onClick={() => onAuthorize(p.id)}
            >
              授权
            </button>
          )}
        </li>
      ))}
    </ul>
  );
}
