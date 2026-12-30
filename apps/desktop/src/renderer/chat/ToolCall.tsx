import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import styles from "./Chat.module.css";
import type { AgentPart } from "./chat-state";
import { Signal } from "./Signal";
import { summarizeTool, type ToolState } from "./tool-summary";

/**
 * 一次工具调用：一句话说做了什么、对哪个文件、结果如何；点开看参数和结果的原文。
 * 用原生 `<details>`（WAI-ARIA 的 disclosure 模式）：键盘、读屏都是现成的。
 */
export function ToolCall({
  tool,
  asking = false,
  decision,
}: {
  tool: Extract<AgentPart, { type: "tool" }>;
  /** 这一步问过你：问的什么、怎么答的、后来做成没有，合成这一行 */
  decision?: Decided | undefined;
  /** 这一轮有决定卡开着：没返回的调用是在等你，不转圈 */
  asking?: boolean;
}) {
  const summary = summarizeTool(tool);
  const waits = asking && summary.state === "running";
  const action = summary.action;
  const state = waits ? "waiting" : summary.state;
  // 「等你决定」写在问它的那一行，这里只是不再转圈
  const outcome = waits ? "" : summary.outcome;
  const hasDetail = tool.input.trim() !== "" || tool.result !== undefined;
  const head = (
    <>
      <span className={styles.chevron}>
        <Icon glyph={chevronRight} size={20} decorative />
      </span>
      {/* 动作和结果在同一段文字里换行：窄窗口上不会把箭头、动作、结果拆成三行 */}
      {decision ? (
        <Asked decision={decision} state={summary.state} />
      ) : (
        <span className={styles.toolText}>
          <span className={styles.toolAction}>{action}</span>
          {state === "running" && !tool.stopped && <Signal />}
          {(state === "failed" || state === "blocked") && <Mark kind="fail" />}
          {outcome && <span className={styles.toolOutcome}>{outcome}</span>}
        </span>
      )}
    </>
  );
  // 没有可看的详情（参数是空的、结果还没回来）就不做成可展开的
  if (!hasDetail) return <p className={`${styles.line} ${styles.toolHead}`}>{head}</p>;
  return (
    <details className={styles.tool}>
      <summary className={`${styles.line} ${styles.toolHead}`}>{head}</summary>
      <div className={styles.toolDetail}>
        {/* 上面那句话是插件自己写的；这里写明是哪个插件的哪个工具 */}
        {tool.title && (
          <>
            <span className={styles.detailLabel}>工具</span>
            <pre className={styles.detailBody}>{tool.name}</pre>
          </>
        )}
        {tool.input.trim() !== "" && tool.input.trim() !== "{}" && (
          <>
            <span className={styles.detailLabel}>参数</span>
            <pre className={styles.detailBody}>{tool.input}</pre>
          </>
        )}
        {tool.blocked && (
          <>
            <span className={styles.detailLabel}>拦截原因</span>
            <pre className={styles.detailBody}>{tool.blocked}</pre>
          </>
        )}
        {tool.result && (
          <>
            <span className={styles.detailLabel}>{tool.result.isError ? "错误" : "结果"}</span>
            <pre className={styles.detailBody}>{tool.result.text || "（没有内容）"}</pre>
          </>
        )}
      </div>
    </details>
  );
}

/** 决定卡在对话里留下的话 */
export const DECIDED = {
  pending: { mark: "none", text: "等你决定" },
  approved: { mark: "pass", text: "你同意了" },
  declined: { mark: "off", text: "你拒绝了，没有执行" },
  expired: { mark: "off", text: "已失效，没有执行" },
} as const;

export interface Decided {
  state: keyof typeof DECIDED;
  title: string;
  /** 这一轮还在跑：同意了、还没结果的是正在做 */
  live: boolean;
}

/** 同意了的接着说做成没有；不同意和失效的本来就没执行 */
function Asked({ decision, state }: { decision: Decided; state: ToolState }) {
  const said = DECIDED[decision.state];
  const approved = decision.state === "approved";
  const failed = approved && (state === "failed" || state === "blocked");
  const running = approved && state === "running";
  return (
    <span className={styles.toolText}>
      <Mark kind={failed ? "fail" : said.mark} />
      <span className={styles.toolAction}>
        {said.text}：{decision.title}
      </span>
      {running && decision.live && <Signal />}
      {approved && (
        <span className={styles.toolOutcome}>
          {failed ? "没做成" : !running ? "做完了" : decision.live ? "正在做" : "停下时还没有结果"}
        </span>
      )}
    </span>
  );
}
