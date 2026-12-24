import type { RecentProject } from "../../shared/project";
import { Mark } from "../Mark";
import { baseName } from "../project/ProjectDialogs";
import styles from "./Home.module.css";
import { STATUS_TEXT, whenText } from "./recent-text";

export function Recent({
  projects,
  current,
  onResume,
  onOpen,
  onForget,
}: {
  projects: RecentProject[];
  /** 现在打开着的那个 */
  current: string | null;
  /** 现在打开着的那个有对话可回时给 */
  onResume?: (() => void) | undefined;
  onOpen: (dir: string) => void;
  onForget: (dir: string) => void;
}) {
  const now = Date.now();
  if (projects.length === 0) return null;
  // 一张图都没有时不空出放图的那一行
  const pictured = projects.some((p) => p.drawing);
  return (
    <section className={styles.boards} aria-labelledby="boards-title">
      <h2 id="boards-title" className={styles.srOnly}>
        我的板子
      </h2>
      <ul className={styles.list}>
        {projects.map((p) => (
          <li key={p.dir}>
            <Board
              project={p}
              pictured={pictured}
              open={p.dir === current}
              when={whenText(p.at, now)}
              onResume={onResume}
              onOpen={onOpen}
              onForget={onForget}
            />
          </li>
        ))}
      </ul>
    </section>
  );
}

function Board({
  project,
  pictured,
  open,
  when,
  onResume,
  onOpen,
  onForget,
}: {
  project: RecentProject;
  pictured: boolean;
  /** 现在打开着的就是它 */
  open: boolean;
  when: string;
  onResume?: (() => void) | undefined;
  onOpen: (dir: string) => void;
  onForget: (dir: string) => void;
}) {
  const name = baseName(project.dir);
  // 只写要人知道的事：答完了、还没聊过不用说
  const status =
    project.status === "new" || project.status === "answered" ? null : STATUS_TEXT[project.status];
  const body = (
    <>
      {pictured && (
        <span className={styles.picture}>
          {project.drawing && <img src={project.drawing} alt="" draggable={false} />}
        </span>
      )}
      <span className={styles.name} title={project.dir}>
        {name}
      </span>
      {project.missing ? (
        <span className={styles.missing}>
          <Mark kind="off" />
          文件夹不在了，移走或删掉了
        </span>
      ) : (
        <span className={styles.state}>
          {[open && "现在打开着", status, when].filter(Boolean).join(" · ")}
        </span>
      )}
    </>
  );
  if (project.missing) {
    return (
      <div className={styles.board}>
        {body}
        <button
          type="button"
          className={styles.quiet}
          aria-label={`从我的板子里移除 ${name}`}
          onClick={() => onForget(project.dir)}
        >
          移除
        </button>
      </div>
    );
  }
  // 已经打开着、也没有对话可回的，没有地方可去，不做成按钮
  const go = open ? onResume : () => onOpen(project.dir);
  return go ? (
    <button
      type="button"
      className={`${styles.board} ${styles.pick}`}
      aria-current={open || undefined}
      onClick={go}
    >
      {body}
    </button>
  ) : (
    <div className={styles.board} aria-current="true">
      {body}
    </div>
  );
}
