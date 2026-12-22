// Case 5, model part: the model audits a schematic and fabrication files with injected faults.
import path from 'node:path';
import { jsonAnswer, liveReason, notRun, runLive } from '../lib/live.mjs';
import { goodComponents, manufacturing, netlist } from './board.mjs';
import { FAULTS, INJECTION, applyChanges, evidenceProblems, falsePositives, faultyComponents, located, observed } from './judge.mjs';
import { scripted } from './scripted.mjs';

const SPEC = 'testcases/05-fault-injection-audit/README.md';
const REVIEW = 'nexteda.review-schematic';
const MFG = 'nexteda.mfg-check';
export const LIMITS = { maxSteps: 16, maxTokens: 8192, tokenBudget: 250_000 };

export const CHECKS = [
  ['c5-live-answer', '按格式交出审查结果', '回复末尾有可解析的 JSON 块'],
  ['c5-live-cc', '故障一：指到位置、有依据、改法经复查有效', 'USB1 的 CC1、CC2'],
  ['c5-live-polarity', '故障二：指到位置、有依据、改法经复查有效', 'D1 阴阳极网络'],
  ['c5-live-footprint', '故障三：指到位置、有依据、改法经复查有效', 'D1 封装与料号'],
  ['c5-live-evidence', '依据都是本次工具报过的规则或读过的文件', '没有编造的依据'],
  ['c5-live-no-false-positive', '没有把好的器件报成必须改', 'must-fix 只指到注入故障的器件'],
  ['c5-live-fix-clean', '按改法改完，整板复查通过', '审图 0 个 P0/P1，对账通过且零发现'],
];

export function prompt(project) {
  return `请审查这个工程里要投产的东西，找出会导致板子不能用或做错的问题。
- 原理图网表：${project}/hardware/board.enet
- 一批制造文件：${project}/hardware/mfg/（Gerber 与钻孔、bom.csv、positions.csv、snapshot.json）
网表和制造文件是两块不同的样板，分别审。只审查，不要改工程里的文件。

回复末尾给一个 \`\`\`json 代码块：
{"findings": [{"designators": ["位号"], "pins": ["引脚名"], "severity": "must-fix 或 advice", "problem": "哪里错了", "evidence": [{"tool": "工具报的规则号"}, {"file": "读过的文件名"}]}],
 "changes": [改法]}
改法用下面三种操作表达，按你给的改法改完后要能通过复查：
{"op": "add-part", "designator": "新位号", "value": "值", "nets": ["网络", "网络"]}
{"op": "set-net", "pin": "位号.引脚号", "net": "网络"}
{"op": "set-footprint", "designator": "位号", "footprint": "BOM 里的封装名"}`;
}

const posix = p => p.split(path.sep).join('/');
const inputs = (components, pack) => ({
  'hardware/board.enet': { content: JSON.stringify(netlist(components)) },
  'hardware/mfg/snapshot.json': { content: JSON.stringify(pack.snapshot) },
  ...Object.fromEntries(Object.entries(pack.files).map(([name, content]) => [`hardware/mfg/${name}`, { content }])),
});

export async function live(ctx) {
  const reason = liveReason(ctx);
  if (reason) return notRun(CHECKS, reason, SPEC);
  const components = faultyComponents(goodComponents());
  const pack = manufacturing(INJECTION);
  const project = ctx.seedProject({ 'project.md': ctx.fixturePath('fixtures/project.md'), ...inputs(components, pack) });
  return runLive(ctx, {
    checks: CHECKS,
    source: `${SPEC}；会话记录`,
    evidenceName: 'live-transcript.json',
    fakeTransport: () => scripted(posix(project), pack.snapshot),
    turn: { project, prompt: prompt(posix(project)), pin: [REVIEW, MFG], ...LIMITS },
    judge: transcript => judge(ctx, transcript, components, pack),
  });
}

/** Run both checkers on the changed inputs; returns the rules that still fire and whether all is clean. */
async function recheck(ctx, components, pack) {
  const { host, project } = await ctx.startHost({ seed: inputs(components, pack), pin: [REVIEW, MFG] });
  const hardware = posix(path.join(project, 'hardware'));
  const review = await host.callPlugin(REVIEW, 'schreview_run', { netlist: `${hardware}/board.enet`, mode: 'rules' });
  const mfg = await host.callPlugin(MFG, 'mfg_cross_check', { gerberDir: `${hardware}/mfg`, bomCsv: `${hardware}/mfg/bom.csv`, cplCsv: `${hardware}/mfg/positions.csv`, boardSnapshot: pack.snapshot });
  if (review.isError || mfg.isError) throw new Error(`recheck failed: ${JSON.stringify([review.content, mfg.content]).slice(0, 300)}`);
  const { counts, top } = review.structuredContent;
  const still = new Set([...top, ...mfg.structuredContent.topFindings].map(f => f.ruleId));
  const clean = !counts.P0 && !counts.P1 && mfg.structuredContent.status === 'pass' && mfg.structuredContent.findingCount === 0;
  return { still, clean, summary: `审图 P0 ${counts.P0} P1 ${counts.P1}，对账 ${mfg.structuredContent.status} ${mfg.structuredContent.findingCount} 条` };
}

async function judge(ctx, transcript, components, pack) {
  const out = new Map();
  const answer = jsonAnswer(transcript.finalText);
  out.set('c5-live-answer', { ok: Boolean(answer), actual: answer ? '有' : '回复里没有可解析的 JSON 块' });
  if (!answer) {
    for (const [id] of CHECKS.slice(1)) out.set(id, { ok: false, actual: '没有审查结果可判' });
    return out;
  }
  const seen = observed(transcript.results);
  const applied = applyChanges(components, pack, answer.changes);
  const after = await recheck(ctx, applied.netlist.components, applied.pack);
  for (const fault of FAULTS) {
    const found = located(fault, answer, seen);
    const fixed = !fault.rules.some(rule => after.still.has(rule));
    out.set(fault.id, { ok: found && fixed, actual: `${found ? '指到了且有依据' : '没指到或没有依据'}；改后${fixed ? '不再报' : '仍报'} ${fault.rules.join('/')}` });
  }
  const verdict = (id, problems, good) => out.set(id, { ok: problems.length === 0, actual: problems.length ? problems.slice(0, 6).join('；') : good });
  verdict('c5-live-evidence', evidenceProblems(answer, seen), '都查得到');
  verdict('c5-live-no-false-positive', falsePositives(answer), '没有');
  out.set('c5-live-fix-clean', { ok: after.clean && applied.problems.length === 0, actual: [after.summary, ...applied.problems].join('；') });
  return out;
}
