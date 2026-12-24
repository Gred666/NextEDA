import type { BoardEvidence, ChatBoard, CheckRun } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import { clock, PROJECT_MENU_ID } from "../project/ProjectMenu";
import { useSheetFocus } from "../sheet/focus";
import { checkSummary } from "./rows";
import styles from "./Stage.module.css";
import type { StageTab } from "./useStageTab";

/**
 * 右下角的图签：学图纸的标题栏，每格能点。只放读得到的数：版本和尺寸现在没有来源，不写。
 */
export function TitleBlock({
  board,
  runs,
  hasProject,
  onPick,
}: {
  board: ChatBoard | null;
  runs: CheckRun[];
  hasProject: boolean;
  onPick: (tab: StageTab) => void;
}) {
  const parts = useSheetFocus((s) => s.drawn.length);
  const evidence: BoardEvidence[] = board?.snapshot?.evidence ?? [];
  const checks = checkSummary(evidence, runs);
  const at = board?.snapshot?.at;
  return (
    <div className={styles.titleBlock}>
      {parts > 0 && (
        <button type="button" onClick={() => onPick("bom")}>
          <small>器件</small>
          {parts} 个
        </button>
      )}
      <button type="button" onClick={() => onPick("chk")}>
        <small>检查</small>
        <span className={checks.attention ? styles.attention : undefined}>{checks.text}</span>
      </button>
      {/* 读回来的时间：点开项目菜单看工程状态 */}
      {hasProject && (board?.error || at !== undefined) && (
        <button type="button" popoverTarget={PROJECT_MENU_ID}>
          <small>读回</small>
          {board?.error ? (
            <span className={styles.attention} title={explainProblem(board.error).text}>
              读不到最新状态
            </span>
          ) : (
            clock(at as number)
          )}
        </button>
      )}
    </div>
  );
}
