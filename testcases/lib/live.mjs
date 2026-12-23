// The shared frame of a model-run part: when it cannot run, how much it may spend, and how an answer is
// read. What makes an answer right is decided by each case's own code, never by another model.
import { ARMS, VENDORS, TokenBudgetError, liveBlocker, modelCallFailure, prepareArm, runAgentTurn } from './agent-run.mjs';

/** Why this run cannot start, or null. */
export function liveReason(ctx) {
  const { vendor = 'anthropic', model = null, fake = false } = ctx.live ?? {};
  if (!Object.hasOwn(VENDORS, vendor)) return `厂商 ${vendor} 不是 ${Object.keys(VENDORS).join('|')}`;
  if (!model) return '没有指定模型：用 --vendor 和 --model，或设环境变量 NEXTEDA_LIVE_MODEL';
  return liveBlocker(ctx, vendor, { fake });
}

export const notRun = (checks, reason, source) =>
  checks.map(([id, title, expected, opts]) => ({ id, title, expected, actual: '未运行', status: 'unverified', reason: `未运行：${reason}`, source, evidence: [], ...(opts?.scored === false ? { scored: false } : {}) }));

/** The arm a run uses (C unless the arms runner picks another), and how it is named in a check title. */
export function armOf(ctx) {
  const arm = ctx.live?.arm ?? 'C';
  if (!Object.hasOwn(ARMS, arm)) throw new Error(`unknown arm ${arm}`);
  return arm;
}
const armTitle = arm => (arm === 'C' ? '' : `${arm} 组：`);

/**
 * Run one turn and judge it. `checks` lists `[id, title, expected, { scored: false }?]` (a reference check is
 * recorded, not scored); `fakeTransport(arm)` is the scripted model for that arm. `judge(transcript)` resolves
 * a Map id → `{ ok, actual }` or `{ unverified: reason, actual }`, or `{ outcomes, metrics }` with the run's
 * counts for the arms comparison. A run that hits the step or token limit fails every check (and leaves a
 * record of where it stopped); a call the vendor did not serve is "not run".
 */
export async function runLive(ctx, { checks, source, evidenceName, turn, fakeTransport, judge }) {
  const blocker = liveReason(ctx);
  if (blocker) return notRun(checks, blocker, source);
  const { vendor = 'anthropic', model, fake = false } = ctx.live;
  const arm = armOf(ctx);
  const who = `${fake ? '脚本化假传输（不是模型实测）：' : '真实模型：'}${armTitle(arm)}`;
  const row = ([id, title, expected, opts], outcome, evidence) => ({
    id,
    title: `${who}${title}`,
    expected,
    actual: outcome.actual,
    status: outcome.unverified ? 'unverified' : outcome.ok ? 'pass' : 'fail',
    ...(outcome.unverified ? { reason: outcome.unverified } : {}),
    ...(opts?.scored === false ? { scored: false } : {}),
    source,
    evidence,
  });
  const skills = await prepareArm(ctx, turn.project, arm);
  // `ctx.live.transport` is only set by tests; the command line cannot provide one.
  const transport = fake ? fakeTransport(arm) : ctx.live.transport;
  const started = Date.now();
  let transcript;
  try {
    transcript = await runAgentTurn(ctx, { ...turn, vendor, model, transport, arm, skills });
  } catch (err) {
    const stopped = err instanceof TokenBudgetError ? `超过 token 上限 ${turn.tokenBudget}` : /exceeded maxStepsPerTurn/.test(err?.message) ? `超过 ${turn.maxSteps} 轮仍没有交出答案` : null;
    if (stopped) {
      // An interrupted run is kept, with where it stopped (#356: failed and interrupted runs stay on record).
      const evidence = [ctx.writeEvidence(evidenceName, { vendor, model, arm, scriptedTransportNotAModel: fake, stopped, durationMs: Date.now() - started })];
      return checks.map(check => row(check, { ok: false, actual: stopped }, evidence));
    }
    const { keyEnv } = VENDORS[vendor];
    const reason = modelCallFailure(err, { [keyEnv]: ctx.env(keyEnv) });
    if (!reason) throw err;
    return notRun(checks, reason, source);
  }
  const durationMs = Date.now() - started;
  const judged = await judge(transcript);
  const outcomes = judged instanceof Map ? judged : judged.outcomes;
  const metrics = judged instanceof Map ? null : judged.metrics;
  const evidence = [
    ctx.writeEvidence(evidenceName, {
      vendor,
      model,
      arm,
      scriptedTransportNotAModel: fake,
      durationMs,
      usage: transcript.usage,
      confirmations: transcript.confirmations,
      metrics,
      events: transcript.events,
      finalText: transcript.finalText,
      packCatalog: transcript.packCatalog,
      packsRead: transcript.packsRead,
      outcomes: Object.fromEntries(outcomes),
    }),
  ];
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
