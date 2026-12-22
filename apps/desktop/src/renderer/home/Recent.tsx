import type { RecentProject } from "../../shared/project";
import { Mark } from "../Mark";
import { baseName } from "../project/ProjectDialogs";
import styles from "./Home.module.css";
import { STATUS_TEXT, whenText } from "./recent-text";

export function Recent({
  projects,
  current,
  onPick,
  onOpen,
  onForget,
}: {
  projects: RecentProject[];
  /** 现在打开着的那个 */
  current: string | null;
  onPick: () => void;
  onOpen: (dir: string) => void;
  onForget: (dir: string) => void;
}) {
  const now = Date.now();
  return (
    <section className={styles.recent} aria-labelledby="recent-title">
      <header className={styles.recentHead}>
        <h2 id="recent-title" className={styles.recentTitle}>
          最近的项目
        </h2>
        <button type="button" className={styles.quiet} onClick={onPick}>
          打开项目文件夹
        </button>
      </header>
      {projects.length === 0 ? (
        <p className={styles.none}>还没有打开过项目。</p>
      ) : (
        <ul className={styles.list}>
          {projects.map((p) => (
            <li key={p.dir}>
              <Row
                project={p}
                open={p.dir === current}
                when={whenText(p.at, now)}
                onOpen={onOpen}
                onForget={onForget}
              />
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function Row({
  project,
  open,
  when,
  onOpen,
  onForget,
}: {
  project: RecentProject;
  /** 现在打开着的就是它 */
  open: boolean;
  when: string;
  onOpen: (dir: string) => void;
  onForget: (dir: string) => void;
}) {
  const name = baseName(project.dir);
  const label = (
    <span className={styles.name} title={project.dir}>
      {name}
    </span>
  );
  if (project.missing) {
    return (
      <div className={styles.row}>
        {label}
        <span className={styles.missing}>
          <Mark kind="off" />
          文件夹不在了，移走或删掉了
        </span>
        <button
          type="button"
          className={styles.quiet}
          aria-label={`从最近的项目里移除 ${name}`}
          onClick={() => onForget(project.dir)}
        >
          移除
        </button>
      </div>
    );
  }
  const status = STATUS_TEXT[project.status];
  const rest = (
    <>
      {label}
      <span className={styles.state}>
        {open ? (project.status === "new" ? "现在打开着" : `现在打开着 · ${status}`) : status}
      </span>
      <span className={styles.when}>{when}</span>
    </>
  );
  // 已经打开着的没有地方可去，不做成按钮
  return open ? (
    <div className={styles.row} aria-current="true">
      {rest}
    </div>
  ) : (
    <button type="button" className={`${styles.row} ${styles.pick}`} onClick={() => onOpen(project.dir)}>
      {rest}
    </button>
  );
}
