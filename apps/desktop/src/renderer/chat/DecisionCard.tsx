import { useEffect, useRef, useState } from "react";
import type { DecisionDiff, DiffImage } from "../../shared/agent-protocol";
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

/** `data:` 地址只由这两种图片格式拼出，渲染图放进 `<img>` 里不会执行脚本、也不会再去加载别的东西 */
const IMAGE_MIME = new Set(["image/svg+xml", "image/png"]);
const BASE64 = /^[A-Za-z0-9+/]+={0,2}$/;

export function imageSrc(image: DiffImage): string | undefined {
  return IMAGE_MIME.has(image.mime) && BASE64.test(image.data)
    ? `data:${image.mime};base64,${image.data}`
    : undefined;
}

function DiffFigure({ image, caption }: { image: DiffImage | undefined; caption: string }) {
  const src = image ? imageSrc(image) : undefined;
  return (
    <figure className={styles.diffFigure}>
      {image && src ? (
        <img className={styles.diffImage} src={src} alt={`${caption}的原理图渲染图`} />
      ) : (
        <div className={`${styles.diffImage} ${styles.diffNoImage}`}>没有{caption}渲染图</div>
      )}
      <figcaption>{caption}</figcaption>
    </figure>
  );
}

/** 转正卡上的「改了什么」：语义 Diff 用普通话写，改前改后渲染图并排；没有的部分照实说 */
function DiffView({ diff }: { diff: DecisionDiff }) {
  // 对话栏窄，并排时每张图只有一半宽；要看细节就上下排，每张占满一行
  const [stacked, setStacked] = useState(false);
  const hasImages = diff.before !== undefined || diff.after !== undefined;
  return (
    <div className={styles.diff}>
      <h4 className={styles.diffHeading}>改了什么（嘉立创改图工具回读）</h4>
      {diff.sections.length > 0 ? (
        <dl className={styles.diffList}>
          {diff.sections.map((s) => (
            <div key={s.title} className={styles.diffRow}>
              <dt>{s.title}</dt>
              <dd>
                {s.lines.map((line) => (
                  <span key={line}>{line}</span>
                ))}
              </dd>
            </div>
          ))}
        </dl>
      ) : diff.applies > 0 ? (
        <p className={styles.line}>改图没有改动器件、网络或过孔。</p>
      ) : null}
      {hasImages ? (
        <>
          <div className={stacked ? styles.diffImagesStacked : styles.diffImages}>
            <DiffFigure image={diff.before} caption="改前" />
            <DiffFigure image={diff.after} caption="改后" />
          </div>
          <button type="button" className={styles.textButton} onClick={() => setStacked(!stacked)}>
            {stacked ? "并排对照" : "上下排开，看大图"}
          </button>
        </>
      ) : null}
      {diff.notes.map((note) => (
        <p key={note} className={styles.line}>
          {note}
        </p>
      ))}
    </div>
  );
}

/** 已知的宿主确认：标题写要做什么（人话），一句话说明后果；动作名这类技术说法只留在「技术细节」里 */
const KNOWN_ACTIONS: Record<string, { title: string; lead: string }> = {
  workspace_promote_workcopy: {
    title: "把改动写回你的工程",
    lead: "助手在工作副本里改好了，现在要写回你的工程文件。写回前会再核对一次，文件和技术细节里写的不一致就不写。",
  },
  workspace_reclaim_from_user: {
    title: "收回控制权，让助手继续改",
    lead: "你手改期间的改动会成为新的起点；之前给过的同意全部作废。",
  },
  plugins_verify_tool_pins: {
    title: "授权插件的工具",
    lead: "同意后助手才能使用这个插件的工具。技术细节里是插件声明的全部工具说明，请确认你认可它们。",
  },
};

/** 卡片标题和一句说明；不认识的动作退回「类别：动作名」 */
export function cardText(decision: Pick<Decision, "category" | "action">): { title: string; lead?: string } {
  return (
    KNOWN_ACTIONS[decision.action] ?? { title: `${CATEGORY_TITLE[decision.category]}：${decision.action}` }
  );
}

/**
 * 决策卡：要用户拿主意的事。只有这张卡带框（design/设计.md 7.2.5）；回答后退成一行结果，不删。
 * 先说人话：标题写要做什么，接着是「改了什么」和前后对比图；宿主或运行时按真实改动生成的原文
 * （路径、校验值、授权轮次）一个字不改，收在「技术细节」里——用户的同意绑定的就是这份原文。
 * 卡片比对话栏高时，正文在卡内滚动，「拒绝」「同意」始终在卡的底部看得见。
 */
export function DecisionCard({
  decision,
  onDecide,
}: {
  decision: Decision;
  onDecide: (approved: boolean) => void;
}) {
  const { title, lead } = cardText(decision);
  const card = useRef<HTMLElement>(null);
  const pending = decision.state === "pending";
  // 卡片出现时、展开技术细节后卡变高：把整张卡（连同底部的按钮）滚进对话栏，不用用户去找
  const keepInView = () => card.current?.scrollIntoView({ block: "nearest" });
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在卡出现（变成待答）时滚一次
  useEffect(() => {
    if (pending) keepInView();
  }, [pending]);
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
  const diff = decision.diff;
  // 有改动说明或对比图就先让人看那个，原文收起；否则原文就是唯一的说明，默认展开
  const plainFirst = diff !== undefined && (diff.sections.length > 0 || diff.before || diff.after);
  return (
    <section ref={card} className={styles.decision} aria-label={title} data-pending-decision="">
      <div className={styles.decisionScroll}>
        <h3 className={styles.decisionTitle}>{title}</h3>
        {lead ? <p className={styles.decisionLead}>{lead}</p> : null}
        {diff ? <DiffView diff={diff} /> : null}
        <details className={styles.technical} open={!plainFirst} onToggle={keepInView}>
          <summary className={styles.technicalSummary}>
            技术细节：宿主给的原文（路径、校验值、授权轮次）
          </summary>
          <p className={styles.technicalNote}>你点「同意」，同意的就是下面这份原文，一个字没改。</p>
          <pre className={styles.decisionBody}>{decision.summary}</pre>
        </details>
      </div>
      <div className={styles.decisionFooter}>
        <p className={styles.line}>同意就照这样执行；拒绝则不执行，助手会收到被拒绝的结果。</p>
        <div className={styles.decisionActions}>
          <button type="button" className={styles.outlined} onClick={() => onDecide(false)}>
            拒绝
          </button>
          <button type="button" className={styles.solid} onClick={() => onDecide(true)}>
            同意
          </button>
        </div>
      </div>
    </section>
  );
}
