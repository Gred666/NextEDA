import { Mark } from "../Mark";
import styles from "./Chat.module.css";
import type { AgentPart } from "./chat-state";

type Decision = Extract<AgentPart, { type: "decision" }>;

const CATEGORY_TITLE: Record<Decision["category"], string> = {
  native_eda_write: "写入原生 EDA 工程",
  external_network_upload: "把内容发到外部",
  destructive_file_op: "删除或覆盖文件",
  account_order_payment: "账号、下单或付款",
};

/** 有些宿主工具的动作名不是「删除或覆盖」，类别只是借用的：直接写它真正在做的事 */
const ACTION_TITLE: Record<string, string> = {
  plugins_verify_tool_pins: "授权插件的工具（同意后助手才能用它）",
};

/**
 * 决策卡：要用户拿主意的事。只有这张卡带框（design/设计.md 7.2.5）；回答后退成一行结果，不删。
 * 说明文字是宿主或运行时按真实改动生成的，原样给人看。
 */
export function DecisionCard({
  decision,
  onDecide,
}: {
  decision: Decision;
  onDecide: (approved: boolean) => void;
}) {
  const title = ACTION_TITLE[decision.action] ?? `${CATEGORY_TITLE[decision.category]}：${decision.action}`;
  if (decision.state !== "pending") {
    const text = {
      approved: `你同意了：${title}`,
      declined: `你拒绝了，没有执行：${title}`,
      expired: `已失效，没有执行：${title}`,
    }[decision.state];
    return (
      <p className={styles.line}>
        <Mark kind={decision.state === "approved" ? "pass" : "off"} />
        {text}
      </p>
    );
  }
  return (
    <section className={styles.decision} aria-label={title}>
      <h3 className={styles.decisionTitle}>{title}</h3>
      <pre className={styles.decisionBody}>{decision.summary}</pre>
      <p className={styles.line}>同意就照这样执行；拒绝则不执行，助手会收到被拒绝的结果。</p>
      <div className={styles.decisionActions}>
        <button type="button" className={styles.outlined} onClick={() => onDecide(false)}>
          拒绝
        </button>
        <button type="button" className={styles.solid} onClick={() => onDecide(true)}>
          同意
        </button>
      </div>
    </section>
  );
}
