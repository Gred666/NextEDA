import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ErrorBoundary } from "../ErrorBoundary";
import { arrowUpward, settings, stop } from "../icon/glyphs";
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
  onOpenSettings,
}: {
  chat: ReturnType<typeof useAgentChat>;
  /** 主程用的那家模型还没有密钥：助手起来了但回答不了 */
  keyMissing: boolean;
  onOpenSettings: () => void;
}) {
  const { state, send, cancel, restart, decide } = chat;
  return (
    <aside className={styles.pane} aria-label="和 NextEDA 团队对话">
      <ErrorBoundary>
        <header className={styles.header}>
          <h2 className={styles.title}>和 NextEDA 团队对话</h2>
          <WorkerStatus state={state} keyMissing={keyMissing} />
          <button
            type="button"
            className={styles.iconButton}
            aria-label="模型与密钥"
            title="模型与密钥"
            onClick={onOpenSettings}
          >
            <Icon glyph={settings} decorative />
          </button>
        </header>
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
        <Transcript state={state} onOpenSettings={onOpenSettings} onDecide={decide} />
        <Composer state={state} onSend={send} onCancel={cancel} />
      </ErrorBoundary>
    </aside>
  );
}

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
    <span role="status" className={styles.status}>
      <Mark kind={kind} />
      {text}
    </span>
  );
}

function Transcript({
  state,
  onOpenSettings,
  onDecide,
}: {
  state: ChatState;
  onOpenSettings: () => void;
  onDecide: (id: string, approved: boolean) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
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
      className={styles.transcript}
      role="log"
      aria-label="对话记录"
      onScroll={(e) => {
        const el = e.currentTarget;
        stuck.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
      }}
    >
      {state.items.length === 0 ? (
        <p className={styles.empty}>说说你要做什么：目标、用途、不能改的东西。</p>
      ) : (
        state.items.map((item) => (
          <Entry key={item.id} item={item} onOpenSettings={onOpenSettings} onDecide={onDecide} />
        ))
      )}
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

function Composer({
  state,
  onSend,
  onCancel,
}: {
  state: ChatState;
  onSend: (text: string) => void;
  onCancel: () => void;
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
      className={styles.composer}
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <textarea
        ref={field}
        className={styles.field}
        aria-label="给 NextEDA 的话"
        placeholder="给 NextEDA 的话"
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
    </form>
  );
}
