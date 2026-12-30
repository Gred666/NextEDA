// #437 across processes: the built agent runtime, the real host and a scripted model. A reviewing
// subagent's verdict lands in the host's evidence, later sessions rely on it, and it goes
// stale when what it rests on changes.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { liveBlocker } from './agent-run.mjs';
import { resolveHostBinary } from './host.mjs';

const repoRoot = fileURLToPath(new URL('../../', import.meta.url)).replace(/[\\/]$/, '');
const blocked = liveBlocker({ repoRoot, env: () => 'x' }, 'deepseek');
const DOC = '## 需求\n\n- [R-1] 主控用 ESP32-C3。\n- [R-2] USB-C 5V。\n';

async function setup(t) {
  const runtime = await import(pathToFileURL(path.join(repoRoot, 'packages/agent-runtime/dist/index.js')).href);
  const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-review-')));
  const project = path.join(tmp, 'project');
  fs.mkdirSync(path.join(tmp, 'plugins'), { recursive: true });
  fs.mkdirSync(project);
  for (const [name, text] of Object.entries({ 'project.md': DOC, 'board.txt': 'R1 10k\n', 'notes.txt': 'a\n' })) {
    fs.writeFileSync(path.join(project, name), text);
  }
  const hosts = [];
  t.after(async () => {
    for (const host of hosts) await host.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });
  /**
   * One session: a new host process and a new lead with no memory of earlier ones. The lead makes
   * `calls`, one per step; a subagent hands in `verdict` if there is one. Resolves what happened.
   */
  async function session(calls, { verdict, profiles } = {}) {
    const command = runtime.StdioMcpClient.buildHostCommand({
      hostBinary: resolveHostBinary(repoRoot), projectDir: project, pluginsDir: path.join(tmp, 'plugins'),
    });
    const host = await runtime.StdioMcpClient.connect(
      // Node before 25 cannot block the network, and the host then asks to be told that is accepted.
      { ...command, env: { ...process.env, NEXTEDA_NODE: process.execPath, NEXTEDA_ALLOW_NODE_NETWORK: '1', NEXTEDA_DATA_DIR: path.join(tmp, 'data'), NEXTEDA_CACHE_DIR: path.join(tmp, 'cache') } },
      undefined,
      { onConfirmationRequest: async () => true },
    );
    hosts.push(host);
    let step = 0;
    const transport = {
      async complete(input) {
        const answer = blocks => ({ role: 'assistant', origin: input.target.provider, blocks });
        const call = (id, name, args) => answer([{ type: 'tool_call', id, name, arguments: args }]);
        if (input.tools.some(t => t.name === 'delegate_subagent')) {
          let next = calls[step++];
          if (typeof next === 'function') next = next(input.history);
          return next ? call(`l${step}`, ...next) : answer([{ type: 'text', text: 'done' }]);
        }
        if (verdict && input.history.length === 1) return call('v1', 'submit_review', verdict);
        return answer([{ type: 'text', text: 'checked' }]);
      },
    };
    const events = [];
    const agent = new runtime.LeadEngineerAgent({
      projectRoot: project,
      target: { provider: 'deepseek', model: 'm', effort: 'medium' },
      transport,
      host,
      // The reminder comes before the question, so the steps it is about need not happen.
      policy: new runtime.PolicyEngine({ approvalHandler: async r => ({ approved: r.action === 'workspace_discard_workcopy' }) }),
      profiles: profiles ?? new runtime.AgentProfileRegistry(),
      onEvent: e => events.push(e),
    });
    await agent.runTurn('go');
    const listed = await host.callTool('workspace_list_evidence', {});
    const evidence = (listed.structuredContent ?? JSON.parse(listed.text)).evidence;
    await host.close();
    hosts.splice(hosts.indexOf(host), 1);
    const history = agent.getHistory();
    const said = history.flatMap(m => m.blocks).filter(b => b.type === 'tool_result').flatMap(b => b.blocks).map(b => b.text ?? '');
    return { reminders: said.flatMap(text => text.match(/^\[review_recommended\].*/gm) ?? []), evidence, events, history };
  }
  return { session, project, runtime };
}

const delegate = (agent = 'reviewer') => ['delegate_subagent', { agent, brief: 'Find counterexamples.' }];
const exportBundle = ['workspace_export_bundle', { outputPath: 'out.zip' }];
const clean = { subject: '主控选型', outcome: 'no_issues', summary: '核对过 R-1', files: ['board.txt'], dependsOn: ['req:R-1'] };

