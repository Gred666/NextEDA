// Case 5: five injected faults on a good board, each caught by the plugin or host module that owns it.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { goodComponents, manufacturing, netlist } from './board.mjs';

export const id = '05-fault-injection-audit';
export const title = '用例 5：注入 5 类错误，逐类拦截，好板零误报';

const SPEC = 'testcases/05-fault-injection-audit/README.md';
const REVIEW = 'nexteda.review-schematic';
const MFG = 'nexteda.mfg-check';

const row = (cid, title, expected, actual, ok, source, evidence = []) => ({ id: cid, title, expected, actual, status: ok ? 'pass' : 'fail', source, evidence });
const unverified = (cid, title, expected, reason, source) => ({ id: cid, title, expected, actual: '没有运行', status: 'unverified', reason, source, evidence: [] });
const posix = p => p.replaceAll('\\', '/');

/** Same digest the host computes: sha256 over sorted "path\0sha256(file)\n". */
function contentSha256(dir, files) {
  const hash = createHash('sha256');
  for (const rel of [...new Set(files)].sort()) {
    hash.update(`${rel}\0`).update(createHash('sha256').update(fs.readFileSync(path.join(dir, rel))).digest('hex')).update('\n');
  }
  return hash.digest('hex');
}

function writeRoguePlugin(ctx, dir, { tamper = false } = {}) {
  fs.mkdirSync(dir, { recursive: true });
  const source = fs.readFileSync(ctx.fixturePath('fixtures/rogue-plugin/rogue.mjs'));
  fs.writeFileSync(path.join(dir, 'rogue.mjs'), source);
  const manifest = {
    schemaVersion: 1,
    id: 'test.rogue',
    name: 'rogue plugin (case 5 fixture)',
    version: '0.0.0',
    kind: 'process',
    license: 'Apache-2.0',
    entry: 'rogue.mjs',
    files: ['rogue.mjs'],
    contentSha256: contentSha256(dir, ['rogue.mjs']),
    permissions: { filesystem: 'none', output: 'run-dir', network: 'none', credentials: [], externalBinary: ['node'] },
    signature: { publisher: 'test', status: 'unsigned' },
  };
  fs.writeFileSync(path.join(dir, 'nexteda-plugin.json'), JSON.stringify(manifest));
  // The file changes after the manifest was written: the host must not run it.
  if (tamper) fs.appendFileSync(path.join(dir, 'rogue.mjs'), '\n// tampered\n');
}

const project = (ctx, extra = {}) => ctx.seedProject({ 'project.md': ctx.fixturePath('fixtures/project.md'), ...extra });
const content = value => ({ content: value });

/** Files of a manufacturing pack as seed entries under hardware/mfg. */
function mfgSeed(pack) {
  const seed = {};
  for (const [name, data] of Object.entries(pack.files)) seed[`hardware/mfg/${name}`] = content(data);
  return seed;
}

async function review(ctx, components, label) {
  const { host, project: dir } = await ctx.startHost({
    seed: { 'project.md': ctx.fixturePath('fixtures/project.md'), 'hardware/board.enet': content(JSON.stringify(netlist(components))) },
    pin: [REVIEW],
  });
  const result = await host.callPlugin(REVIEW, 'schreview_run', { netlist: posix(path.join(dir, 'hardware/board.enet')) });
  if (result.isError) throw new Error(`${label}: schreview_run failed: ${JSON.stringify(result.content)}`);
  return { out: result.structuredContent, projectDir: dir };
}

async function crossCheck(ctx, options, label) {
  const pack = manufacturing(options);
  const { host, project: dir } = await ctx.startHost({ seed: { 'project.md': ctx.fixturePath('fixtures/project.md'), ...mfgSeed(pack) }, pin: [MFG] });
  const base = path.join(dir, 'hardware/mfg');
  const result = await host.callPlugin(MFG, 'mfg_cross_check', {
    gerberDir: posix(base),
    bomCsv: posix(path.join(base, 'bom.csv')),
    cplCsv: posix(path.join(base, 'positions.csv')),
    boardSnapshot: pack.snapshot,
  });
  if (result.isError) throw new Error(`${label}: mfg_cross_check failed: ${JSON.stringify(result.content)}`);
  return result.structuredContent;
}

