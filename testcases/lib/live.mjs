// The shared frame of a model-run part: when it cannot run, how much it may spend, and how an answer is
// read. What makes an answer right is decided by each case's own code, never by another model.
import { VENDORS, TokenBudgetError, liveBlocker, modelCallFailure, runAgentTurn } from './agent-run.mjs';

/** Why this run cannot start, or null. */
export function liveReason(ctx) {
  const { vendor = 'anthropic', model = null, fake = false } = ctx.live ?? {};
  if (!Object.hasOwn(VENDORS, vendor)) return `厂商 ${vendor} 不是 ${Object.keys(VENDORS).join('|')}`;
  if (!model) return '没有指定模型：用 --vendor 和 --model，或设环境变量 NEXTEDA_LIVE_MODEL';
  return liveBlocker(ctx, vendor, { fake });
}

export const notRun = (checks, reason, source) =>
  checks.map(([id, title, expected]) => ({ id, title, expected, actual: '未运行', status: 'unverified', reason: `未运行：${reason}`, source, evidence: [] }));

/**
 * Run one turn and judge it. `checks` lists `[id, title, expected]`; `judge(transcript)` resolves a Map
 * id → `{ ok, actual }` or `{ unverified: reason, actual }`. A run that hits the step or token limit fails
 * every check; a call the vendor did not serve is "not run".
 */
export async function runLive(ctx, { checks, source, evidenceName, turn, fakeTransport, judge }) {
  const blocker = liveReason(ctx);
  if (blocker) return notRun(checks, blocker, source);
  const { vendor = 'anthropic', model, fake = false } = ctx.live;
  const who = fake ? '脚本化假传输（不是模型实测）：' : '真实模型：';
  const row = ([id, title, expected], outcome, evidence) => ({
    id,
    title: `${who}${title}`,
    expected,
    actual: outcome.actual,
    status: outcome.unverified ? 'unverified' : outcome.ok ? 'pass' : 'fail',
    ...(outcome.unverified ? { reason: outcome.unverified } : {}),
    source,
    evidence,
  });
  // `ctx.live.transport` is only set by tests; the command line cannot provide one.
  const transport = fake ? fakeTransport() : ctx.live.transport;
  let transcript;
  try {
    transcript = await runAgentTurn(ctx, { ...turn, vendor, model, transport });
  } catch (err) {
    const stopped = err instanceof TokenBudgetError ? `超过 token 上限 ${turn.tokenBudget}` : /exceeded maxStepsPerTurn/.test(err?.message) ? `超过 ${turn.maxSteps} 轮仍没有交出答案` : null;
    if (stopped) return checks.map(check => row(check, { ok: false, actual: stopped }, []));
    const { keyEnv } = VENDORS[vendor];
    const reason = modelCallFailure(err, { [keyEnv]: ctx.env(keyEnv) });
    if (!reason) throw err;
    return notRun(checks, reason, source);
  }
  const outcomes = await judge(transcript);
  const evidence = [ctx.writeEvidence(evidenceName, { vendor, model, scriptedTransportNotAModel: fake, usage: transcript.usage, events: transcript.events, finalText: transcript.finalText, packCatalog: transcript.packCatalog, packsRead: transcript.packsRead, outcomes: Object.fromEntries(outcomes) })];
  return checks.map(check => row(check, outcomes.get(check[0]) ?? { ok: false, actual: '没有判定' }, evidence));
}

/** The last ```json block of the reply, parsed, or null. */
export function jsonAnswer(text) {
  const blocks = [...String(text).matchAll(/```json\s*\n([\s\S]*?)\n\s*```/g)];
  if (!blocks.length) return null;
  try {
    const value = JSON.parse(blocks.at(-1)[1]);
    return value && typeof value === 'object' ? value : null;
  } catch {
    return null;
  }
}

export const toolCall = (id, name, args = {}) => ({ type: 'tool_call', id, name, arguments: args });

/** A scripted ModelTransport: each entry is the blocks of one reply; the last one repeats. */
export function scriptedReplies(replies, usage = { inputTokens: 1200, outputTokens: 300 }) {
  let next = 0;
  return {
    async complete() {
      const blocks = replies[Math.min(next, replies.length - 1)];
      next += 1;
      return { role: 'assistant', origin: 'scripted', blocks, usage };
    },
  };
}