test('a recorded review holds across sessions until what it rests on changes', { skip: blocked ?? false }, async t => {
  const { session, project } = await setup(t);
  const nothing = await session([exportBundle]);
  assert.match(nothing.reminders[0] ?? '', /no independent review/);

  const reviewed = await session([delegate()], { verdict: clean });
  assert.equal(reviewed.evidence.length, 1, JSON.stringify(reviewed.history));
  const [record] = reviewed.evidence;
  assert.deepEqual(
    { source: record.source, verdict: record.verdict, review: record.review },
    { source: 'inference', verdict: 'unverified', review: { role: 'reviewer', model: 'deepseek/m', independent: true, outcome: 'no_issues', client: 'nexteda-agent-runtime 0.1.0' } },
  );

  assert.deepEqual((await session([exportBundle])).reminders, []);

  // Neither another file nor another requirement is what it rests on.
  fs.writeFileSync(path.join(project, 'notes.txt'), 'b\n');
  fs.writeFileSync(path.join(project, 'project.md'), DOC.replace('5V', '9V'));
  assert.deepEqual((await session([exportBundle])).reminders, []);

  fs.writeFileSync(path.join(project, 'project.md'), DOC.replace('C3', 'S3'));
  const [reminder] = (await session([exportBundle])).reminders;
  assert.match(reminder ?? '', /out of date/);
  assert.match(reminder, /主控选型.*\[R-1\] changed/);
});

test('a review that names a part goes stale with the file, whichever part changed', { skip: blocked ?? false }, async t => {
  const { session, project } = await setup(t);
  const board = parts => fs.writeFileSync(path.join(project, 'main.board'), JSON.stringify(parts));
  board({ R5: '10k', R6: '5.1k' });
  const verdict = { ...clean, files: ['main.board'], dependsOn: ['part:R5'] };
  const reviewed = await session([delegate()], { verdict });
  assert.equal(reviewed.evidence.length, 1, JSON.stringify(reviewed.history));
  assert.deepEqual((await session([exportBundle])).reminders, []);

  board({ R5: '10k', R6: '4.7k' });
  const [reminder] = (await session([exportBundle])).reminders;
  assert.match(reminder ?? '', /out of date/);
});

test('found issues are cleared only after a change and a new review covering the same scope', { skip: blocked ?? false }, async t => {
  const { session, project } = await setup(t);
  await session([delegate()], { verdict: { ...clean, outcome: 'issues_found' } });
  const [reminder] = (await session([exportBundle])).reminders;
  assert.match(reminder ?? '', /found issues/);

  // Before any change: same-subject-other-file or even same-scope no_issues cannot clear it.
  await session([delegate()], { verdict: { subject: clean.subject, outcome: 'no_issues', summary: 'other file', files: ['notes.txt'], dependsOn: [] } });
  assert.match((await session([exportBundle])).reminders[0] ?? '', /found issues/);
  await session([delegate()], { verdict: clean });
  assert.match((await session([exportBundle])).reminders[0] ?? '', /found issues/);

  // After changing what the failed review checked, empty-scope or same-subject-other-file still cannot clear it.
  fs.writeFileSync(path.join(project, 'board.txt'), 'R1 20k\n');
  await session([delegate()], { verdict: { subject: clean.subject, outcome: 'no_issues', summary: 'blank', files: [], dependsOn: [] } });
  assert.match((await session([exportBundle])).reminders[0] ?? '', /out of date/);
  await session([delegate()], { verdict: { subject: clean.subject, outcome: 'no_issues', summary: 'other', files: ['notes.txt'], dependsOn: [] } });
  assert.match((await session([exportBundle])).reminders[0] ?? '', /out of date/);

  // A new review after the change covering the same file and object clears it.
  await session([delegate()], { verdict: clean });
  assert.deepEqual((await session([exportBundle])).reminders, []);

  // An empty-scope no_issues before any change also never clears found issues.
  const fresh = await setup(t);
  await fresh.session([delegate()], { verdict: { ...clean, outcome: 'issues_found' } });
  await fresh.session([delegate()], { verdict: { subject: clean.subject, outcome: 'no_issues', summary: 'blank', files: [], dependsOn: [] } });
  assert.match((await fresh.session([exportBundle])).reminders[0] ?? '', /found issues/);
});

