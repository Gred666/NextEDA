import type { ChatBoard } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import type { HostView } from "../board/labels";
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
 * 项目菜单：只放对项目做的事（信任、在嘉立创打开、授权插件、导出、更换、关闭）和文件夹位置。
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
  // 授权过插件工具才能用；没授权的给一个动作，别的插件的事归插件页
  const waiting = board?.snapshot?.plugins.filter((p) => p.authorized === false) ?? [];
  const problem = problemText(host, board);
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
        {waiting.map((p) => (
          <button
            {...close}
            key={p.id}
            type="button"
            className={styles.item}
            onClick={() => onAuthorize(p.id)}
          >
            授权「{p.name}」
          </button>
        ))}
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
      {problem && (
        <p className={styles.exportLine} role="alert">
          <Mark kind="fail" />
          {problem}
        </p>
      )}
      <Technical detail={board?.error ? explainProblem(board.error).detail : undefined} />
    </section>
  );
}

/** 只在读不到工程时说一句；读得到就没什么要说的 */
function problemText(host: HostView, board: ChatBoard | null): string | null {
  if (host.state === "failed") return `没能读取这个项目。${explainProblem(host.message).text}`;
  if (host.state === "none") return "没有找到读取工程的程序，请重新安装。";
  if (host.state === "stopped") return "助手已退出，读不到工程。";
  if (board?.error && board.snapshot)
    return `读不到最新状态，显示的是 ${clock(board.snapshot.at)} 的。${explainProblem(board.error).text}`;
  return null;
}

export const clock = (at: number) => new Date(at).toLocaleTimeString("zh-CN", { hour12: false });
