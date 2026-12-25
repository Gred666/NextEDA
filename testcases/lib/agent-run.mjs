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
 * The three arms of the comparison (#356, docs/模型对照实验.md): the same runtime, model, limits and prompt;
 * only what the model gets differs. A: no host, no packs, only the local command tool. B: A plus the skill
 * packs as text (catalog in the system prompt, files under references/skills/). C: the full NextEDA.
 */
export const ARMS = {
  A: '通用 Agent：不接宿主和插件，只有工程目录里的本地命令，另给嘉立创文件的格式说明',
  B: 'Agent 加技能：同 A，另给技能包目录和技能包、踩坑库文件（只作为文字）',
  C: '完整 NextEDA：宿主、插件、技能包、审查子 Agent',
};

/** Where arm B finds the packs' files in its project. */
export const SKILLS_DIR = 'references/skills';

/**
 * The format notes arms A and B get in place of the official CLI and documents the plan gave arm A
 * (#356): what the fields of a JLCEDA netlist, BOM, placement file, board snapshot, Gerber and drill file
 * mean. Arm C reads the same files through its plugins, which know these formats.
 */
export const FORMAT_NOTES = { source: 'testcases/arms/references/jlceda-file-formats.md', dest: 'references/jlceda-file-formats.md' };
const FORMAT_NOTE_LINE = `工程的 ${FORMAT_NOTES.dest} 写了嘉立创网表（.enet）、BOM、坐标文件、板子快照、Gerber 和钻孔文件的字段说明，用本地命令读。`;

/** The Layer 1 packs and the repository's pitfall notes, as files arm B gets to read: relative path → source. */
export function skillFiles(repoRoot, plugins) {
  const files = {};
  for (const [id, p] of plugins) {
    if (p.kind !== 'pack') continue;
    for (const rel of p.files) files[`${SKILLS_DIR}/${id}/${rel}`] = path.join(p.dir, ...rel.split('/'));
  }
  const pitfalls = path.join(repoRoot, 'docs', 'PITFALLS');
  for (const name of fs.readdirSync(pitfalls).filter(n => n.endsWith('.md')).sort()) {
    files[`${SKILLS_DIR}/PITFALLS/${name}`] = path.join(pitfalls, name);
  }
  return files;
}

/**
 * Set the project up for an arm, before the run is timed or the tree hashed: arms A and B get the format
 * notes, arm B the pack files too. Returns what the lead's system prompt gets for that arm, or null (C).
 */
export async function prepareArm(ctx, project, arm = 'C') {
  if (!Object.hasOwn(ARMS, arm)) throw new Error(`unknown arm ${arm}`);
  if (arm === 'C') return null;
  const notes = path.join(project, ...FORMAT_NOTES.dest.split('/'));
  fs.mkdirSync(path.dirname(notes), { recursive: true });
  fs.copyFileSync(path.join(ctx.repoRoot, ...FORMAT_NOTES.source.split('/')), notes);
  if (arm === 'A') return FORMAT_NOTE_LINE;
  const files = skillFiles(ctx.repoRoot, ctx.plugins);
  for (const [rel, src] of Object.entries(files)) {
    const dest = path.join(project, ...rel.split('/'));
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(src, dest);
  }
  // The same catalog text arm C gets, built the same way through a host that is closed before the run,
  // plus where the files are: B has no pack_read.
  const runtime = await import(pathToFileURL(runtimeEntry(ctx.repoRoot)).href);
  const host = await runtime.StdioMcpClient.connect(ctx.hostCommand(project), undefined, { onConfirmationRequest: async () => false });
  try {
    const catalog = await runtime.buildPackCatalog(host);
    return `${catalog}\n\n这些技能包文件已拷到工程的 ${SKILLS_DIR}/<插件 id>/ 下（踩坑记录在 ${SKILLS_DIR}/PITFALLS/），没有 pack_read 工具，用本地命令读。\n${FORMAT_NOTE_LINE}`;
  } finally {
    await host.close();
  }
}

/** Project files a command names (by relative path or file name), for the files a run read. */
function filesNamed(project, command) {
  const found = [];
  const walk = dir => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      if (e.name.startsWith('.')) continue;
      const full = path.join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else {
        const rel = path.relative(project, full).split(path.sep).join('/');
        if (command.includes(rel) || command.includes(e.name)) found.push(rel);
      }
    }
  };
  walk(project);
  return found;
}

