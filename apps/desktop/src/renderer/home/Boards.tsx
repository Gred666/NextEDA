import { type ReactNode, useEffect, useState } from "react";
import type { RecentProject, RecentStatus } from "../../shared/project";
import { imageSrc } from "../chat/DecisionCard";
import { Mark } from "../Mark";
import { baseName } from "../project/ProjectDialogs";
import styles from "./Home.module.css";
import { statusText, whenText } from "./recent-text";
import { drawnAt, ROOM, rulerOf, type Size, sharedScale, sizeOf } from "./scale";

/** 还没读到是 undefined，没画过是 null */
type Look = { src: string; size: Size | null; paper?: true } | null | undefined;

/** 还没有图时那个虚线框 */
const BLANK: Size = { width: 248, height: 136 };

/** 我的板子：画过的按同一比例摆出做好的样子，只有原理图的摆图纸，没画过的是虚线框（design/设计.md 14.9） */
export function Boards({
  projects,
  current,
  live,
  onOpen,
  onBack,
  onForget,
}: {
  projects: RecentProject[];
  /** 现在打开着的那个 */
  current: string | null;
  /** 它这会儿的状态；还没聊过是 null */
  live: RecentStatus | null;
  onOpen: (dir: string) => void;
  /** 回到打开着的那个；它还什么都没有、没有地方可回时不给 */
  onBack: (() => void) | undefined;
  onForget: (dir: string) => void;
}) {
  const looks = useLooks(projects);
  const now = Date.now();
  const sizes = projects.flatMap(({ dir }) => {
    const look = looks.get(dir);
    return look && !look.paper ? [look.size] : [];
  });
  const shared = sharedScale(sizes);
  return (
    <section className={styles.boards} aria-label="我的板子">
      <ul className={styles.list}>
        {projects.map((project) => {
          const look = looks.get(project.dir);
          const open = project.dir === current;
          const go = open ? onBack : () => onOpen(project.dir);
          return (
            <li key={project.dir} className={styles.item} aria-current={open || undefined}>
              <Tile go={project.missing ? undefined : go} title={project.dir}>
                {/* 先念名字；样式把图排到最上面 */}
                <span className={styles.name}>{baseName(project.dir)}</span>
                {!project.missing && (
                  <span className={styles.said}>
                    {[
                      open && "现在打开着",
                      (!open || live !== null || project.status !== "new") &&
                        statusText(project.status, open ? live : null),
                      !open && whenText(project.at, now),
                      shared === null && look?.size && millimetres(look.size),
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                )}
                <Thing
                  look={look}
                  at={look ? (drawnAt(look.size, shared) ?? ROOM) : BLANK}
                  gone={project.missing}
                />
              </Tile>
              {project.missing && (
                <span className={styles.missing}>
                  <Mark kind="off" />
                  文件夹不在了
                  <button
                    type="button"
                    className={styles.quiet}
                    aria-label={`从首页移除 ${baseName(project.dir)}`}
                    title="从首页移除，不动你的文件"
                    onClick={() => onForget(project.dir)}
                  >
                    移除
                  </button>
                </span>
              )}
            </li>
          );
        })}
      </ul>
      {shared !== null && (
        <p className={styles.ruler} role="img" aria-label={`比例尺：${rulerOf(shared)} mm`}>
          <i style={{ width: rulerOf(shared) * shared }} />
          {rulerOf(shared)} mm
        </p>
      )}
    </section>
  );
}

const millimetres = ({ width, height }: Size) => `${width.toFixed(1)} × ${height.toFixed(1)} mm`;

/** 没有地方可去的不做成按钮 */
function Tile({ go, title, children }: { go: (() => void) | undefined; title: string; children: ReactNode }) {
  return go ? (
    <button type="button" className={`${styles.tile} ${styles.pick}`} title={title} onClick={go}>
      {children}
    </button>
  ) : (
    <div className={styles.tile} title={title}>
      {children}
    </div>
  );
}

function Thing({ look, at, gone }: { look: Look; at: Size; gone: boolean }) {
  const faded = gone ? styles.gone : "";
  if (look)
    // 图是插件给的，放在 <img> 里：不跑脚本、不去外面取东西
    return (
      <img
        className={`${styles.thing} ${look.paper ? styles.paper : styles.board} ${faded}`}
        src={look.src}
        alt=""
        draggable={false}
        style={
          look.size ? { width: at.width, height: at.height } : { maxWidth: at.width, maxHeight: at.height }
        }
      />
    );
  return (
    <span
      className={`${styles.thing} ${look === null ? styles.blank : ""} ${faded}`}
      style={{ width: at.width, height: at.height }}
    >
      {look === null && "还没有图"}
    </span>
  );
}

/** 上一回读到的：从对话回到首页时先照它摆，不先空一下再排开 */
let lastRead: ReadonlyMap<string, Look> = new Map();

/** 每个项目上次画的图。列表重读一次就重取一次：刚画的要看得到。取齐了一起摆，免得比例来回变 */
function useLooks(projects: RecentProject[]): ReadonlyMap<string, Look> {
  const [looks, setLooks] = useState(lastRead);
  useEffect(() => {
    let current = true;
    const look = async ({ dir }: RecentProject): Promise<[string, Look]> => {
      const found = await window.nexteda.project.look(dir).catch(() => null);
      if (!found) return [dir, null];
      if ("sheet" in found) {
        const src = imageSrc(found.sheet);
        return [dir, src ? { src, size: null, paper: true } : null];
      }
      const src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(found.board)}`;
      return [dir, { src, size: sizeOf(found.board) }];
    };
    void Promise.all(projects.map(look)).then((all) => {
      if (!current) return;
      lastRead = new Map(all);
      setLooks(lastRead);
    });
    return () => {
      current = false;
    };
  }, [projects]);
  return looks;
}
