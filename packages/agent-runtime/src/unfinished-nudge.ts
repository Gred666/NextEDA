import type { AssistantMessage, NeutralMessage } from "./models/types.js";

// A reply without a tool call ends the turn, also when it says "next I run the check". No protocol the
// vendors share marks such an ending, and asking a model about every ending costs a request each time, so the
// last sentence decides (docs/Agent运行时.md). Leaving one alone costs the user a "go on"; asking wrongly
// can start work nobody wanted. When in doubt it is left alone.

/** Marks the note in the history and the session file: a user turn the person did not write. */
export const NUDGE_MARKER = "[NextEDA reminder]";

// It offers a way out: told only to continue, a model that is done or is waiting makes up more work.
const NUDGE_NOTE = `${NUDGE_MARKER} An automatic note, not from the user. Your reply said what you would do next, but it ended without a tool call, so nothing was done. If that work is part of what the user asked for and nothing holds it up, do it now. If you are waiting for the user, or it is already done, say so in one short sentence, in the user's language. Do not repeat your last reply, and do not start anything the user did not ask for.`;

export const nudgeMessage = (): NeutralMessage => ({
  role: "user",
  blocks: [{ type: "text", text: NUDGE_NOTE }],
});

export const isNudge = (block: { type: string; text?: string }): boolean =>
  block.type === "text" && block.text?.startsWith(NUDGE_MARKER) === true;

/** The steps the work needs at least: one to call a tool, one to say what came of it. */
const STEPS_TO_FINISH = 2;

export function shouldNudge(reply: AssistantMessage, stepsLeft: number, signal?: AbortSignal): boolean {
  if (reply.cutOff || signal?.aborted || stepsLeft < STEPS_TO_FINISH) return false;
  return saysItWillAct(reply.blocks.map((b) => (b.type === "text" ? b.text : "")).join(""));
}

// Things done with a tool, so "I'll keep 3.3 V in mind" is not one. A verb that is followed by how it went
// ("检查了", "查到") tells what happened. The announcement is the whole sentence, "好的，" aside. A clause before
// it is mostly a condition or someone else's part ("把 STEP 发来，我马上核对", "外壳归结构，我来画板"), and one
// after it a reason, a result or a plan ("我先读手册，再核对引脚，都对得上").
const ZH_VERB =
  "(?:运行|跑|执行|检查|核对|核实|查|读|看(?=一下|看|下)|打开|搜索|计算|生成|导出|画|布线|改|修改|更新)(?!了|过|完(?!整)|好|到|出|明|清|下来|的|用|在|为)";
const ZH_NOW = "(?:马上|立刻|这就|接下来|下面|接着)";
const ZH_WILL = "(?:就|来|去|先|再|开始|把)";
const ZH_MORE = "(?:就|会|将|要|来|去|先|再|开始|继续|重新|帮你)*";
/** "好的，" may come first, and so may what is already done: "原理图读完了，接下来我去跑 DRC". */
const ZH_OPENS = "(?:(?:好的?|收到|明白了?)，|[^，；]*(?:已经[^，；]*|了)，(?=接下来))?";
/** One "把 R1" at most: any number of them would take exponential time on a line full of 把. */
const ZH_FILLER = `${ZH_MORE}(?:(?:把|对)[^，。；]{1,24}?)?${ZH_MORE}`;
const ZH_ANNOUNCES = new RegExp(
  // "现在" also tells how things are ("我现在读的是第二版"), so it needs a word of intent after it. "我来" alone
  // is left out: it also offers, or says who does what.
  `^${ZH_OPENS}那?(?:${ZH_NOW}，?让?我|我${ZH_NOW}|现在，?我(?=${ZH_WILL})|我现在(?=${ZH_WILL})|(?:现在，?)?让我|我[先去])${ZH_FILLER}${ZH_VERB}[^，；]*$`,
);
// A condition, a habit, a later time, someone else's move, or a statement about the work.
const ZH_WAITS = /你|您|是|不|没|如果|一旦|(?<!我)要|等|后|每|发现/;

const EN_VERB =
  "(?:run|check|read|look at|open|search|inspect|review|verify|calculate|compute|generate|export|route|edit|update|fix)";
/** Many of these verbs also mean something else: "let me run through it", "I'll read this as a yes". */
const EN_OBJECT = "(?:$|\\s+(?:the|your|all|another|drc|erc)\\b|\\s+\\w*\\d)";
const EN_FILLER = "(?:(?:now|first|next|then|also|just|quickly|go ahead and)\\s+)*";
const EN_WILL = "(?:i'll|i will|i'm (?:now )?going to|i am (?:now )?going to)";
const EN_ANNOUNCES = new RegExp(
  `^(?:(?:so|ok|okay|great|now|next|first),?\\s+)*(?:let me|${EN_WILL})\\s+${EN_FILLER}${EN_VERB}${EN_OBJECT}[^,;]*$`,
);
/** "I'll" alone also tells habits and plans; "let me" does not. */
const EN_NOW =
  /\blet me\b|^(?:(?:so|ok|okay),?\s+)?(?:now|next|first)\b|(?:'ll|will|'m|am|to) (?:now|next|first)\b|\b(?:now|next)$/;
const EN_WAITS =
  /\b(?:you|if|once|when|until|before|after|every|always|later|tomorrow|as|back|with|only|for now|\w+day|in (?!the\b|your\b))\b/;

/** An announcement is short, and a reply that repeats itself without end must not be searched at length. */
const MAX_SENTENCE_CHARS = 120;

/** Whether the last sentence says that the writer now does something it needs a tool for. */
export function saysItWillAct(text: string): boolean {
  const end = text.trimEnd();
  const last = end.slice(end.lastIndexOf("\n") + 1).trimStart();
  // A list, table, quote, heading or code block at the end is content, not an announcement.
  if (!last || /^(?:[-*+>#|`]|\d+[.)、])/.test(last) || /[?？]|请(?!稍等)|\bplease\b/i.test(last))
    return false;
  const line = last
    .slice(-4 * MAX_SENTENCE_CHARS)
    .replace(/「[^」]*」|“[^”]*”|"[^"]*"|`[^`]*`|\*\*/g, (s) => (s === "**" ? "" : "…"));
  const sentences = line.split(/[。！!]|\.(?=\s|$)/).flatMap((s) => s.replace(/[：:…\s]+$/, "").trim() || []);
  if (/^请?稍等/.test(sentences.at(-1) ?? "")) sentences.pop();
  const sentence = sentences.at(-1)?.toLowerCase().replaceAll("’", "'") ?? "";
  // What follows a colon is what was announced.
  if (sentence.length > MAX_SENTENCE_CHARS || /[：:]/.test(sentence)) return false;
  const zh = sentence.replaceAll(",", "，");
  if (ZH_ANNOUNCES.test(zh)) return !ZH_WAITS.test(zh.replace(/[帮给为]你|你的(?!确认|同意|回复)/g, ""));
  return EN_ANNOUNCES.test(sentence) && EN_NOW.test(sentence) && !EN_WAITS.test(sentence);
}
