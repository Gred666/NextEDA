import { memo, type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { explainProblem } from "../../shared/problem";
import { ErrorBoundary } from "../ErrorBoundary";
import homeStyles from "../home/Home.module.css";
import type { Prompt } from "../home/prompts";
import { arrowUpward, chevronRight, stop } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import { Explained, Technical } from "../Technical";
import styles from "./Chat.module.css";
import { type AgentPart, type ChatItem, type ChatState, canSend } from "./chat-state";
import { cardText, DecisionCard } from "./DecisionCard";
import { Markdown } from "./Markdown";
import { Signal } from "./Signal";
import { Steps } from "./Steps";
import { DECIDED, ToolCall } from "./ToolCall";
import type { useAgentChat } from "./useAgentChat";

export function ChatPane({
  chat,
  send,
  keyMissing,
  controls,
  onOpenSettings,
  guide,
  notices,
  solo,
  home,
  draft,
  busy,
  tools,
}: {
  chat: ReturnType<typeof useAgentChat>;
  /** 返回 false：话还没交出去（要先建项目），留在框里 */
  send: (text: string) => boolean;
  /** 主程用的那家模型还没有密钥：助手起来了但回答不了 */
  keyMissing: boolean;
  /** 发送按钮左边的上下文圆环和模型按钮 */
  controls: ReactNode;
  onOpenSettings: () => void;
  /** 输入框上面的首次使用指引 */
  guide?: ReactNode;
  /** 输入框上面的项目动作结果 */
  notices?: ReactNode;
  /** 右边没有图：对话居中一栏 */
  solo: boolean;
  /** 首页（还没聊过、也没有图）：问题和例子；`below` 是输入框下面的内容。不是首页时是 null */
  home: { prompt: Prompt; below: ReactNode } | null;
  /** 别处要放进输入框的一句话（图上空页的动作）；每次新对象放一次。`replace` 盖掉原有的字 */
  draft?: { text: string; replace?: boolean } | null;
  /** 话还没交出去（正在建项目）：写在输入框上面，这时不能再发 */
  busy?: string | null;
  /** 首页输入框左下角的动作 */
  tools?: ReactNode;
}) {
  const { state, cancel, restart, decide } = chat;
  const thread = useRef<HTMLDivElement>(null);
  const dock = useRef<HTMLDivElement>(null);
  const answered = useRef(Number.NEGATIVE_INFINITY);
  const pending = state.items.flatMap((item) =>
    item.kind === "agent"
      ? item.parts.filter((p) => p.type === "decision").filter((p) => p.state === "pending")
      : [],
  );
  const asking = pending[0];
  const answer = (id: string, approved: boolean) => {
    answered.current = performance.now();
    decide(id, approved);
    // 按钮跟着卡消失：焦点回到输入框，不掉到页面开头
    dock.current?.querySelector("textarea")?.focus();
  };
  return (
    // 首页和对话中是同一棵树，只换样子：输入框不重建，打到一半的字和焦点不会丢
    <section
      className={`${styles.pane} ${home ? styles.home : solo ? styles.solo : ""}`}
      aria-label="和 NextEDA 团队对话"
    >
      <h1 className={home ? homeStyles.title : styles.srOnly}>
        {home ? home.prompt.title : "和 NextEDA 团队对话"}
      </h1>
      <ErrorBoundary>
        <Transcript box={thread} state={state} hidden={home !== null} onOpenSettings={onOpenSettings} />
        <div ref={dock} className={styles.dock}>
          {asking && (
            <DecisionCard
              key={asking.id}
              decision={asking}
              shownBeside={state.figure?.id === asking.id}
              notBefore={answered.current + 600}
              onDecide={(approved) => answer(asking.id, approved)}
            />
          )}
          {pending.length > 1 && (
            <p className={styles.line}>答完这件，还有 {pending.length - 1} 件等你决定。</p>
          )}
          {state.worker.phase === "crashed" && (
            <div role="alert" className={styles.crashed}>
              <span className={styles.crashedText}>
                <Mark kind="fail" />
                {explainProblem(state.worker.reason).text}
                <Technical detail={explainProblem(state.worker.reason).detail} />
              </span>
              <button type="button" className={styles.outlined} onClick={restart}>
                重新启动
              </button>
            </div>
          )}
          {notices}
          {state.authorizeError && (
            <div role="alert" className={`${styles.line} ${styles.error}`}>
              <Mark kind="fail" />
              <Explained what="没有授权成功。" raw={state.authorizeError} />
            </div>
          )}
          {/* 有决定在等时，别的提醒先收起来 */}
          {!asking && guide}
          {busy && (
            <p className={styles.line} role="status">
              <Signal />
              {busy}
            </p>
          )}
          <Composer
            state={state}
            onSend={send}
            onCancel={cancel}
            example={home?.prompt.example}
            draft={draft}
            held={Boolean(busy)}
          >
            <span className={styles.meta}>
              {tools}
              <WorkerStatus state={state} keyMissing={keyMissing} />
            </span>
            {controls}
          </Composer>
        </div>
        {home && <div className={styles.below}>{home.below}</div>}
      </ErrorBoundary>
    </section>
  );
}

/** 助手进程的状态。就绪时只给读屏（界面上没有要说的），起不来、退出时写在输入框左下角 */
function WorkerStatus({ state, keyMissing }: { state: ChatState; keyMissing: boolean }) {
  const phase = state.worker.phase;
  // 助手进程起来了，但没有密钥就回答不了：状态要说实话，不能写「就绪」
  const blocked = phase === "ready" && keyMissing;
  const text = blocked
    ? "还不能回答：没填密钥"
    : { starting: "正在启动", ready: "助手就绪", crashed: "助手已退出" }[phase];
  const kind = (blocked ? "warn" : { starting: "progress", ready: "pass", crashed: "fail" }[phase]) as
    | "progress"
    | "pass"
    | "fail"
    | "warn";
  return (
    <span
      role="status"
      aria-label="助手状态"
      // 缺密钥由模型按钮和对话里那一行说，这里只给读屏
      className={phase === "ready" ? styles.srOnly : styles.status}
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
  onOpenSettings,
}: {
  box: RefObject<HTMLDivElement | null>;
  state: ChatState;
  /** 首页上还没有话可看；区域留着给读屏，第一句话出来时它能念到 */
  hidden: boolean;
  onOpenSettings: () => void;
}) {
  const stuck = useRef(true);
  // 读到底部附近才跟着滚；用户往上翻看旧内容时不拽回来
  // biome-ignore lint/correctness/useExhaustiveDependencies: 内容变了就要判断是否滚到底
  useLayoutEffect(() => {
    const el = box.current;
    if (el && stuck.current) el.scrollTop = el.scrollHeight;
  }, [state.items]);
  // 决定卡在下面长出来，对话那一块变矮：原来贴着底的继续贴着
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const observer = new ResizeObserver(() => {
      if (stuck.current) el.scrollTop = el.scrollHeight;
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [box]);

  return (
    <div
      ref={box}
      className={hidden ? styles.srOnly : styles.thread}
      onScroll={(e) => {
        const el = e.currentTarget;
        stuck.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
      }}
    >
      <div className={styles.log} role="log" aria-label="对话记录">
        {state.items.length === 0
          ? !hidden && <p className={styles.empty}>说说你要做什么：目标、用途、不能改的东西。</p>
          : state.items.map((item) => <Entry key={item.id} item={item} onOpenSettings={onOpenSettings} />)}
      </div>
    </div>
  );
}

/** 只有变了的那一条重画：对话长了以后，出字时每帧重画几百条会卡 */
const Entry = memo(function Entry({ item, onOpenSettings }: { item: ChatItem; onOpenSettings: () => void }) {
  if (item.kind === "user") return <p className={styles.user}>{item.text}</p>;
  if (item.kind === "note") return <p className={styles.note}>{item.text}</p>;
  const last = item.parts.at(-1);
  // 有卡开着：这一轮在等你，不是在处理
  const asking = item.parts.some((p) => p.type === "decision" && p.state === "pending");
  // 正文还没来、或者最后停在做完的工具调用上：在等模型。有一步正在做时，那一步自己带着信号
  const step = last?.type === "decision" ? item.parts.at(-2) : last;
  const busy = step?.type === "tool" && !step.result && !step.blocked;
  const waiting =
    !asking && !busy && item.status === "streaming" && (item.thinking || !last || last.type !== "text");
  return (
    <div className={styles.agent}>
      {item.thought && item.thought.since === undefined && <Thought {...item.thought} />}
      {grouped(item.parts).map((group, n, all) => {
        const tools = group.filter((p) => p.type === "tool");
        const first = group[0] as AgentPart;
        const second = group[1];
        if (first.type === "tool" && second?.type === "decision")
          return (
            <ToolCall
              // biome-ignore lint/suspicious/noArrayIndexKey: 片段只追加，顺序就是身份
              key={n}
              tool={first}
              asking={asking}
              decision={{
                state: second.state,
                title: cardText(second).title,
                live: item.status === "streaming",
              }}
            />
          );
        return tools.length > 0 ? (
          <Steps
            // biome-ignore lint/suspicious/noArrayIndexKey: 片段只追加，顺序就是身份
            key={n}
            tools={tools}
            live={item.status === "streaming" && n === all.length - 1}
            asking={asking}
          />
        ) : (
          // biome-ignore lint/suspicious/noArrayIndexKey: 同上
          <Part key={n} part={first} />
        );
      })}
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
      <Technical detail={item.detail} />
      {item.status === "failed" && item.action === "open-settings" && (
        <button type="button" className={styles.outlined} onClick={onOpenSettings}>
          打开设置
        </button>
      )}
    </div>
  );
});

/** 挨着的工具调用归成一组，别的片段各自一组。问过你的那一步从组里拿出来，和问它的决定并在一起 */
export function grouped(parts: AgentPart[]): AgentPart[][] {
  const groups: AgentPart[][] = [];
  for (const part of parts) {
    const last = groups.at(-1);
    const asked = part.type === "decision" ? last?.at(-1) : undefined;
    if (last && asked?.type === "tool") {
      last.pop();
      if (last.length === 0) groups.pop();
      groups.push([asked, part]);
      continue;
    }
    if (part.type === "tool" && last?.at(-1)?.type === "tool") last.push(part);
    else groups.push([part]);
  }
  return groups;
}

function Part({ part }: { part: AgentPart }): ReactNode {
  // 卡本身固定在输入框上方；这里留一行，问过什么、怎么答的，随对话留下
  if (part.type === "decision")
    return (
      <p className={styles.line}>
        <Mark kind={DECIDED[part.state].mark} />
        {DECIDED[part.state].text}：{cardText(part).title}
      </p>
    );
  if (part.type === "text") {
    return (
      <div className={styles.text}>
        <Markdown text={part.text} />
      </div>
    );
  }
  return part.type === "notice" ? <p className={styles.line}>{part.text}</p> : null;
}

/** 「想了 14 秒」，点开看想了什么；厂商不给内容时只有这一行 */
function Thought({ text, ms }: { text: string; ms: number }) {
  const label = `想了 ${Math.max(1, Math.round(ms / 1000))} 秒`;
  if (!text.trim()) return <p className={styles.think}>{label}</p>;
  return (
    <details className={styles.think}>
      <summary>
        <Icon glyph={chevronRight} size={16} decorative />
        {label}
      </summary>
      <p>{text}</p>
    </details>
  );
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
      <Signal />
      {label}
    </p>
  );
}

function Composer({
  state,
  onSend,
  onCancel,
  example,
  draft,
  held,
  children,
}: {
  state: ChatState;
  /** 返回 false：还没交出去，字留在框里 */
  onSend: (text: string) => boolean;
  onCancel: () => void;
  /** 首页的大输入框里示范怎么说；对话中的输入框没有 */
  example: string | undefined;
  draft: { text: string; replace?: boolean } | null | undefined;
  held: boolean;
  /** 左下角：模型名和助手状态 */
  children: ReactNode;
}) {
  const [text, setText] = useState("");
  const field = useRef<HTMLTextAreaElement>(null);
  // 人已经打了字就接在后面，不盖掉
  useEffect(() => {
    if (!draft) return;
    setText((was) => (!draft.replace && was.trim() ? `${was}\n${draft.text}` : draft.text));
    field.current?.focus();
  }, [draft]);
  const running = state.activeTurnId !== null;
  const sendable = !held && canSend(state) && text.trim() !== "";

  const submit = () => {
    if (!sendable) return;
    if (onSend(text.trim())) setText("");
  };

  return (
    <form
      className={`${styles.composer} ${example ? styles.large : ""}`}
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <textarea
        ref={field}
        className={styles.field}
        aria-label="给 NextEDA 的话"
        placeholder={example ?? "给 NextEDA 的话"}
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
