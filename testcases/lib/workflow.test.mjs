// #546 across processes: the built agent runtime runs a workflow against the real host and a real plugin,
// with a scripted model. What passes a step is what the host recorded, so its answers are what is tried here.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { hostEnv, resolveHostBinary } from './host.mjs';

const repoRoot = fileURLToPath(new URL('../../', import.meta.url)).replace(/[\\/]$/, '');
const RUNTIME = path.join(repoRoot, 'packages/agent-runtime/dist/index.js');
const CHECK = 'nexteda_script_check__script_check';
const BOARD = 'hardware/board.json';
const FLOW = `name: 审板子
description: 查板宽，复核，问用户，再交
steps:
  check: { role: lead, do: 查, pass: ${CHECK} }
  review: { role: reviewer, do: 审, needs: check, redo: { step: check, times: 2 } }
  ok: { confirm: 行吗, needs: review }
  ship: { role: lead, do: 交, needs: ok }
`;

function hostMissing() {
  try {
    resolveHostBinary(repoRoot);
  } catch (error) {
    return error.message;
  }
  return fs.existsSync(RUNTIME) ? false : 'build packages/agent-runtime first';
}
const it = (name, run) => test(name, { skip: hostMissing() }, run);

const text = said => [{ type: 'text', text: said }];
const call = (name, args) => [{ type: 'tool_call', id: `c${Math.random()}`, name, arguments: args }];
const verdict = more => call('submit_review', { subject: '板子', outcome: 'no_issues', summary: '看过', files: [BOARD], ...more });

/** A project, and `open()` for the application started on it: a host process and what a run needs. */
async function setup(t) {
  const runtime = await import(pathToFileURL(RUNTIME).href);
  const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-workflow-')));
  const project = path.join(tmp, 'project');
  const plugins = path.join(tmp, 'plugins');
  const userDataDir = path.join(tmp, 'data');
  fs.cpSync(path.join(repoRoot, 'plugins/script-check'), path.join(plugins, 'script-check'), { recursive: true });
  fs.mkdirSync(path.join(project, 'hardware'), { recursive: true });
  const write = (name, content) => fs.writeFileSync(path.join(project, name), content);
  write('project.md', '## 需求\n\n- [R-1] 板宽 50 mm。\n');
  write(BOARD, '{"width":50}');
  const hosts = [];
  t.after(async () => {
    for (const host of hosts) await host.close();
    fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  });

  const width = (file = path.join(project, BOARD)) => call(CHECK, { script: 'const w = json(files[0]).width; check("50 mm", w === 50, w)', files: [file] });
  /** `script(turn)`: what the model says instead of doing what its step has to pass. */
  async function open(script = () => undefined) {
    const command = runtime.StdioMcpClient.buildHostCommand({ hostBinary: resolveHostBinary(repoRoot), projectDir: project, pluginsDir: plugins });
    const env = { ...hostEnv(process.env), NEXTEDA_DATA_DIR: userDataDir, NEXTEDA_CACHE_DIR: path.join(tmp, 'cache') };
    const host = await runtime.StdioMcpClient.connect({ ...command, env }, undefined, { onConfirmationRequest: async () => true });
    hosts.push(host);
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
    return { host, ask, options, started, briefs, begin, evidence };
  }
  return { runtime, project, userDataDir, write, open };
}

it('lets a step through on what the host recorded of it', async t => {
  const { open } = await setup(t);
  const app = await open();
  const runner = await app.begin();
  assert.equal((await runner.run()).paused?.reason, 'confirm', JSON.stringify(runner.state.paused));
  assert.deepEqual(app.started, ['check', 'review']);
  const [checked, reviewed] = await app.evidence();
  assert.deepEqual([checked.source, checked.verdict, checked.stale, Object.keys(checked.boundFiles)], ['tool', 'pass', false, [BOARD]]);
  assert.deepEqual([reviewed.review.independent, reviewed.review.outcome, reviewed.stale], [true, 'no_issues', false]);
  const passed = id => runner.state.steps.get(id).result.checks;
  assert.deepEqual(passed('check'), [{ check: CHECK, run: checked.run.uri, evidence: checked.recordId, files: [BOARD] }]);
  assert.deepEqual(passed('review'), [{ check: 'review', evidence: reviewed.recordId, files: [BOARD] }]);
  assert.equal(runner.answer('ok', 1, 'approve'), undefined);
  assert.equal((await runner.run()).status, 'completed');
});

