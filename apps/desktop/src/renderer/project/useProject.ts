import { useCallback, useEffect, useState } from "react";
import type { ProjectView } from "../../shared/project";

/** 打开的项目和对它的信任：读一次，之后的改动都经 `run` 过一遍主进程，结果回来再换 */
export function useProject() {
  const [project, setProject] = useState<ProjectView | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    window.nexteda.project.get().then(
      (view) => alive && setProject(view),
      (e: unknown) => alive && setError(String(e)),
    );
    return () => {
      alive = false;
    };
  }, []);

  const run = useCallback(async (action: () => Promise<ProjectView | null>) => {
    setError(null);
    try {
      const view = await action();
      if (view) setProject(view);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }, []);

  return { project, error, run };
}