test('only a profile declared as a review, handing in a verdict, counts', { skip: blocked ?? false }, async t => {
  const { session, runtime } = await setup(t);
  const profiles = new runtime.AgentProfileRegistry();
  profiles.register(runtime.parseAgentProfileMarkdown('---\nname: datasheet-reader\n---\nRead the datasheet.', 'datasheet-reader', 'project'));
  const lookup = await session([delegate('datasheet-reader')], { verdict: clean, profiles });
  assert.deepEqual(lookup.evidence, []);
  const silent = await session([delegate(), exportBundle]);
  assert.deepEqual(silent.evidence, []);
  assert.match(silent.reminders[0] ?? '', /no independent review/);
});

test("the model's own record cannot claim to be a review", { skip: blocked ?? false }, async t => {
  const { session } = await setup(t);
  const claim = { role: 'reviewer', model: 'm', independent: true, outcome: 'no_issues' };
  const base = { subject: 's', verdict: 'unverified', source: 'inference', reference: 'r' };
  const run = await session([
    ['workspace_record_evidence', { ...base, review: claim }],
    ['workspace_record_evidence', { ...base, _meta: { 'io.nexteda/review': claim } }],
    exportBundle,
  ]);
  assert.deepEqual(run.evidence, []);
  assert.match(run.reminders[0] ?? '', /no independent review/);
});

const runId = 'w1';
const copyFile = (project, name) => path.join(project, '.nexteda', 'workcopy', runId, name);
/** Create a work copy, write `files` into it, then make the remaining calls. */
const inCopy = (project, files, ...calls) => [
  ['workspace_create_workcopy', { runId }],
  () => {
    for (const [name, text] of Object.entries(files)) fs.writeFileSync(copyFile(project, name), text);
    return calls[0];
  },
  ...calls.slice(1),
];
const promote = ['workspace_promote_workcopy', { runId, expectedEpoch: 1 }];

test('a review of the project does not cover what a work copy changes', { skip: blocked ?? false }, async t => {
  const { session, project } = await setup(t);
  await session([delegate()], { verdict: clean });
  // One file the copy changes and one it adds: nobody has looked at either.
  const added = await session(inCopy(project, { 'notes.txt': 'changed\n', 'new.txt': 'x\n' }, promote));
  assert.match(added.reminders[0] ?? '', /no recorded review covers new\.txt, notes\.txt\./, JSON.stringify(added.history));
});

test('a review of the project goes out of date for a work copy that changes what it read', { skip: blocked ?? false }, async t => {
  const { session, project } = await setup(t);
  await session([delegate()], { verdict: clean });
  const [reminder] = (await session(inCopy(project, { 'board.txt': 'R1 1k\n' }, promote))).reminders;
  assert.match(reminder ?? '', /out of date/);
  assert.match(reminder, /board\.txt/);
  // A requirement the copy rewrites is named the same way.
  await session([['workspace_discard_workcopy', { runId }]]);
  const rewritten = { 'project.md': DOC.replace('C3', 'S3') };
  const [requirement] = (await session(inCopy(project, rewritten, promote))).reminders;
  assert.match(requirement ?? '', /\[R-1\] changed/);
});

test('a review of the work copy covers its promote and stays valid afterwards', { skip: blocked ?? false }, async t => {
  const { session, project } = await setup(t);
  const verdict = { ...clean, files: [`.nexteda/workcopy/${runId}/board.txt`] };
  const run = await session(inCopy(project, { 'board.txt': 'R1 1k\n' }, delegate(), promote), { verdict });
  assert.deepEqual(run.reminders, [], JSON.stringify(run.history));
  assert.equal(fs.readFileSync(path.join(project, 'board.txt'), 'utf8'), 'R1 1k\n', 'promoted');
  assert.equal(run.evidence[0]?.workcopy, runId);
  assert.deepEqual((await session([exportBundle])).reminders, []);
});

test('what a review found on a discarded work copy is not held against the project', { skip: blocked ?? false }, async t => {
  const { session, project } = await setup(t);
  await session([delegate()], { verdict: clean });
  const verdict = { ...clean, outcome: 'issues_found', files: [`.nexteda/workcopy/${runId}/board.txt`] };
  const tried = await session(inCopy(project, { 'board.txt': 'R1 1k\n' }, delegate(), exportBundle), { verdict });
  assert.notDeepEqual(tried.reminders, [], 'the copy may still be promoted');
  const dropped = await session([['workspace_discard_workcopy', { runId }]]);
  assert.match(dropped.evidence[1]?.archived ?? '', /discarded/, JSON.stringify(dropped.evidence));
  assert.deepEqual((await session([exportBundle])).reminders, []);
});