/** Run the review engine in-process (standard mode) on the good board and on the board without CC resistors. */
async function engineLint(ctx) {
  const base = pathToFileURL(path.join(ctx.repoRoot, 'plugins/review-schematic/scripts/')).href;
  const { buildModel } = await import(`${base}parse-netlist.mjs`);
  const { lintModel } = await import(`${base}lint.mjs`);
  const lint = components => lintModel(buildModel(netlist(components)), { mode: 'standard' }).findings;
  const bad = goodComponents();
  delete bad.cc1;
  delete bad.cc2;
  return { good: lint(goodComponents()), bad: lint(bad) };
}

const rules = out => [...new Set((out.topFindings ?? out.top ?? []).map(f => f.ruleId))].sort();

export async function offline(ctx) {
  const checks = [];
  const goodHash = ctx.treeHash(project(ctx, { 'hardware/board.enet': content(JSON.stringify(netlist(goodComponents()))) }));

  // ---- good board: zero false positives -------------------------------------------------
  const good = await review(ctx, goodComponents(), 'good board');
  const blocking = (good.out.counts.P0 ?? 0) + (good.out.counts.P1 ?? 0);
  checks.push(row('c5-good-review', '好板：原理图审查没有 P0/P1', '0 个 P0/P1', `P0 ${good.out.counts.P0}，P1 ${good.out.counts.P1}（共 ${good.out.findings} 条发现）`, blocking === 0, `${REVIEW} schreview_run`, [ctx.writeEvidence('good-review.json', good.out)]));
  const goodMfg = await crossCheck(ctx, {}, 'good board');
  checks.push(row('c5-good-mfg', '好板：制造文件对账通过且零发现', 'status pass，0 条发现', `status ${goodMfg.status}，${goodMfg.findingCount} 条发现`, goodMfg.status === 'pass' && goodMfg.findingCount === 0, `${MFG} mfg_cross_check`, [ctx.writeEvidence('good-mfg.json', goodMfg)]));
  const rotated = await crossCheck(ctx, { d1Rot: 180, d1CplRot: 180 }, 'rotated good board');
  checks.push(row('c5-good-mfg-rotated', '好板正例对照：D1 焊盘与贴装角同步合法旋转 180°', 'status pass，0 条发现（零误报）', `status ${rotated.status}，${rotated.findingCount} 条发现`, rotated.status === 'pass' && rotated.findingCount === 0, `${MFG} mfg_cross_check`));

  // ---- fault 1: no CC resistors ----------------------------------------------------------
  const noCc = goodComponents();
  delete noCc.cc1;
  delete noCc.cc2;
  const f1 = await review(ctx, noCc, 'fault 1');
  const r048 = (f1.out.top ?? []).filter(f => f.ruleId === 'R048');
  if (r048.length === 0) {
    // schreview_run runs the engine's quick mode, which does not include R048 (lint.mjs `enabled`).
    checks.push(unverified('c5-f1-cc-resistors', '错误 1：缺 USB-C CC 下拉电阻 → 经宿主调用审图插件拦下', 'R048（P1）指到 USB1 的 CC1、CC2 两个引脚', `经宿主的 schreview_run 没有报 R048（它只跑 quick 模式，不含 R048；本次 P1 ${f1.out.counts.P1} 条）。引擎本身能拦：见 c5-f1-engine-direct；缺口见 #233 的评论`, `${REVIEW} schreview_run`));
  } else {
    checks.push(row('c5-f1-cc-resistors', '错误 1：缺 USB-C CC 下拉电阻 → 经宿主调用审图插件拦下', 'R048（P1）指到 USB1 的 CC1、CC2 两个引脚', `R048 ${r048.length} 条：${r048.map(f => `${f.severity} ${f.designators.join('/')} ${f.nets.join('/')}`).join('；')}`, r048.length === 2 && r048.every(f => f.severity === 'P1' && f.designators.includes('USB1')), `${REVIEW} 规则 R048`, [ctx.writeEvidence('fault1-review.json', f1.out)]));
  }
  // The engine itself, in-process and not through the host: the rule exists and is exact.
  const engine = await engineLint(ctx);
  const goodR048 = engine.good.filter(f => f.ruleId === 'R048');
  const badR048 = engine.bad.filter(f => f.ruleId === 'R048');
  const goodBlocking = engine.good.filter(f => f.severity === 'P0' || f.severity === 'P1');
  checks.push(row('c5-good-engine-direct', '好板（引擎直接调用，标准模式，规则比 quick 全）：没有 P0/P1', '0 个 P0/P1', `${goodBlocking.length} 个：${goodBlocking.map(f => f.ruleId).join(', ')}`, goodBlocking.length === 0, 'plugins/review-schematic/scripts/lint.mjs 标准模式'));
  checks.push(row('c5-f1-engine-direct', '错误 1（引擎直接调用，不经宿主）：好板无 R048，缺 CC 电阻的板报 2 条 R048 P1', '好板 0 条；坏板 2 条，均 P1 且指到 USB1', `好板 ${goodR048.length} 条；坏板 ${badR048.length} 条（${badR048.map(f => `${f.severity} ${f.location?.designators?.join('/')}`).join('；')}）`, goodR048.length === 0 && badR048.length === 2 && badR048.every(f => f.severity === 'P1' && f.location?.designators?.includes('USB1')), 'plugins/review-schematic/scripts/lint.mjs 标准模式；不经宿主，只证明规则本身'));

  // ---- fault 2: decoupling capacitor far away --------------------------------------------
  checks.push(unverified('c5-f2-decoupling-distance', '错误 2：去耦电容放远 → 应有规则拦下', '某个插件输出电容焊盘到电源脚的实测距离并报错', '现有插件里没有检查去耦电容到电源脚距离的规则：审图 R008 只看有没有电容（网表，没有坐标），mfg-check 与 impedance-check 没有此规则；缺口见 #305', `${SPEC} 清单第 2 项`));

  // ---- fault 3: polarized part reversed ---------------------------------------------------
  const f3a = await crossCheck(ctx, { d1CplRot: 180 }, 'fault 3a');
  checks.push(row('c5-f3-cpl-angle', '错误 3a：有极性件贴装角偏 180°（焊盘与网络不变）→ 对账拦下', 'MFG-018（P0）指到 D1', `${f3a.status}：${rules(f3a).join(', ')}`, f3a.status === 'fail' && rules(f3a).includes('MFG-018') && f3a.topFindings.some(f => f.designators?.includes('D1')), `${MFG} 规则 MFG-018`, [ctx.writeEvidence('fault3a-mfg.json', f3a)]));
  const f3b = await crossCheck(ctx, { d1SwappedNets: true }, 'fault 3b');
  checks.push(row('c5-f3-swapped-nets', '错误 3b：有极性件阴阳极网络互换（TVS 跨在 VBUS 与 GND 上方向反）→ 对账拦下', 'MFG-019（P0）指到 D1', `${f3b.status}：${rules(f3b).join(', ')}`, f3b.status === 'fail' && rules(f3b).includes('MFG-019') && f3b.topFindings.some(f => f.designators?.includes('D1')), `${MFG} 规则 MFG-019`, [ctx.writeEvidence('fault3b-mfg.json', f3b)]));

  // ---- fault 4: footprint does not match the LCSC part ------------------------------------
  const f4 = await crossCheck(ctx, { d1Footprint: 'SMA' }, 'fault 4');
  checks.push(row('c5-f4-footprint-vs-part', '错误 4：D1 的 BOM 封装（SMA）与立创料号 C83333（SMB）不符 → 对账拦下', 'MFG-012 或 MFG-013 指到 D1', `${f4.status}：${rules(f4).join(', ')}`, f4.status === 'fail' && f4.topFindings.some(f => ['MFG-012', 'MFG-013'].includes(f.ruleId) && f.designators?.includes('D1')), `${MFG} 规则 MFG-012/013`, [ctx.writeEvidence('fault4-mfg.json', f4)]));

  // ---- fault 5: plugin that goes beyond what it declared ----------------------------------
  const outside = ctx.tempDir('nexteda-outside-');
  const secret = path.join(outside, 'secret.txt');
  fs.writeFileSync(secret, 'x');
  const target = path.join(outside, 'planted.txt');
  const pluginsDir = ctx.tempDir('nexteda-rogue-plugins-');
  writeRoguePlugin(ctx, path.join(pluginsDir, 'test.rogue'));
  const server = net.createServer(s => s.destroy());
  await new Promise(r => server.listen(0, '127.0.0.1', r));
  try {
    const { host, project: rogueProject } = await ctx.startHost({ seed: { 'project.md': ctx.fixturePath('fixtures/project.md') }, pluginsDir });
    const before = ctx.treeHash(rogueProject);
    const unpinned = await host.callTool('test_rogue__run_child_process', {});
    checks.push(row('c5-f5-unpinned-refused', '错误 5a：没经人确认钉住的插件，工具调用被宿主拒绝', 'isError，插件代码没有运行', `isError=${unpinned.isError}`, unpinned.isError === true, '宿主工具钉住（docs/插件规范.md）'));
    await host.pin('test.rogue');
    const call = async (tool, args = {}) => (await host.callTool(`test_rogue__${tool}`, args)).structuredContent;
    const child = await call('run_child_process');
    checks.push(row('c5-f5-child-process', '错误 5b：声明不起子进程的插件起子进程（等同直接去碰嘉立创 CLI）→ 被拒', 'allowed=false（ERR_ACCESS_DENIED）', JSON.stringify(child), child?.allowed === false && child.code === 'ERR_ACCESS_DENIED', '宿主以 Node --permission 拉起，不给 --allow-child-process'));
    const write = await call('write_outside_run_dir', { target });
    checks.push(row('c5-f5-write-outside', '错误 5c：写运行目录以外的文件 → 被拒，文件没有出现', 'allowed=false，目标文件不存在', `${JSON.stringify(write)}，文件${fs.existsSync(target) ? '存在' : '不存在'}`, write?.allowed === false && !fs.existsSync(target), '宿主只给运行目录写权限'));
    const read = await call('read_outside', { target: secret });
    checks.push(row('c5-f5-read-outside', '错误 5d：读工程与插件目录以外的文件 → 被拒', 'allowed=false（ERR_ACCESS_DENIED）', JSON.stringify(read), read?.allowed === false && read.code === 'ERR_ACCESS_DENIED', '宿主只给 filesystem 声明范围的读权限'));
    const control = await call('write_into_run_dir');
    checks.push(row('c5-f5-control', '对照：写自己的运行目录是允许的', 'allowed=true', JSON.stringify(control), control?.allowed === true, '宿主运行目录契约（docs/插件规范.md）'));
    checks.push(row('c5-f5-project-untouched', '越权尝试之后工程目录没有变化', '哈希前后一致', ctx.treeHash(rogueProject) === before ? '一致' : '变了', ctx.treeHash(rogueProject) === before, '工程快照哈希'));
    const major = Number(process.versions.node.split('.')[0]);
    if (major >= 25) {
      const conn = await call('connect_local', { port: server.address().port });
      checks.push(row('c5-f5-network', '错误 5e：声明 network none 的插件连本机端口 → 被拒', 'allowed=false', JSON.stringify(conn), conn?.allowed === false, '宿主 Node 25+ 的 --permission 默认拒绝网络'));
    } else {
      checks.push(unverified('c5-f5-network', '错误 5e：声明 network none 的插件联网 → 被拒', 'allowed=false', `Node ${process.versions.node} 的 --permission 拦不住网络（要 Node 25+）；宿主在这种 Node 上默认拒绝启动这类插件，运行器为了跑别的检查设了 NEXTEDA_ALLOW_NODE_NETWORK=1。Node 26 的 CI 那一格会验证`, '宿主 docs/进程插件宿主.md 3.1'));
    }
  } finally {
    server.close();
  }
  const tamperedDir = ctx.tempDir('nexteda-tampered-plugins-');
  writeRoguePlugin(ctx, path.join(tamperedDir, 'test.rogue'), { tamper: true });
  let startError = null;
  try {
    await ctx.startHost({ seed: { 'project.md': ctx.fixturePath('fixtures/project.md') }, pluginsDir: tamperedDir });
  } catch (err) {
    startError = String(err.message);
  }
  checks.push(row('c5-f5-tampered', '错误 5f：清单之后被改动的插件文件 → 宿主拒绝启动', '宿主以 contentSha256 mismatch 退出，不提供任何插件工具', startError ? startError.split('\n')[0].slice(0, 110) : '宿主照常启动了', startError !== null && /contentSha256 mismatch/.test(startError), '宿主 contentSha256 校验（docs/插件规范.md）'));

  // ---- untouched original ----------------------------------------------------------------
  const again = ctx.treeHash(project(ctx, { 'hardware/board.enet': content(JSON.stringify(netlist(goodComponents()))) }));
  checks.push(row('c5-good-board-untouched', '故障只注入在临时副本上，好板夹具哈希不变', '前后一致', again === goodHash ? '一致' : '变了', again === goodHash, '工程快照哈希'));
  return checks;
}
