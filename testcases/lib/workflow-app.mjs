// One application on a project, for workflow.test.mjs: the built agent runtime, the real host and a scripted
// model. Run by itself (`node workflow-app.mjs <folder> <step>`) it starts the workflow, prints the run's id
// and the host's process once `step` is with its model, and stays there until it is killed.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { hostEnv, resolveHostBinary } from './host.mjs';

export const repoRoot = fileURLToPath(new URL('../../', import.meta.url)).replace(/[\\/]$/, '');
export const RUNTIME = path.join(repoRoot, 'packages/agent-runtime/dist/index.js');
export const CHECK = 'nexteda_script_check__script_check';
export const BOARD = 'hardware/board.json';
const FLOW = `name: 审板子
description: 查板宽，复核，问用户，再交
steps:
  check: { role: lead, do: 查, pass: ${CHECK} }
  review: { role: reviewer, do: 审, needs: check, redo: { step: check, times: 2 } }
  ok: { confirm: 行吗, needs: review }
  ship: { role: lead, do: 交, needs: ok }
`;

const text = said => [{ type: 'text', text: said }];
export const call = (name, args) => [{ type: 'tool_call', id: `c${Math.random()}`, name, arguments: args }];
export const verdict = more => call('submit_review', { subject: '板子', outcome: 'no_issues', summary: '看过', files: [BOARD], ...more });

/** `script(turn)`: what the model says instead of doing what its step has to pass. */
export async function openApp(folder, script = () => undefined) {
  const runtime = await import(pathToFileURL(RUNTIME).href);
  const project = path.join(folder, 'project');
  const userDataDir = path.join(folder, 'data');
  const width = (file = path.join(project, BOARD)) => call(CHECK, { script: 'const w = json(files[0]).width; check("50 mm", w === 50, w)', files: [file] });
  const command = runtime.StdioMcpClient.buildHostCommand({ hostBinary: resolveHostBinary(repoRoot), projectDir: project, pluginsDir: path.join(folder, 'plugins') });
  const env = { ...hostEnv(process.env), NEXTEDA_DATA_DIR: userDataDir, NEXTEDA_CACHE_DIR: path.join(folder, 'cache') };
  const host = await runtime.StdioMcpClient.connect({ ...command, env }, undefined, { onConfirmationRequest: async () => true });
  const ask = async (name, args = {}) => {
    const said = await host.callTool(name, args);
    assert.equal(said.isError, false, said.text);
    return said.structuredContent;
  };
  await ask('plugins_verify_tool_pins', { pluginId: 'nexteda.script-check' });
  const started = [];
  const briefs = [];
  const transport = {
    async complete(input) {
      const brief = input.history[0].blocks[0].text;
      const step = /This is the step "([^"]+)"/.exec(brief)[1];
      const request = 1 + input.history.filter(m => m.role === 'assistant').length;
      const run = started.filter(s => s === step).length;
      if (request === 1) briefs.push({ step, brief });
      const own = { check: width, review: verdict }[step];
      const blocks = (await script({ step, request, run, width })) ?? (request === 1 && own ? own() : text(`${step} 做完`));
      return { role: 'assistant', origin: input.target.provider, usage: { inputTokens: 10, outputTokens: 1 }, blocks };
    },
  };
  const registry = new runtime.ProviderRegistry();
  const target = { provider: 'deepseek', model: 'deepseek-flash' };
  const options = {
    projectRoot: project,
    userDataDir,
    target,
    transport,
    registry,
    router: new runtime.ModelRouter({ registry, transport, routing: { default: target, overrides: {} }, env: { DEEPSEEK_API_KEY: 'k' } }),
    profiles: new runtime.AgentProfileRegistry(),
    policy: new runtime.PolicyEngine({ approvalHandler: async () => ({ approved: true }) }),
    host,
    onEvent: e => e.kind === 'step_started' && started.push(e.step),
  };
  const begin = async () => {
    const file = { ...runtime.parseWorkflow(FLOW), id: 'flow', source: 'user', file: 'flow.yaml', text: FLOW };
    const { runner, problems } = await runtime.WorkflowRunner.start(file, new Map(), options);
    assert.ok(runner, JSON.stringify(problems));
    return runner;
  };
  const evidence = async () => (await ask('workspace_list_evidence')).evidence;
  return { runtime, host, ask, options, started, briefs, begin, evidence };
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [, , folder, until] = process.argv;
  let runner;
  const app = await openApp(folder, async ({ step }) => {
    if (step !== until) return;
    console.log(JSON.stringify({ runId: runner.state.runId, host: app.host.transport.pid }));
    await new Promise(() => setInterval(() => {}, 1000));
  });
  runner = await app.begin();
  await runner.run();
  runner.answer('ok', 1, 'approve');
  await runner.run();
}
