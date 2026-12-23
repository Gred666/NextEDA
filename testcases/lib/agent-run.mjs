// Run one user turn of the real NextEDA agent runtime (packages/agent-runtime) against the real host
// and return a transcript the case judges. The model comes from the vendor APIs through the
// runtime's own transport; tests can pass a scripted transport instead (then it is not a model run).
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
// The runtime's own vendor presets (wire protocol, endpoint, key variable), read from source:
// Node 24+ strips the types, so this needs no build.
import { BUILTIN_PROVIDER_PRESETS } from '../../packages/agent-runtime/src/models/registry.ts';

/** The vendors the desktop app offers (besides a custom endpoint). */
const VENDOR_IDS = ['anthropic', 'openai', 'gemini', 'deepseek', 'qwen'];

export const VENDORS = Object.fromEntries(
  VENDOR_IDS.map(id => {
    const preset = BUILTIN_PROVIDER_PRESETS.find(p => p.id === id);
    return [id, { provider: preset.id, keyEnv: preset.apiKeys[0].replace(/^\$/, '') }];
  }),
);

/** Text safe to print or record: no key value, and no masked key echoed back by a vendor's error. */
export function redact(text, env = process.env) {
  let out = String(text);
  for (const { keyEnv } of Object.values(VENDORS)) {
    const value = env[keyEnv]?.trim();
    if (value) out = out.replaceAll(value, `<${keyEnv}>`);
  }
  return out.replace(/(api[ _-]?key(?: provided)?\s*(?:is\s*)?[:=]\s*)[^\s,.'"}]*[*][^\s,'"}]*/gi, '$1<redacted>');
}

/**
 * A model call the vendor did not serve (key, balance, quota, rate limit, outage, network): the case did not run.
 * Null for anything else, including a 400 for a request we built wrong, which stays a failure.
 */
export function modelCallFailure(err, env = process.env) {
  const status = err?.status;
  const unavailable =
    status === 401 || status === 402 || status === 403 || status === 429 || status >= 500 ||
    (status === 400 && /arrearage/i.test(`${err.code ?? ''} ${err.message}`)) ||
    /^APIConnection/.test(err?.constructor?.name ?? '');
  return unavailable ? `模型调用失败（${status ? `HTTP ${status}` : '网络'}）：${redact(err.message, env).slice(0, 300)}` : null;
}

export class TokenBudgetError extends Error {
  constructor(used, budget) {
    super(`token budget exceeded: ${used} of ${budget}`);
    this.name = 'TokenBudgetError';
  }
}

/** Why a live run cannot start here, or null. Names the missing variable or build step. */
export function liveBlocker(ctx, vendor, { fake = false } = {}) {
  if (!Object.hasOwn(VENDORS, vendor)) return `unknown vendor ${vendor}`;
  const { keyEnv } = VENDORS[vendor];
  if (!fake && !ctx.env(keyEnv)?.trim()) return `缺环境变量 ${keyEnv}`;
  if (!fs.existsSync(runtimeEntry(ctx.repoRoot))) {
    return '缺 Agent 运行时的构建产物：pnpm install --frozen-lockfile && pnpm -C packages/agent-runtime build';
  }
  return null;
}

const runtimeEntry = repoRoot => path.join(repoRoot, 'packages', 'agent-runtime', 'dist', 'index.js');

/**
 * `confirm(request)` answers host confirmations (a person's job): the default declines everything.
 * Reports the summed token usage to the runner (`ctx.recordUsage`) for the run record.
 * Resolves `{ events, finalText, usage, models, confirmations, tools, results, packCatalog, packsRead }`;
 * `packCatalog` is the skill-pack catalog the lead got in its system prompt, built the way the desktop app
 * builds it (`buildPackCatalog` over the packs the host verified), or '' when the host serves none;
 * `packsRead` lists the pack files the lead read, `{ pluginId, path, ok }`, in call order. `events` is in order, each
 * `{ type: 'tool_call', name, args }` or `{ type: 'assistant_text', text }`; `results` are the host's
 * answers, `{ name, args, result }`. `pin` lists plugins whose tools the run approves for the model, as a
 * person would. `maxTokens` caps one reply; past `tokenBudget` (input plus output) no further request is sent.
 */
export async function runAgentTurn(ctx, { vendor, model, prompt, project, transport, effort = 'medium', confirm = async () => false, maxSteps = 12, maxTokens, tokenBudget, pin = [] }) {
  const runtime = await import(pathToFileURL(runtimeEntry(ctx.repoRoot)).href);
  const confirmations = [];
  const server = ctx.hostCommand(project);
  let pinning = false;
  const host = await runtime.StdioMcpClient.connect(server, undefined, {
    onConfirmationRequest: async request => {
      if (pinning) return true;
      const approved = await confirm(request);
      confirmations.push({ tool: request.tool ?? null, approved });
      return approved;
    },
  });
  const events = [];
  const usage = { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0, reasoningTokens: 0 };
  const models = new Set();
  const results = [];
  const send = transport ?? new runtime.OfficialSdkTransport();
  const capped = tokenBudget
    ? {
        complete: async request => {
          const used = usage.inputTokens + usage.outputTokens;
          if (used >= tokenBudget) throw new TokenBudgetError(used, tokenBudget);
          return send.complete(request);
        },
      }
    : send;
  try {
    for (const pluginId of pin) {
      pinning = true;
      const pinned = await host.callTool('plugins_verify_tool_pins', { pluginId });
      pinning = false;
      if (pinned.isError) throw new Error(`pinning ${pluginId} failed: ${pinned.text}`);
    }
    // The skill packs, as the desktop app gives them to the lead (#254): a run without them says nothing
    // about whether the packs help.
    const packCatalog = await runtime.buildPackCatalog(host);
    const callTool = host.callTool.bind(host);
    host.callTool = async (name, args, options) => {
      const result = await callTool(name, args, options);
      results.push({ name, args, result });
      return result;
    };
    const agent = new runtime.LeadEngineerAgent({
      projectRoot: project,
      target: { provider: VENDORS[vendor]?.provider ?? vendor, model, effort, ...(maxTokens ? { maxTokens } : {}) },
      transport: capped,
      policy: new runtime.PolicyEngine({ approvalHandler: async () => false }),
      host,
      ...(packCatalog ? { skillsMarkdown: packCatalog } : {}),
      maxStepsPerTurn: maxSteps,
      onEvent: event => {
        if (event.type === 'usage') {
          models.add(`${event.provider}/${event.model}`);
          for (const key of Object.keys(usage)) usage[key] += event.usage[key] ?? 0;
        }
        if (event.type === 'tool_called') events.push({ type: 'tool_call', name: event.name, args: event.args });
        if (event.type === 'tool_blocked') events.push({ type: 'tool_call', name: event.name, args: {}, blocked: true });
      },
    });
    const tools = (await host.listTools()).map(t => ({ name: t.name, annotations: t.annotations ?? null }));
    const reply = await agent.runTurn(prompt);
    const finalText = reply.blocks.filter(b => b.type === 'text').map(b => b.text).join('\n');
    events.push({ type: 'assistant_text', text: finalText });
    const packsRead = results
      .filter(r => r.name === 'pack_read')
      .map(r => ({ pluginId: r.args?.pluginId ?? null, path: r.args?.path ?? null, ok: !r.result?.isError }));
    return { events, finalText, usage, models: [...models], confirmations, tools, results, packCatalog, packsRead };
  } finally {
    // Also when the turn failed half way: the calls that were answered were billed.
    if (models.size) ctx.recordUsage?.({ ...usage, models: [...models] });
    await host.close();
  }
}
