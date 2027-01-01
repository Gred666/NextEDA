// #546 across processes: the built agent runtime runs a workflow against the real host and a real plugin,
// with a scripted model. What passes a step is what the host recorded, so its answers are what is tried here.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { resolveHostBinary } from './host.mjs';
import { BOARD, CHECK, openApp, RUNTIME, repoRoot, verdict } from './workflow-app.mjs';

function hostMissing() {
  try {
    resolveHostBinary(repoRoot);
  } catch (error) {
    return error.message;
  }
  return fs.existsSync(RUNTIME) ? false : 'build packages/agent-runtime first';
}
const it = (name, run) => test(name, { skip: hostMissing() }, run);

/** A project, and `open()` for the application started on it. */
async function setup(t) {
  const folder = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-workflow-')));
  const project = path.join(folder, 'project');
  const plugins = path.join(folder, 'plugins');
  fs.cpSync(path.join(repoRoot, 'plugins/script-check'), path.join(plugins, 'script-check'), { recursive: true });
  fs.mkdirSync(path.join(project, 'hardware'), { recursive: true });
  const write = (name, content) => fs.writeFileSync(path.join(project, name), content);
  write('project.md', '## 需求\n\n- [R-1] 板宽 50 mm。\n');
  write(BOARD, '{"width":50}');
  const hosts = [];
  t.after(async () => {
    for (const host of hosts) await host.close();
    fs.rmSync(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  });

  const open = async script => {
    const app = await openApp(folder, script);
    hosts.push(app.host);
    return app;
  };
  return { folder, project, write, open };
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

const alive = pid => {
  try {
    return process.kill(pid, 0);
  } catch {
    return false;
  }
};

/**
 * The workflow in a process of its own, killed while `step` is with its model. Its host goes with it on
 * Windows; elsewhere that one sees its input close, ends its plugins and only then gives the project back.
 */
async function killedIn(step, folder, t) {
  const app = spawn(process.execPath, [fileURLToPath(new URL('./workflow-app.mjs', import.meta.url)), folder, step], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
  const gone = once(app, 'exit');
  const said = await Promise.race([once(app.stdout, 'data'), gone.then(() => assert.fail('it ended by itself'))]);
  const { runId, host } = JSON.parse(String(said[0]));
  app.kill('SIGKILL');
  await gone;
  const since = Date.now();
  // It waits three times up to 3 s for a plugin that does not end.
  while (alive(host) && Date.now() - since < 10_000) await sleep(10);
  assert.equal(alive(host), false, 'the host of a killed application stays');
  t.diagnostic(`its host was gone after ${Date.now() - since} ms`);
  return runId;
}
const taken = async (app, runId) => {
  const { runner, problems } = await app.runtime.WorkflowRunner.resume(runId, app.options);
  assert.ok(runner, JSON.stringify(problems));
  return runner;
};

it('is gone on with by another process after the first was killed, and by a third', async t => {
  const { folder, open } = await setup(t);
  const runId = await killedIn('review', folder, t);
  const second = await open();
  const runner = await taken(second, runId);
  assert.deepEqual([runner.state.paused.reason, runner.state.steps.get('review').interrupted], ['closed', true]);
  await runner.run();
  assert.deepEqual([second.started, runner.state.paused.reason], [['review'], 'confirm']);
  await second.host.close();
  const third = await open();
  const last = await taken(third, runId);
  assert.deepEqual(last.state, runner.state);
  assert.equal(last.answer('ok', 1, 'approve'), undefined);
  assert.equal((await last.run()).status, 'completed');
  assert.deepEqual(third.started, ['ship']);
});

it('checks again what was changed after it was killed', async t => {
  const { folder, open, write } = await setup(t);
  const runId = await killedIn('ship', folder, t);
  write(BOARD, '{"width":50, "layers":4}');
  const app = await open();
  const runner = await taken(app, runId);
  await runner.run();
  assert.deepEqual(app.started, ['check', 'review']);
  assert.deepEqual([runner.state.steps.get('ok').status, runner.state.steps.get('ok').runs], ['asking', 2]);
});