/** The local commands of a finished turn, from the agent's history: `{ name, args, result: { isError }, files }`. */
function localCommands(history, project) {
  const calls = new Map();
  const out = [];
  for (const message of history) {
    for (const block of message.blocks ?? []) {
      if (block.type === 'tool_call' && block.name === 'exec_project_command') calls.set(block.id, block.arguments ?? {});
      if (block.type === 'tool_result' && block.name === 'exec_project_command' && calls.has(block.call_id)) {
        const args = calls.get(block.call_id);
        out.push({ name: 'exec_project_command', args, result: { isError: block.is_error === true }, files: block.is_error ? [] : filesNamed(project, String(args.command ?? '')) });
      }
    }
  }
  return out;
}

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
 * `arm` picks what the model gets (ARMS); A and B run with no host, `skills` is arm B's catalog from
 * `prepareArm`. Local commands are in `results` too (`name: 'exec_project_command'`, with the project
 * `files` a successful command named), for every arm.
 */
export async function runAgentTurn(ctx, { vendor, model, prompt, project, transport, effort = 'medium', confirm = async () => false, maxSteps = 12, maxTokens, tokenBudget, pin = [], approveTools = [], arm = 'C', skills = null }) {
  const runtime = await import(pathToFileURL(runtimeEntry(ctx.repoRoot)).href);
  if (arm !== 'C') return runWithoutHost(runtime, ctx, { vendor, model, prompt, project, transport, effort, maxSteps, maxTokens, tokenBudget, arm, skills });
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
  let overLimit = false;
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
      // Windows runs no command without the guard, here as in the app.
      commandGuard: { hostBin: ctx.hostCommand(project).command },
      target: { provider: VENDORS[vendor]?.provider ?? vendor, model, effort, ...(maxTokens ? { maxTokens } : {}) },
      transport: capped,
      // Every request for the person's approval is refused, except for the tools a case names: read-only
      // lookups it cannot run without, which a person would allow.
      policy: new runtime.PolicyEngine({ approvalHandler: async request => ({ approved: approveTools.some(tool => request.action.endsWith(`__${tool}`)) }) }),
      host,
      ...(packCatalog ? { skillsMarkdown: packCatalog } : {}),
      maxStepsPerTurn: maxSteps,
      onEvent: event => {
        if (event.type === 'step_limit_reached' && event.role === 'lead') overLimit = true;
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
    // The runtime closes such a turn with a note to the person; a run judges it as never answering.
    if (overLimit) throw new Error(`exceeded maxStepsPerTurn (${maxSteps})`);
    const finalText = reply.blocks.filter(b => b.type === 'text').map(b => b.text).join('\n');
    events.push({ type: 'assistant_text', text: finalText });
    results.push(...localCommands(agent.getHistory(), project));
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

/** Arms A and B: the same runtime and policy, with no host attached (only the local command tool). */
async function runWithoutHost(runtime, ctx, { vendor, model, prompt, project, transport, effort, maxSteps, maxTokens, tokenBudget, arm, skills }) {
  const events = [];
  let overLimit = false;
  const usage = { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0, reasoningTokens: 0 };
  const models = new Set();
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
  if (!skills) throw new Error(`arm ${arm} needs what prepareArm returns (the format notes, and for B the skill catalog)`);
  try {
    const agent = new runtime.LeadEngineerAgent({
      projectRoot: project,
      // Windows runs no command without the guard, here as in the app.
      commandGuard: { hostBin: ctx.hostCommand(project).command },
      target: { provider: VENDORS[vendor]?.provider ?? vendor, model, effort, ...(maxTokens ? { maxTokens } : {}) },
      transport: capped,
      policy: new runtime.PolicyEngine({ approvalHandler: async () => false }),
      skillsMarkdown: skills,
      maxStepsPerTurn: maxSteps,
      onEvent: event => {
        if (event.type === 'step_limit_reached' && event.role === 'lead') overLimit = true;
        if (event.type === 'usage') {
          models.add(`${event.provider}/${event.model}`);
          for (const key of Object.keys(usage)) usage[key] += event.usage[key] ?? 0;
        }
        if (event.type === 'tool_called') events.push({ type: 'tool_call', name: event.name, args: event.args });
        if (event.type === 'tool_blocked') events.push({ type: 'tool_call', name: event.name, args: {}, blocked: true });
      },
    });
    const reply = await agent.runTurn(prompt);
    // The runtime closes such a turn with a note to the person; a run judges it as never answering.
    if (overLimit) throw new Error(`exceeded maxStepsPerTurn (${maxSteps})`);
    const finalText = reply.blocks.filter(b => b.type === 'text').map(b => b.text).join('\n');
    events.push({ type: 'assistant_text', text: finalText });
    const results = localCommands(agent.getHistory(), project);
    // Declined commands are the arms' confirmations: the policy asks the person (who says no) the way the host does in C.
    const confirmations = events.filter(e => e.blocked).map(e => ({ tool: e.name, approved: false }));
    const tools = [{ name: 'exec_project_command', annotations: null }];
    return { events, finalText, usage, models: [...models], confirmations, tools, results, packCatalog: skills, packsRead: [] };
  } finally {
    if (models.size) ctx.recordUsage?.({ ...usage, models: [...models] });
  }
}
