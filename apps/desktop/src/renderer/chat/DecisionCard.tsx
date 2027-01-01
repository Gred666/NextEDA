import { Fragment } from "react";
import type { DecisionDiff, DiffImage } from "../../shared/agent-protocol";
import styles from "./Chat.module.css";
import type { AgentPart } from "./chat-state";
import { experienceList } from "./host-confirm";
import { Refs } from "./Markdown";

type Decision = Extract<AgentPart, { type: "decision" }>;

const CATEGORY_TITLE: Record<Decision["category"], string> = {
  // 也用在 `rm -rf`、`git reset --hard` 上：不知道里面有没有工程，所以说「可能」
  native_eda_write: "可能改动或删掉工程文件",
  external_network_upload: "把内容发到外部",
  destructive_file_op: "删除或覆盖文件",
  account_order_payment: "账号、下单或付款",
  // 宿主要问、运行时还没归类的：不猜它是哪一类
  host_confirmation: "需要你确认",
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

/** 没有说明的文件最多列几个 */
const MAX_UNTOLD = 8;

/** 改了什么，一次一段，写明是哪个插件说的 */
function Changes({ diff }: { diff: DecisionDiff }) {
  const { changes, now, untold } = diff;
  const files = untold.slice(0, MAX_UNTOLD).join("、");
  return (
    <>
      {changes.map((change, i) => (
        // 顺序不变，只增不减：序号就是它的身份
        // biome-ignore lint/suspicious/noArrayIndexKey: 见上
        <Fragment key={i}>
          <h3 className={styles.decisionSource}>
            {changes.length > 1 ? `第 ${i + 1} 次改了什么` : "改了什么"}（{change.by} 说的）
          </h3>
          {change.lines.length === 0 ? (
            <p className={styles.decisionSource}>它没有说改了什么。</p>
          ) : (
            <ul className={styles.changes}>
              {change.lines.map((line) => (
                <li key={line}>
                  <Refs text={line} />
                </li>
              ))}
            </ul>
          )}
          {change.notes.map((note) => (
            <p key={note} className={styles.decisionSource}>
              {note}
            </p>
          ))}
        </Fragment>
      ))}
      {now.length > 0 && <p className={styles.decisionSource}>改完以后：{now.join("；")}。</p>}
      {untold.length > 0 && (
        <p className={styles.decisionSource}>
          {changes.length > 0 ? "另有" : "有"} {untold.length} 个文件的改动没有说明：{files}
          {untold.length > MAX_UNTOLD ? " 等" : ""}。
        </p>
      )}
    </>
  );
}

/** 已知的宿主确认：标题写要做什么（人话）和后果；动作名这类技术说法只留在「技术细节」里 */
const KNOWN_ACTIONS: Record<string, { title: string; lead: string; approve?: string }> = {
  workspace_promote_workcopy: {
    title: "把改动写进你的工程",
    lead: "不同意的话，工程保持原样。写入前会再核对一次，文件和技术细节里写的不一致就不写。",
    approve: "同意写入",
  },
  workspace_reclaim_from_user: {
    title: "收回控制权，让助手继续改",
    lead: "你手改期间的改动会成为新的起点；之前给过的同意全部作废。",
  },
  workspace_confirm_signer: {
    title: "这位同事签的结论算不算数",
    lead: "同意前请和本人核对技术细节里的密钥编号：名字是谁都能填的。不同意的话，这些结论照旧标成「没确认」。",
  },
  plugins_verify_tool_pins: {
    title: "授权插件的工具",
    lead: "同意后助手才能使用这个插件的工具。技术细节里是插件声明的全部工具说明，请确认你认可它们。",
  },
  plugins_set_program: {
    title: "插件要用的程序在哪",
    lead: "程序以你的身份运行，你能做的它都能做。技术细节里是它的完整路径，确定是你装的那个再同意。",
  },
};

/**
 * 卡片标题、后果和同意按钮上的字；不认识的动作退回「类别：动作名」，没归类的宿主确认只说「需要你确认」
 */
export function cardText(decision: Pick<Decision, "category" | "action" | "summary">): {
  title: string;
  lead?: string;
  approve?: string;
} {
  const list = experienceList(decision.action, decision.summary);
  if (list) return { title: list.title, approve: list.approve };
  const known = KNOWN_ACTIONS[decision.action];
  if (known) return known;
  const kind = CATEGORY_TITLE[decision.category];
  return { title: decision.category === "host_confirmation" ? kind : `${kind}：${decision.action}` };
}

/** 卡上问的那一句 */
export function question(decision: Pick<Decision, "category" | "action" | "summary">): string {
  const { title } = cardText(decision);
  return decision.action === "workspace_promote_workcopy" ? `${title}？` : title;
}

/**
 * 决定卡：要用户拿主意的事，固定在输入框上方（design/设计.md 12.9）。
 * 一句问题、改了什么、两个按钮；宿主或运行时按真实改动生成的原文（路径、校验值、授权轮次）
 * 一个字不改，收在「技术细节」里——用户的同意绑定的就是这份原文。内容长了在卡内滚动，按钮不动。
 */
export function DecisionCard({
  decision,
  shownBeside,
  notBefore = 0,
  onDecide,
}: {
  decision: Decision;
  /** 改前改后图已经在右边，卡里不再放缩略图 */
  shownBeside: boolean;
  /** 上一张卡刚答完的话，这个时刻之前的「同意」不算：连点两下不能把下一张也点掉 */
  notBefore?: number;
  onDecide: (approved: boolean) => void;
}) {
  const { title, lead, approve } = cardText(decision);
  const diff = decision.diff;
  const list = experienceList(decision.action, decision.summary);
  // 有改动清单、图或排好的条目就先让人看那个，原文收起；否则原文就是唯一的说明，默认展开
  const plainFirst =
    list !== undefined || (diff !== undefined && (diff.changes.length > 0 || diff.before || diff.after));
  return (
    <section className={styles.decision} aria-label={title} data-decision="">
      <div className={styles.decisionScroll}>
        <h2 className={styles.decisionTitle}>{question(decision)}</h2>
        {diff && <Changes diff={diff} />}
        {list && <p className={styles.decisionLead}>{list.lead}</p>}
        {list && (
          <ul className={styles.entries}>
            {list.items.map((item) => (
              <li key={item.text}>
                {item.text}
                {item.sub.map((line) => (
                  <span key={line} className={styles.subLine}>
                    {line}
                  </span>
                ))}
              </li>
            ))}
          </ul>
        )}
        {!shownBeside && (diff?.before || diff?.after) ? (
          <div className={styles.diffImages}>
            <DiffFigure image={diff.before} caption="改前" />
            <DiffFigure image={diff.after} caption="改后" />
          </div>
        ) : null}
        {diff?.missing.map((note) => (
          <p key={note} className={styles.decisionSource}>
            {note}
          </p>
        ))}
        <p className={styles.decisionSource}>
          {list ? (list.note ?? "不同意就不写。") : (lead ?? "不同意就不执行，助手会收到被拒绝的结果。")}
        </p>
        <details className={styles.technical} open={!plainFirst}>
          <summary className={styles.technicalSummary}>技术细节，你同意的就是这份原文</summary>
          <p className={styles.decisionSource}>宿主给的原文（路径、校验值、授权轮次），一个字没改。</p>
          <pre className={styles.decisionBody}>{decision.summary}</pre>
        </details>
      </div>
      <div className={styles.decisionActions}>
        <button type="button" className={styles.outlined} onClick={() => onDecide(false)}>
          不同意
        </button>
        <button
          type="button"
          className={styles.solid}
          onClick={() => performance.now() >= notBefore && onDecide(true)}
        >
          {approve ?? "同意"}
        </button>
      </div>
    </section>
  );
}
