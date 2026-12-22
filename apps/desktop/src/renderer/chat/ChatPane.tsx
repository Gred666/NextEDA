import { type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ErrorBoundary } from "../ErrorBoundary";
import homeStyles from "../home/Home.module.css";
import { Traces } from "../home/Traces";
import { arrowUpward, stop } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import styles from "./Chat.module.css";
import { type AgentPart, type ChatItem, type ChatState, canSend } from "./chat-state";
import { DecisionCard } from "./DecisionCard";
import { Markdown } from "./Markdown";
import { ToolCall } from "./ToolCall";
import type { useAgentChat } from "./useAgentChat";

export function ChatPane({
  chat,
  keyMissing,
  model,
  onOpenSettings,
  intro,
  notices,
  solo,
  home,
}: {
  chat: ReturnType<typeof useAgentChat>;
  /** 主程用的那家模型还没有密钥：助手起来了但回答不了 */
  keyMissing: boolean;
  /** 主程用的模型名，写在输入框左下角；设置还没读到时是 null */
  model: string | null;
  onOpenSettings: () => void;
  /** 对话上面的首次使用指引 */
  intro?: ReactNode;
  /** 输入框上面的项目动作结果 */
  notices?: ReactNode;
  /** 右边没有图：对话居中一栏 */
  solo: boolean;
  /** 首页（还没聊过、也没有图）：标题和走线；`below` 是输入框下面的内容。不是首页时是 null */
  home: { below: ReactNode } | null;
}) {
  const { state, send, cancel, restart, decide } = chat;
  const thread = useRef<HTMLDivElement>(null);
  const pending = state.items.reduce(
    (n, item) =>
      item.kind === "agent"
        ? n + item.parts.filter((p) => p.type === "decision" && p.state === "pending").length
        : n,
    0,
  );
  return (
    // 首页和对话中是同一棵树，只换样子：输入框不重建，打到一半的字和焦点不会丢
    <section
      className={`${styles.pane} ${home ? styles.home : solo ? styles.solo : ""}`}
      aria-label="和 NextEDA 团队对话"
    >
      {home && <Traces />}
      <h1 className={home ? homeStyles.title : styles.srOnly}>
        {home ? "想做一块什么板子？" : "和 NextEDA 团队对话"}
      </h1>
      <ErrorBoundary>
        <Transcript
          box={thread}
          state={state}
          hidden={home !== null}
          intro={home ? null : intro}
          onOpenSettings={onOpenSettings}
          onDecide={decide}
        />
        <div className={styles.dock}>
          <PendingJump thread={thread} pending={pending} />
          {state.worker.phase === "crashed" && (
            <div role="alert" className={styles.crashed}>
              <span className={styles.crashedText}>
                <Mark kind="fail" />
                {state.worker.reason}
              </span>
              <button type="button" className={styles.outlined} onClick={restart}>
                重新启动
              </button>
            </div>
          )}
          {notices}
          <Composer state={state} onSend={send} onCancel={cancel} large={home !== null}>
            <span className={styles.meta}>
              {model !== null && (
                <button type="button" className={styles.model} title="换模型" onClick={onOpenSettings}>
                  {model}
                </button>
              )}
              <WorkerStatus state={state} keyMissing={keyMissing} />
            </span>
          </Composer>
        </div>
        {home && (
          <div className={styles.below}>
            {intro}
            {home.below}
          </div>
        )}
      </ErrorBoundary>
    </section>
  );
}

/** 等你决定的卡不在视线里时，输入框上方给一个回去的入口 */
function PendingJump({ thread, pending }: { thread: RefObject<HTMLDivElement | null>; pending: number }) {
  const [hidden, setHidden] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: 卡的数目变了，要观察的元素也变了
  useEffect(() => {
    const cards = thread.current?.querySelectorAll("[data-pending-decision]");
    if (!cards?.length) return setHidden(false);
    const seen = new Set<Element>();
    const observer = new IntersectionObserver(
      (entries) => {
        for (const e of entries) e.isIntersecting ? seen.add(e.target) : seen.delete(e.target);
        setHidden(seen.size === 0);
      },
      { root: thread.current },
    );
    for (const card of cards) observer.observe(card);
    return () => observer.disconnect();
  }, [thread, pending]);
  if (!hidden || pending === 0) return null;
  return (
    <button
      type="button"
      className={styles.jump}
      onClick={() =>
        thread.current?.querySelector("[data-pending-decision]")?.scrollIntoView({ block: "nearest" })
      }
    >
      <Mark kind="none" />
      {pending} 件事等你决定，回去看
    </button>
  );
}

/** 助手进程的状态。就绪时只给读屏（界面上没有要说的），有事时写在输入框左下角 */
function WorkerStatus({ state, keyMissing }: { state: ChatState; keyMissing: boolean }) {
  const phase = state.worker.phase;
  // 助手进程起来了，但没有密钥就回答不了：状态要说实话，不能写「就绪」
  const blocked = phase === "ready" && keyMissing;
  const text = blocked
    ? "还不能回答：没填密钥"
    : { starting: "正在启动", ready: "助手就绪", crashed: "助手已退出" }[phase];
  const kind = (blocked ? "none" : { starting: "progress", ready: "pass", crashed: "fail" }[phase]) as
    | "progress"
    | "pass"
    | "fail"
    | "none";
  return (
    <span
      role="status"
      aria-label="助手状态"
      className={phase === "ready" && !keyMissing ? styles.srOnly : styles.status}
    >
      <Mark kind={kind} />
      {text}
    </span>
  );
}

