import { type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { MAX_INPUT_CHARS, type Paste, pasteOf, pasteSize } from "../../shared/paste";
import { explainProblem } from "../../shared/problem";
import { modelLabel } from "../../shared/settings";
import { ErrorBoundary } from "../ErrorBoundary";
import { FlowAsk } from "../flow/FlowAsk";
import { FlowTrail } from "../flow/FlowTrail";
import { askingStep } from "../flow/words";
import homeStyles from "../home/Home.module.css";
import { Traces } from "../home/Traces";
import { arrowUpward, close, stop } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import { firstClickOnly } from "../once";
import { useSheetFocus } from "../sheet/focus";
import { pointingLine, pointingName, withSupplierParts } from "../sheet/pointing";
import { Explained, Technical } from "../Technical";
import styles from "./Chat.module.css";
import { type AgentPart, type ChatItem, type ChatState, canSend, shownPhase } from "./chat-state";
import { cardText, DecisionCard } from "./DecisionCard";
import { Fold } from "./Fold";
import { Markdown } from "./Markdown";
import { Signal } from "./Signal";
import { Steps } from "./Steps";
import { DECIDED, ToolCall } from "./ToolCall";
import type { useAgentChat } from "./useAgentChat";

export function ChatPane({
  chat,
  keyMissing,
  model,
  onOpenSettings,
  guide,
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
  /** 输入框上面的首次使用指引 */
  guide?: ReactNode;
  /** 输入框上面的项目动作结果 */
  notices?: ReactNode;
  /** 右边没有图：对话居中一栏 */
  solo: boolean;
  /** 首页（还没聊过、也没有图）：标题和走线；`below` 是输入框下面的内容。不是首页时是 null */
  home: { below: ReactNode } | null;
}) {
  const { state, send, cancel, restart, decide, flow } = chat;
  const thread = useRef<HTMLDivElement>(null);
  const dock = useRef<HTMLDivElement>(null);
  const answered = useRef(Number.NEGATIVE_INFINITY);
  const pending = state.items.flatMap((item) =>
    item.kind === "agent"
      ? item.parts.filter((p) => p.type === "decision").filter((p) => p.state === "pending")
      : [],
  );
  const asking = pending[0];
  const run = state.workflows?.run;
  const step = askingStep(state.workflows);
  useComposerMove(dock, home !== null);
  const afterAnswer = () => {
    answered.current = performance.now();
    // 按钮跟着卡消失：焦点回到输入框，不掉到页面开头
    dock.current?.querySelector<HTMLTextAreaElement>("textarea[data-composer]")?.focus();
  };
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
        <Transcript box={thread} state={state} hidden={home !== null} onOpenSettings={onOpenSettings} />
        <div ref={dock} className={styles.dock}>
          {asking && (
            <DecisionCard
              key={asking.id}
              decision={asking}
              shownBeside={state.figure?.id === asking.id}
              notBefore={answered.current + 600}
              onDecide={(approved) => {
                decide(asking.id, approved);
                afterAnswer();
              }}
            />
          )}
          {run && step && (
            // 先答助手的那件；这一张只是收起来，写了一半的意见留着
            <div hidden={asking !== undefined}>
              <FlowAsk
                key={`${run.runId} ${step.id} ${step.runs}`}
                step={step}
                run={run}
                chatting={state.activeTurnId !== null}
                notBefore={answered.current + 600}
                act={flow}
                onAnswered={afterAnswer}
              />
            </div>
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
          {guide}
          <Composer
            state={state}
            onSend={send}
            onCancel={() => (state.activeTurnId === null ? flow({ do: "pause" }) : cancel())}
            large={home !== null}
          >
            <span className={styles.meta}>
              {model !== null && (
                <button
                  type="button"
                  className={styles.model}
                  title={`换模型（现在是 ${model}）`}
                  onClick={onOpenSettings}
                >
                  {modelLabel(model)}
                </button>
              )}
              <WorkerStatus state={state} keyMissing={keyMissing} />
            </span>
          </Composer>
        </div>
        {home && <div className={styles.below}>{home.below}</div>}
      </ErrorBoundary>
    </section>
  );
}

/** 首页和对话之间，输入框从原来的地方滑到新地方（样稿 331-layout），不是跳过去。减少动态效果时不动 */
function useComposerMove(dock: RefObject<HTMLDivElement | null>, home: boolean) {
  const last = useRef<{ home: boolean; box: DOMRect } | null>(null);
  useLayoutEffect(() => {
    const form = dock.current?.querySelector("form");
    if (!form) return;
    const box = form.getBoundingClientRect();
    const was = last.current;
    last.current = { home, box };
    if (!was || was.home === home || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const style = getComputedStyle(form);
    const x = was.box.left + was.box.width / 2 - box.left - box.width / 2;
    form.animate(
      [{ transform: `translate(${x}px, ${was.box.bottom - box.bottom}px)` }, { transform: "none" }],
      {
        duration: Number.parseFloat(style.getPropertyValue("--spring-duration")) || 0,
        easing: style.getPropertyValue("--spring").trim() || "ease-out",
      },
    );
  });
}

const FLOW_RUNNING = "流程在跑，停一下才能说话";

/** 助手进程的状态。就绪时只给读屏（界面上没有要说的），有事时写在输入框左下角 */
function WorkerStatus({ state, keyMissing }: { state: ChatState; keyMissing: boolean }) {
  const phase = shownPhase(state);
  if (phase === "ready" && state.workflows?.busy)
    return (
      <span role="status" aria-label="助手状态" className={styles.status}>
        <Mark kind="progress" />
        {FLOW_RUNNING}
      </span>
    );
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

function Entry({ item, onOpenSettings }: { item: ChatItem; onOpenSettings: () => void }) {
  if (item.kind === "user")
    return (
      <div className={styles.user}>
        {item.text}
        {item.pastes?.map((paste, n) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: 发出去就不变了，顺序就是身份
          <Pasted key={n} paste={paste} />
        ))}
      </div>
    );
  if (item.kind === "note") {
    if (!item.mark) return <p className={styles.note}>{item.text}</p>;
    return (
      <p className={`${styles.line} ${styles.error}`}>
        <Mark kind={item.mark} />
        <span className={styles.said}>{item.text}</span>
      </p>
    );
  }
  if (item.kind === "flow") return <FlowTrail run={item.run} cut={item.cut} />;
  const last = item.parts.at(-1);
  // 有卡开着：这一轮在等你，不是在处理
  const asking = item.parts.some((p) => p.type === "decision" && p.state === "pending");
  // 正文还没来、或者最后停在做完的工具调用上：在等模型。有一步正在做时，那一步自己带着信号。
  // 并行时后面的步可能先做完，所以看所有步
  const busy = item.parts.some((p) => p.type === "tool" && !p.result && !p.blocked);
  const waiting =
    !asking && !busy && item.status === "streaming" && (item.thinking || !last || last.type !== "text");
  return (
    <div className={styles.agent}>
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
}

/** 粘贴的长内容收成一行：全画出来，一段八万字的网表有五万像素高 */
function Pasted({ paste }: { paste: Paste }) {
  return (
    <Fold line={`粘贴的内容（${pasteSize(paste)}）`}>
      {() => (
        <>
          {paste.start.length < paste.chars && (
            <p className={styles.line}>只显示开头 {paste.start.length.toLocaleString("zh-CN")} 字。</p>
          )}
          <pre className={styles.detailBody}>{paste.start}</pre>
        </>
      )}
    </Fold>
  );
}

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

const HOME_PLACEHOLDER =
  "说说用途、要用的器件、不能改的东西。比如：用 ESP32-C3 和 SHT40 做一块 USB-C 供电的温湿度小板，双层，在嘉立创贴片";

/** 粘贴超过这么多字，不放进输入框：那里最多露出六行，看不全也改不动 */
const LONG_PASTE_CHARS = 2000;

/** 输入框里文字上方的一枚小片：这句话要带上的一样东西，能叉掉（M3 的 input chip） */
function Chip({
  name,
  title,
  remove,
  onRemove,
}: {
  name: string;
  title: string;
  /** 叉的名字 */
  remove: string;
  onRemove: () => void;
}) {
  return (
    <div className={styles.chip}>
      <span title={title}>{name}</span>
      <button type="button" aria-label={remove} title={remove} onClick={onRemove}>
        <Icon glyph={close} size={16} decorative />
      </button>
    </div>
  );
}

function Composer({
  state,
  onSend,
  onCancel,
  large,
  children,
}: {
  state: ChatState;
  onSend: (text: string, pastes: string[]) => void;
  onCancel: () => void;
  /** 首页的大输入框 */
  large: boolean;
  /** 左下角：模型名和助手状态 */
  children: ReactNode;
}) {
  const [text, setText] = useState("");
  const [pastes, setPastes] = useState<{ id: string; text: string; size: Paste }[]>([]);
  const field = useRef<HTMLTextAreaElement>(null);
  // 流程在跑时整个助手都在忙：写了一半的话留着，停下来再接着写
  const flowing = state.workflows?.busy === true;
  const running = state.activeTurnId !== null || flowing;
  // 图上指着的器件附在每句话后面：哪句没有，就是那时没选。去掉只管到下一次点选，图上的亮不动
  const picked = useSheetFocus((s) => s.pointing);
  const asked = useSheetFocus((s) => s.asked);
  const [dropped, setDropped] = useState<number>();
  const pointing = picked && dropped !== asked ? withSupplierParts(picked, state.parts) : null;
  const line = pointingLine(pointing);
  const name = pointing ? pointingName(pointing) : "";
  const input = [text.trim(), line].filter(Boolean).join("\n");
  const chars = pastes.reduce((sum, p) => sum + p.text.length, input.length);
  const sendable = canSend(state) && (text.trim() !== "" || pastes.length > 0) && chars <= MAX_INPUT_CHARS;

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
    onSend(
      input,
      pastes.map((p) => p.text),
    );
    setText("");
    setPastes([]);
  };

  return (
    <form
      className={`${styles.composer} ${large ? styles.large : ""}`}
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      {((line && name) || pastes.length > 0) && (
        <div className={styles.chips}>
          {line && name && (
            <Chip
              name={name}
              title={line}
              remove="这次不带上选中的器件"
              onRemove={() => {
                setDropped(asked);
                field.current?.focus();
              }}
            />
          )}
          {pastes.map(({ id, size }) => (
            <Chip
              key={id}
              name={`粘贴的内容（${pasteSize(size)}）`}
              title={size.start.slice(0, 300)}
              remove={`去掉粘贴的内容（${pasteSize(size)}）`}
              onRemove={() => {
                setPastes((all) => all.filter((p) => p.id !== id));
                field.current?.focus();
              }}
            />
          ))}
        </div>
      )}
      {/* 一直在页面里、只有带上的东西变了才换字：读屏念一次，打字时不重念 */}
      <span role="status" aria-label="图上选中" className={styles.srOnly}>
        {name}
      </span>
      <span role="status" aria-label="带上的粘贴内容" className={styles.srOnly}>
        {pastes.map(({ size }) => `粘贴的内容（${pasteSize(size)}）`).join("；")}
      </span>
      {chars > MAX_INPUT_CHARS && (
        <p role="alert" className={`${styles.line} ${styles.error}`}>
          <Mark kind="fail" />
          一句话最多 {MAX_INPUT_CHARS.toLocaleString("zh-CN")} 字，现在有 {chars.toLocaleString("zh-CN")}{" "}
          字。去掉一段，或者存成文件放进项目文件夹，让助手去读。
        </p>
      )}
      <textarea
        ref={field}
        data-composer=""
        className={styles.field}
        aria-label="给 NextEDA 的话"
        placeholder={flowing ? FLOW_RUNNING : large ? HOME_PLACEHOLDER : "给 NextEDA 的话"}
        // 不用 disabled：那样焦点会掉，读屏也找不到它
        readOnly={flowing}
        rows={1}
        value={text}
        onChange={(e) => setText(e.target.value)}
        onPaste={(e) => {
          if (flowing) return;
          const pasted = e.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n");
          if (pasted.length <= LONG_PASTE_CHARS) return;
          e.preventDefault();
          // 和平常的粘贴一样换掉选中的字。用这个命令删，按撤销能找回来
          if (e.currentTarget.selectionStart !== e.currentTarget.selectionEnd) document.execCommand("delete");
          setPastes((all) => [...all, { id: crypto.randomUUID(), text: pasted, size: pasteOf(pasted) }]);
        }}
        onKeyDown={(e) => {
          // 输入法选字时的回车是确认候选词，不是发送
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            submit();
          }
        }}
      />
      <div className={styles.composerRow} onClickCapture={firstClickOnly}>
        {children}
        {running ? (
          <button
            type="button"
            className={styles.action}
            aria-label={flowing ? "停一下流程" : "停止"}
            title={flowing ? "停一下流程" : "停止"}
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