it('goes back for a check that found something, and for a review that does not say what it looked at', async t => {
  const { open, write } = await setup(t);
  write(BOARD, '{"width":48}');
  const app = await open(({ step, request, run }) => {
    if (step === 'review' && request === 1 && run === 1) return verdict({ files: [] });
  });
  const runner = await app.begin();
  assert.equal((await runner.run()).paused.reason, 'not_passed');
  assert.match(runner.state.paused.message, /50 mm（fail）/);
  assert.deepEqual(await app.evidence(), []);
  write(BOARD, '{"width":50}');
  runner.retry('check');
  await runner.run();
  assert.deepEqual(app.started, ['check', 'check', 'review', 'check', 'review']);
  assert.match(app.briefs.at(-2).brief, /没有写明看过哪些文件/);
  assert.equal(runner.state.paused.reason, 'confirm');
});

it('reviews again what changed under the review, a requirement too, without going back', async t => {
  const { open, write } = await setup(t);
  const app = await open(({ step, request, run }) => {
    if (step !== 'review' || request !== 1) return;
    if (run === 1) write(BOARD, '{"width":50, "layers":4}');
    if (run === 2) write('project.md', '## 需求\n\n- [R-1] 板宽 60 mm。\n');
    return run === 1 ? verdict() : verdict({ files: [], dependsOn: ['req:R-1'] });
  });
  const runner = await app.begin();
  await runner.run();
  assert.equal(runner.state.paused.reason, 'confirm', JSON.stringify(runner.state.paused));
  assert.equal(app.started.filter(s => s === 'review').length, 3, app.started.join());
  assert.equal(runner.state.rounds.checks.size, 0);
});

it('has it done again when the file is changed after the review', async t => {
  const { open, write } = await setup(t);
  const app = await open();
  const runner = await app.begin();
  await runner.run();
  write(BOARD, '{"width":50, "layers":4}');
  runner.answer('ok', 1, 'approve');
  await runner.run();
  assert.deepEqual(app.started, ['check', 'review', 'check', 'review']);
  assert.deepEqual([runner.state.steps.get('ok').status, runner.state.steps.get('ok').runs], ['asking', 2]);
});

it('waits while the project is with the person, and goes on once it is taken back', async t => {
  const { open } = await setup(t);
  const app = await open(async ({ step, request, run }) => {
    if (step === 'review' && request === 1 && run === 1) await app.ask('workspace_handover_to_user', { reason: '用户要改' });
  });
  const runner = await app.begin();
  await runner.run();
  assert.equal(runner.state.paused.reason, 'host', JSON.stringify(runner.state.paused));
  assert.match(runner.state.paused.message, /baton is held by the user[\s\S]*接回工程/);
  assert.equal(runner.state.rounds.checks.size, 0);
  await runner.run();
  assert.deepEqual(app.started, ['check', 'review']);
  await app.ask('workspace_reclaim_from_user');
  assert.equal(runner.retry('review'), undefined);
  assert.equal((await runner.run()).paused.reason, 'confirm');
  assert.deepEqual(app.started, ['check', 'review', 'review']);
});

it('counts a check on a work copy for that copy, and no longer once it is thrown away', async t => {
  const { open, write, project } = await setup(t);
  const copied = path.join(project, '.nexteda/workcopy/w1', BOARD);
  const app = await open(async ({ step, request, run, width }) => {
    if (step !== 'check' || request !== 1 || run > 1) return;
    await app.ask('workspace_create_workcopy', { runId: 'w1' });
    return width(copied);
  });
  const runner = await app.begin();
  await runner.run();
  const [check] = runner.state.steps.get('check').result.checks;
  assert.deepEqual([check.workcopy, check.files], ['w1', [BOARD]]);
  await app.ask('workspace_discard_workcopy', { runId: 'w1' });
  write(BOARD, '{"width":50, "layers":4}');
  await runner.run();
  assert.deepEqual(app.started, ['check', 'review', 'check', 'review']);
});
