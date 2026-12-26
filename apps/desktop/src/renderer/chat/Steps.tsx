import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import styles from "./Chat.module.css";
import type { AgentPart } from "./chat-state";
import { ToolCall } from "./ToolCall";
import { spent, stepsVerb } from "./tool-summary";

type Tool = Extract<AgentPart, { type: "tool" }>;

/** 挨着的几步工具调用。做着的时候一步步列出来；做完收成一行「画图用了 X 分 X 秒，共 N 步」，点开看每一步 */
export function Steps({ tools, live, asking }: { tools: Tool[]; live: boolean; asking: boolean }) {
  // 中间插进一句提示会把一串步分成两段：前一段里还有在做的（比如子助手没回来），也不能先收起来
  const running = tools.some((t) => !t.result && !t.blocked && !t.stopped);
  if (tools.length === 1 || live || running)
    return (
      <ul className={styles.steps}>
        {tools.map((t) => (
          <li key={t.callId}>
            <ToolCall tool={t} asking={asking} />
          </li>
        ))}
      </ul>
    );
  const starts = tools.flatMap((t) => t.startedAt ?? []);
  const ends = tools.flatMap((t) => t.endedAt ?? []);
  const time =
    starts.length > 0 && ends.length > 0 ? spent(Math.max(...ends) - Math.min(...starts)) : undefined;
  // 收起来也不能把没做成的藏掉
  const bad = tools.filter((t) => t.blocked || t.result?.isError).length;
  const verb = stepsVerb(tools);
  return (
    <details className={styles.tool}>
      <summary className={`${styles.line} ${styles.toolHead}`}>
        <span className={styles.chevron}>
          <Icon glyph={chevronRight} size={20} decorative />
        </span>
        <span className={styles.toolText}>
          {time ? `${verb}用了 ${time}，共 ${tools.length} 步` : `做了 ${tools.length} 步`}
          {bad > 0 && (
            <span className={styles.toolBad}>
              <Mark kind="fail" />
              {bad} 步没做成
            </span>
          )}
        </span>
      </summary>
      <ol className={styles.stepList}>
        {tools.map((t) => (
          <li key={t.callId}>
            <ToolCall tool={t} />
          </li>
        ))}
      </ol>
    </details>
  );
}
