// Run one user turn of the real NextEDA agent runtime (packages/agent-runtime) against the real host
// and return a transcript the case judges. The model comes from the vendor APIs through the
// runtime's own transport; tests can pass a scripted transport instead (then it is not a model run).
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const VENDORS = {
  anthropic: { provider: 'anthropic', keyEnv: 'ANTHROPIC_API_KEY' },
  openai: { provider: 'openai', keyEnv: 'OPENAI_API_KEY' },
  gemini: { provider: 'gemini', keyEnv: 'GEMINI_API_KEY' },
};

/** Why a live run cannot start here, or null. Names the missing variable or build step. */
export function liveBlocker(ctx, vendor, { fake = false } = {}) {
  const info = VENDORS[vendor];
  if (!info) return `unknown vendor ${vendor}`;
  if (!fake && !ctx.env(info.keyEnv)) return `缺环境变量 ${info.keyEnv}`;
  if (!fs.existsSync(runtimeEntry(ctx.repoRoot))) {
    return '缺 Agent 运行时的构建产物：pnpm install --frozen-lockfile && pnpm -C packages/agent-runtime build';
  }
  return null;
}

const runtimeEntry = repoRoot => path.join(repoRoot, 'packages', 'agent-runtime', 'dist', 'index.js');

/**
 * `confirm(request)` answers host confirmations (a person's job): the default declines everything.
 * Reports the summed token usage to the runner (`ctx.recordUsage`) for the run record.
 * Resolves `{ events, finalText, usage, models, confirmations, tools }`; `events` is in order, each
 * `{ type: 'tool_call', name, args }` or `{ type: 'assistant_text', text }`.
 */
export async function runAgentTurn(ctx, { vendor, model, prompt, project, transport, effort = 'medium', confirm = async () => false, maxSteps = 12 }) {
  const runtime = await import(pathToFileURL(runtimeEntry(ctx.repoRoot)).href);
  const confirmations = [];
  const server = ctx.hostCommand(project);
  const host = await runtime.StdioMcpClient.connect(server, undefined, {
    onConfirmationRequest: async request => {
      const approved = await confirm(request);
      confirmations.push({ tool: request.tool ?? null, approved });
      return approved;
    },
  });
  const events = [];
  const usage = { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0, reasoningTokens: 0 };
  const models = new Set();
  try {
    const agent = new runtime.LeadEngineerAgent({
      projectRoot: project,
      target: { provider: VENDORS[vendor]?.provider ?? vendor, model, effort },
      transport: transport ?? new runtime.OfficialSdkTransport(),
      policy: new runtime.PolicyEngine({ approvalHandler: async () => false }),
      host,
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
    ctx.recordUsage?.({ ...usage, models: [...models] });
    return { events, finalText, usage, models: [...models], confirmations, tools };
  } finally {
    await host.close();
  }
}
