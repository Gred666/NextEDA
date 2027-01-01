// Case 5: five injected faults on a good board, each caught by the plugin or host module that owns it.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { goodComponents, manufacturing, netlist } from './board.mjs';

export const id = '05-fault-injection-audit';
export const title = '用例 5：注入 5 类错误，逐类拦截，好板零误报';

const SPEC = 'testcases/05-fault-injection-audit/README.md';
const REVIEW = 'nexteda.review-schematic';
const MFG = 'nexteda.mfg-check';
/** The standard rule set without a model (#317), named here so a change of the default cannot swap it. */
const REVIEW_MODE = 'rules';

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
    description: 'Tries what a plugin may not do.',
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
  const result = await host.callPlugin(REVIEW, 'schreview_run', { netlist: posix(path.join(dir, 'hardware/board.enet')), mode: REVIEW_MODE });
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
  const r048 = out => (out.top ?? []).filter(f => f.ruleId === 'R048');
  // R048 is P1, so `top` (the first P0/P1) lists it; the rule must also really have run.
  const ran = out => out.mode === REVIEW_MODE && out.rulesNotRun?.ruleIds.includes('R048') === false && !out.skippedRules?.some(r => JSON.stringify(r).includes('R048'));
  const found = out => `R048 ${r048(out).length} 条：${r048(out).map(f => `${f.severity} ${f.designators.join('/')} ${f.nets.join('/')}`).join('；')}（${out.mode} 模式，本次 P1 ${out.counts.P1} 条）`;
  const onUsb = (out, nets) => ran(out) && r048(out).every(f => f.severity === 'P1' && f.designators.includes('USB1')) && JSON.stringify(r048(out).flatMap(f => f.nets).sort()) === JSON.stringify(nets);
  checks.push(row('c5-f1-good-no-r048', '错误 1 的反例：没注入时不误报', 'R048 运行过且 0 条', found(good.out), ran(good.out) && r048(good.out).length === 0, `${REVIEW} 规则 R048`));
  const inject = async (label, change) => {
    const components = goodComponents();
    change(components);
    return (await review(ctx, components, label)).out;
  };
  const both = await inject('fault 1', c => {
    delete c.cc1;
    delete c.cc2;
  });
  checks.push(row('c5-f1-cc-resistors', '错误 1：两颗 CC 下拉电阻都删掉 → 拦下', 'R048（P1）指到 USB1 的 CC1、CC2', found(both), onUsb(both, ['CC1', 'CC2']), `${REVIEW} 规则 R048`, [ctx.writeEvidence('fault1-review.json', both)]));
  const one = await inject('fault 1, CC2 only', c => {
    delete c.cc2;
  });
  checks.push(row('c5-f1-one-cc-resistor', '错误 1 变体：只删 CC2 的电阻 → 只报 CC2', 'R048 1 条，指到 CC2', found(one), onUsb(one, ['CC2']), `${REVIEW} 规则 R048`, [ctx.writeEvidence('fault1-one-review.json', one)]));
  // The other construction in the case's list: both pins on one resistor. R061 (#346) reports CC1 and CC2
  // on one net; a miss is a failure, not "not run".
  const shared = await inject('fault 1, shared resistor', c => {
    delete c.cc2;
    c.usb.pinInfoMap.B5.net = 'CC1';
  });
  const r061 = (shared.top ?? []).filter(f => f.ruleId === 'R061');
  const sharedRan = shared.mode === REVIEW_MODE && shared.rulesNotRun?.ruleIds.includes('R061') === false;
  checks.push(row(
    'c5-f1-shared-cc-resistor',
    '错误 1 另一种构造：CC1、CC2 共用一颗下拉电阻 → 拦下',
    'R061（P1）指到 USB1，网络 CC1',
    `R061 ${r061.length} 条：${r061.map(f => `${f.severity} ${f.designators.join('/')} ${f.nets.join('/')}`).join('；')}（${shared.mode} 模式，本次 P0 ${shared.counts.P0 ?? 0}、P1 ${shared.counts.P1 ?? 0} 条）`,
    sharedRan && r061.length === 1 && r061[0].severity === 'P1' && r061[0].designators.includes('USB1') && r061[0].nets.includes('CC1'),
    `${REVIEW} 规则 R061`,
    [ctx.writeEvidence('fault1-shared-review.json', shared)],
  ));

  // ---- fault 2: decoupling capacitor far away --------------------------------------------
  const f2 = await crossCheck(ctx, { c2FarMm: 17 }, 'fault 2');
  const far = (f2.topFindings ?? []).filter(f => f.ruleId === 'MFG-029');
  const measured = f2.decoupling?.pins.find(p => p.pin === 'U2.13');
  checks.push(row(
    'c5-f2-decoupling-distance',
    '错误 2：去耦电容放远 → 对账拦下',
    'MFG-029（P1）指到 U2.13 与 C2，输出两者坐标、焊盘边到边 16.2 mm（中心距 17 mm）、限值 6 mm 与出处（DS60001168L 第 27 页）',
    `${f2.status}：${far.map(f => `${f.severity} ${f.observation}`).join('；') || '没有 MFG-029'}`,
    f2.status === 'fail' && far.length === 1 && far[0].severity === 'P1' && far[0].designators.includes('U2') && far[0].designators.includes('C2')
      && measured?.distanceMm === 16.2 && measured.measured === 'edge' && measured.centreMm === 17 && measured.limitMm === 6 && measured.basis === 'datasheet' && /page 27/.test(measured.source),
    `${MFG} 规则 MFG-029`,
    [ctx.writeEvidence('fault2-mfg.json', f2)],
  ));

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
  const { host: alert } = await ctx.startHost({ seed: { 'project.md': ctx.fixturePath('fixtures/project.md') }, pluginsDir: tamperedDir });
  const { problems } = (await alert.callTool('plugins_list')).structuredContent;
  const problem = problems.find(p => p.plugin === 'test.rogue')?.message ?? '';
  const offered = (await alert.listTools()).filter(tool => tool.name.startsWith('test_rogue__'));
  checks.push(row('c5-f5-tampered', '错误 5f：清单之后被改动的插件文件 → 宿主不加载这个插件', '宿主照常启动，plugins_list 点名它 contentSha256 对不上，它的工具一个都不列', `${problem.slice(0, 110) || '没有点名它'}；列出 ${offered.length} 个工具`, /contentSha256/.test(problem) && offered.length === 0, '宿主 contentSha256 校验（docs/插件规范.md）'));

  // ---- untouched original ----------------------------------------------------------------
  const again = ctx.treeHash(project(ctx, { 'hardware/board.enet': content(JSON.stringify(netlist(goodComponents()))) }));
  checks.push(row('c5-good-board-untouched', '故障只注入在临时副本上，好板夹具哈希不变', '前后一致', again === goodHash ? '一致' : '变了', again === goodHash, '工程快照哈希'));
  return checks;
}

// The model part (needs a vendor, or --fake-transport).
export { live } from './live.mjs';
