import { type FormEvent, type KeyboardEvent, useEffect, useLayoutEffect, useRef, useState } from "react";
import { progressActivity } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark, type MarkKind } from "../Mark";
import styles from "./Conversation.module.css";
import { answer, cancel, listen, running, send, useSession } from "./store";
import { type ApprovalView, type ItemView, open, type TurnView, waiting } from "./thread";

// 离底部不到这么多像素就算「在底部」，流式时跟着滚；用户往上翻了就不打扰
const STICK_PX = 24;
// 等了这么久还没动静，就把已等的秒数写出来（M3 progress indicators：超过 5 s 算长等待，要让人知道还在进行）
const LONG_WAIT_S = 5;

export function Conversation() {
  const bridge = window.nexteda.session;
  const thread = useSession((s) => s.thread);
  const scroller = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);

  useEffect(() => listen(bridge), [bridge]);

  // 布局后、绘制前滚，避免先画一帧没滚到底的
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && atBottom.current) el.scrollTop = el.scrollHeight;
  });

  const onScroll = (): void => {
    const el = scroller.current;
    if (el) atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < STICK_PX;
  };

  return (
    <div className={styles.conversation}>
      <div ref={scroller} className={styles.scroller} onScroll={onScroll}>
        <div role="log" aria-label="对话" className={styles.log}>
          {thread.dropped > 0 && <p className={styles.note}>更早的 {thread.dropped} 轮已从界面移除</p>}
          {thread.turns.map((turn) => (
            <Turn key={turn.seq} turn={turn} />
          ))}
        </div>
      </div>
      <Composer />
    </div>
  );
}

function Turn({ turn }: { turn: TurnView }) {
  return (
    <section className={styles.turn} aria-label="一轮对话">
      <p className={styles.input}>{turn.input}</p>
      {/* 审批卡插在它到来时的位置：先出方案，再审批，再出结果 */}
      {turn.items.slice(0, turn.approval?.after).map((item) => (
        <Item key={item.itemId} item={item} />
      ))}
      {turn.approval && <Approval approval={turn.approval} />}
      {turn.approval &&
        turn.items.slice(turn.approval.after).map((item) => <Item key={item.itemId} item={item} />)}
      {waiting(turn) && <Waiting />}
      <TurnStatus turn={turn} />
    </section>
  );
}

function Item({ item }: { item: ItemView }) {
  return (
    <div className={styles.item} aria-busy={item.status === "streaming"}>
      <p className={item.status === "streaming" ? `${styles.text} ${styles.streaming}` : styles.text}>
        {item.text}
      </p>
      {item.status === "cut" && <StatusLine mark="none" text="没输出完" />}
    </div>
  );
}

const DECIDED: Record<ApprovalView["status"], string> = {
  pending: "",
  allow: "你同意了",
  deny: "你拒绝了，没有改",
  void: "这一轮已结束，审批作废",
};

/**
 * 审批卡：标题是核心给的那句（改什么、改在哪都在里面），下面一句写两个按钮各自的后果（docs/协议.md：拒绝时跳过动作并结束该轮）。
 * 「同意」是墨色主按钮，放在尾端最外侧；「拒绝」是描边按钮，永远可点（M3 dialogs）。不弹对话框，留在对话流里。
 */
function Approval({ approval }: { approval: ApprovalView }) {
  const bridge = window.nexteda.session;
  const pending = approval.status === "pending";
  return (
    <section className={pending ? `${styles.approval} ${styles.pending}` : styles.approval} aria-label="审批">
      <p className={styles.summary}>{approval.summary}</p>
      {pending ? (
        <>
          <p className={styles.effect}>同意就照这样改；拒绝则不改，这一轮到此结束。</p>
          <div className={styles.actions}>
            <button
              type="button"
              className={styles.secondary}
              onClick={() => answer(bridge, approval.callId, "deny")}
            >
              拒绝
            </button>
            <button
              type="button"
              className={styles.primary}
              onClick={() => answer(bridge, approval.callId, "allow")}
            >
              同意
            </button>
          </div>
        </>
      ) : (
        <p className={styles.decided}>{DECIDED[approval.status]}</p>
      )}
    </section>
  );
}