function Transcript({
  box,
  state,
  hidden,
  intro,
  onOpenSettings,
  onDecide,
}: {
  box: RefObject<HTMLDivElement | null>;
  state: ChatState;
  /** 首页上还没有话可看；区域留着给读屏，第一句话出来时它能念到 */
  hidden: boolean;
  intro: ReactNode;
  onOpenSettings: () => void;
  onDecide: (id: string, approved: boolean) => void;
}) {
  const stuck = useRef(true);
  // 读到底部附近才跟着滚；用户往上翻看旧内容时不拽回来
  // biome-ignore lint/correctness/useExhaustiveDependencies: 内容变了就要判断是否滚到底
  useLayoutEffect(() => {
    const el = box.current;
    if (el && stuck.current) el.scrollTop = el.scrollHeight;
  }, [state.items]);

  return (
    <div
      ref={box}
      className={hidden ? styles.srOnly : styles.thread}
      onScroll={(e) => {
        const el = e.currentTarget;
        stuck.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
      }}
    >
      {intro}
      <div className={styles.log} role="log" aria-label="对话记录">
        {state.items.length === 0
          ? !hidden && <p className={styles.empty}>说说你要做什么：目标、用途、不能改的东西。</p>
          : state.items.map((item) => (
              <Entry key={item.id} item={item} onOpenSettings={onOpenSettings} onDecide={onDecide} />
            ))}
      </div>
    </div>
  );
}

function Entry({
  item,
  onOpenSettings,
  onDecide,
}: {
  item: ChatItem;
  onOpenSettings: () => void;
  onDecide: (id: string, approved: boolean) => void;
}) {
  if (item.kind === "user") return <p className={styles.user}>{item.text}</p>;
  if (item.kind === "note") return <p className={styles.note}>{item.text}</p>;
  const last = item.parts.at(-1);
  // 正文还没来、或者最后停在工具调用上：在等模型
  const waiting = item.status === "streaming" && (item.thinking || !last || last.type !== "text");
  return (
    <div className={styles.agent}>
      {item.parts.map((part, n) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: 片段只追加，顺序就是身份
        <Part key={n} part={part} onDecide={onDecide} />
      ))}
      {waiting && <Waiting thinking={item.thinking} />}
      {item.status === "aborted" && (
        <p className={styles.line}>
          <Mark kind="off" />
          已停止
        </p>
      )}
      {item.status === "failed" && (
        <p className={`${styles.line} ${styles.error}`}>
          <Mark kind="fail" />
          {item.error ?? "这一轮没有完成"}
        </p>
      )}
      {item.status === "failed" && item.action === "open-settings" && (
        <button type="button" className={styles.outlined} onClick={onOpenSettings}>
          打开设置
        </button>
      )}
    </div>
  );
}

function Part({
  part,
  onDecide,
}: {
  part: AgentPart;
  onDecide: (id: string, approved: boolean) => void;
}): ReactNode {
  if (part.type === "decision")
    return <DecisionCard decision={part} onDecide={(approved) => onDecide(part.id, approved)} />;
  if (part.type === "text") {
    return (
      <div className={styles.text}>
        <Markdown text={part.text} />
      </div>
    );
  }
  if (part.type === "notice") return <p className={styles.line}>{part.text}</p>;
  return <ToolCall tool={part} />;
}

/** 等待提示：200 ms 内什么都不显示（CSS 延迟淡入），超过 5 s 改写成已等多少秒（design/设计.md 7.1.2） */
function Waiting({ thinking }: { thinking: boolean }) {
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const started = performance.now();
    const timer = setInterval(() => setSeconds(Math.floor((performance.now() - started) / 1000)), 1000);
    return () => clearInterval(timer);
  }, []);
  const label = seconds >= 5 ? `还在处理，已等 ${seconds} 秒` : thinking ? "正在思考" : "正在处理";
  return (
    <p className={`${styles.line} ${styles.waiting}`} role="status">
      <span className={styles.spin}>
        <Mark kind="progress" />
      </span>
      {label}
    </p>
  );
}

const HOME_PLACEHOLDER =
  "说说用途、要用的器件、不能改的东西。比如：用 ESP32-C3 和 SHT40 做一块 USB-C 供电的温湿度小板，双层，在嘉立创贴片";

function Composer({
  state,
  onSend,
  onCancel,
  large,
  children,
}: {
  state: ChatState;
  onSend: (text: string) => void;
  onCancel: () => void;
  /** 首页的大输入框 */
  large: boolean;
  /** 左下角：模型名和助手状态 */
  children: ReactNode;
}) {
  const [text, setText] = useState("");
  const field = useRef<HTMLTextAreaElement>(null);
  const running = state.activeTurnId !== null;
  const sendable = canSend(state) && text.trim() !== "";

  // 高度随内容长高，到 160 封顶
  // biome-ignore lint/correctness/useExhaustiveDependencies: 文字变了就要量高度
  useLayoutEffect(() => {
    const el = field.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`;
  }, [text]);

  const submit = () => {
    if (!sendable) return;
    onSend(text.trim());
    setText("");
  };

  return (
    <form
      className={`${styles.composer} ${large ? styles.large : ""}`}
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <textarea
        ref={field}
        className={styles.field}
        aria-label="给 NextEDA 的话"
        placeholder={large ? HOME_PLACEHOLDER : "给 NextEDA 的话"}
        rows={1}
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          // 输入法选字时的回车是确认候选词，不是发送
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            submit();
          }
        }}
      />
      <div className={styles.composerRow}>
        {children}
        {running ? (
          <button
            type="button"
            className={styles.action}
            aria-label="停止"
            title="停止"
            disabled={state.cancelling}
            onClick={onCancel}
          >
            <Icon glyph={stop} decorative />
          </button>
        ) : (
          <button type="submit" className={styles.action} aria-label="发送" title="发送" disabled={!sendable}>
            <Icon glyph={arrowUpward} decorative />
          </button>
        )}
      </div>
    </form>
  );
}
