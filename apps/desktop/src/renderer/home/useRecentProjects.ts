import { useCallback, useEffect, useRef, useState } from "react";
import type { ProjectView, RecentProject, RecentStatus } from "../../shared/project";

/**
 * 首页摆的项目：换了当前项目就重读；首页露出来时也重读（目录可能被挪走了）。
 * 顺手把当前项目的对话状态记下来。换项目的那一下只记基准、不上报：这时的状态还是上一个项目的。
 */
export function useRecentProjects(project: ProjectView | null, status: RecentStatus | null, home: boolean) {
  const [recent, setRecent] = useState<RecentProject[]>([]);
  const dir = project?.dir ?? null;
  const reload = useCallback(() => {
    window.nexteda.project.recent().then(setRecent, () => setRecent([]));
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: 换项目、回到首页时列表变了
  useEffect(reload, [reload, dir, home]);

  const last = useRef({ dir, status });
  useEffect(() => {
    const before = last.current;
    last.current = { dir, status };
    if (dir && status && before.dir === dir && before.status !== status) {
      void window.nexteda.project.noteStatus(dir, status);
    }
  }, [dir, status]);

  const forget = useCallback((target: string) => {
    window.nexteda.project.forget(target).then(setRecent, () => {});
  }, []);

  return { recent, reload, forget };
}