/**
 * 等核心的时候：环形不定进度（M3 progress indicators，等多久不知道就用不定的）。超过 200 ms 才淡入，样式里用动画延迟做，
 * 不用定时器；超过 LONG_WAIT_S 秒再写出已等多久。读屏靠外面对话的 log 区读到文字。
 */
function Waiting() {
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const started = Date.now();
    const timer = setInterval(() => setSeconds(Math.floor((Date.now() - started) / 1000)), 1000);
    return () => clearInterval(timer);
  }, []);
  return (
    <p className={styles.waiting}>
      <span className={styles.spinner}>
        <Icon glyph={progressActivity} size={16} decorative />
      </span>
      {seconds >= LONG_WAIT_S ? `还在处理，已等 ${seconds} 秒` : "正在处理"}
    </p>
  );
}

function TurnStatus({ turn }: { turn: TurnView }) {
  if (turn.lost !== undefined) return <StatusLine mark="fail" text={turn.lost} />;
  const end = turn.end;
  if (!end) return null;
  if (end.status === "failed")
    return <StatusLine mark="fail" text={`出错（${end.error.code}）：${end.error.message}`} />;
  const shown: Record<typeof end.status, [MarkKind, string]> = {
    completed: ["pass", "已完成"],
    // 拒绝和取消都是「没做完」，同一个形状，文字区分；不借待确认的 ■
    denied: ["none", "已拒绝，没有改动"],
    cancelled: ["none", "已取消"],
  };
  const [mark, text] = shown[end.status];
  return <StatusLine mark={mark} text={text} />;
}

function StatusLine({ mark, text }: { mark: MarkKind; text: string }) {
  return (
    <p className={styles.status}>
      <Mark kind={mark} />
      {text}
    </p>
  );
}

function Composer() {
  const bridge = window.nexteda.session;
  const busy = useSession(running);
  const error = useSession((s) => s.error);
  const closed = useSession((s) => s.closed);
  // 正在开线程、还没拿到轮次编号时取消不了：最后一轮必须还在进行且有编号
  const cancellable = useSession((s) => {
    const turn = s.thread.turns.at(-1);
    return turn !== undefined && open(turn) && turn.turnId !== null;
  });
  const [draft, setDraft] = useState("");

  const submit = (): void => {
    const input = draft.trim();
    if (!input || busy) return;
    setDraft("");
    // 核心没接这一轮时把输入还回去，不让用户重打
    send(bridge, input).then((ok) => {
      if (!ok) setDraft((d) => d || input);
    });
  };
  const onSubmit = (e: FormEvent): void => {
    e.preventDefault();
    submit();
  };
  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>): void => {
    // 输入法选字时的回车是确认候选词，不是发送
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      submit();
    }
  };

  return (
    <form className={styles.composer} onSubmit={onSubmit}>
      {error !== null && (
        <p role="alert" className={styles.error}>
          <Mark kind="fail" />
          {error}
        </p>
      )}
      {closed !== null && error === null && (
        <p className={styles.note}>核心已断开，再发一条会重新连接并开新对话</p>
      )}
      <div className={styles.box}>
        <textarea
          aria-label="给 NextEDA 的话"
          className={styles.field}
          value={draft}
          placeholder="说说要改什么，回车发送，Shift + 回车换行"
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={onKeyDown}
        />
        {busy ? (
          // 还没拿到轮次编号时取消不了，等编号到了再放开（通常不到 200 ms）
          <button
            type="button"
            className={styles.secondary}
            disabled={!cancellable}
            onClick={() => cancel(bridge)}
          >
            取消
          </button>
        ) : (
          <button type="submit" className={styles.primary} disabled={draft.trim() === ""}>
            发送
          </button>
        )}
      </div>
    </form>
  );
}
