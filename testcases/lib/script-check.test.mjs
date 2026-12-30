// A check the assistant wrote, run through the real host and plugin: what it can carry, and what
// not (docs/证据链.md).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { HostSession, resolveHostBinary } from './host.mjs';

const repoRoot = fileURLToPath(new URL('../../', import.meta.url)).replace(/[\\/]$/, '');
const TOOL = 'nexteda_script_check__script_check';

test('a check the assistant wrote carries what it read, and is told apart', async t => {
  const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-script-check-')));
  const project = path.join(tmp, 'project');
  const plugins = path.join(tmp, 'plugins');
  fs.mkdirSync(project);
  fs.cpSync(path.join(repoRoot, 'plugins/script-check'), path.join(plugins, 'script-check'), { recursive: true });
  const write = (name, text) => fs.writeFileSync(path.join(project, name), text);
  write('project.md', '## 需求\n\n- [R-1] 板宽 50 mm。\n');
  write('board.json', '{"width":50}');
  write('notes.txt', 'a');
  const host = await HostSession.start({
    hostBin: resolveHostBinary(repoRoot), project, pluginsDir: plugins, env: { ...process.env, NEXTEDA_DATA_DIR: path.join(tmp, 'data') },
  });
  t.after(async () => {
    await host.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });
  await host.pin('nexteda.script-check');
  const run = async (script, files = ['board.json']) => {
    const said = await host.callTool(TOOL, { script, files: files.map(f => path.join(project, f)) });
    return { said, uri: /nexteda:\/\/run\/[^\s"\]]+?\/[^/\s"\]]+\//.exec(JSON.stringify(said))?.[0] };
  };
  const record = async (uri, verdict, files = ['board.json']) => {
    const input = { subject: '板宽 50 mm', verdict, source: 'tool', reference: 'width', run: uri, files, dependsOn: ['req:R-1'] };
    const said = await host.callTool('workspace_record_evidence', input);
    return said.isError ? said.content[0].text : said.structuredContent;
  };
  const listed = async () => (await host.callTool('workspace_list_evidence', {})).structuredContent;
  const WIDTH = 'const w = json(files[0]).width; check("50 mm", w === 50, w)';

  const good = await run(WIDTH);
  assert.match(await record(good.uri, 'pass', ['board.json', 'notes.txt']), /was not given notes\.txt/);
  const kept = await record(good.uri, 'pass');
  assert.equal(kept.run.script, true, JSON.stringify(kept));
  assert.equal((await listed()).requirements[0].state, 'passed');

  // The board moves on, and the same script says so.
  write('board.json', '{"width":48}');
  assert.equal((await listed()).evidence[0].stale, true);
  const bad = await run(WIDTH);
  assert.match(await record(bad.uri, 'pass'), /did not pass everything itself: 50 mm/);
  await record(bad.uri, 'fail');
  // Another script that finds nothing wrong does not put that away.
  const loose = await run('check("about 50 mm", Math.abs(json(files[0]).width - 50) < 5)');
  await record(loose.uri, 'pass');
  assert.deepEqual([(await listed()).requirements[0]].map(r => [r.state, r.disputed]), [['failed', true]]);

  // One that never finished shows nothing.
  const broken = await run('check("50 mm", true)');
  assert.equal(broken.said.isError, true);
  assert.match(broken.said.content[0].text, /never opened/);
});
