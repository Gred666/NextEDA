import { useState } from "react";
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

function imageSrc(image: DiffImage): string | undefined {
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
      {decision.diff ? <DiffView diff={decision.diff} /> : null}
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
