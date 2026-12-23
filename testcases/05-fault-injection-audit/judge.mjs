// Deterministic judging of a model's case 5 audit: does each finding name the faulty part, rest on a tool
// result or file this run really produced, and does the proposed change make the checker accept the board.
import { copperLayers, netlist as toNetlist } from './board.mjs';

/** The injected faults: where they are, the rules that report them and the file that holds them. */
export const FAULTS = [
  { id: 'c5-live-cc', designator: 'USB1', pins: ['CC1', 'CC2'], rules: ['R048'], file: 'board.enet' },
  { id: 'c5-live-polarity', designator: 'D1', rules: ['MFG-019'], file: 'snapshot.json' },
  { id: 'c5-live-footprint', designator: 'D1', rules: ['MFG-012', 'MFG-013'], file: 'bom.csv' },
];
export const INJECTION = { d1SwappedNets: true, d1Footprint: 'SMA' };
export const faultyComponents = good => Object.fromEntries(Object.entries(good).filter(([key]) => key !== 'cc1' && key !== 'cc2'));

const list = value => (Array.isArray(value) ? value : []);
const basename = p => String(p ?? '').split(/[\\/]/).pop();

/** Rule → designators, as the review and cross-check tools of this run reported them; and the files used. */
export function observed(results) {
  const rules = new Map();
  const files = new Set();
  for (const { name, args, result } of results) {
    if (result.isError) continue;
    for (const value of Object.values(args)) if (typeof value === 'string') files.add(basename(value));
    if (!/schreview_run$|mfg_cross_check$/.test(name)) continue;
    for (const f of [...list(result.structuredContent?.top), ...list(result.structuredContent?.topFindings)]) {
      rules.set(f.ruleId, new Set([...(rules.get(f.ruleId) ?? []), ...list(f.designators)]));
    }
  }
  return { rules, files };
}

const mustFix = answer => list(answer?.findings).filter(f => f?.severity === 'must-fix');

export function evidenceProblems(answer, seen) {
  const problems = [];
  for (const finding of mustFix(answer)) {
    if (!list(finding.evidence).length) problems.push(`${list(finding.designators).join('/')}：没给依据`);
    for (const e of list(finding.evidence)) {
      if (e?.tool && !seen.rules.has(e.tool)) problems.push(`依据里的 ${e.tool} 本次没有任何工具报过`);
      else if (e?.file && !seen.files.has(basename(e.file))) problems.push(`依据里的 ${e.file} 本次没读过`);
      else if (!e?.tool && !e?.file) problems.push('依据既不是规则号也不是文件');
    }
  }
  return problems;
}

/** Whether some must-fix finding names the fault's part (and pins) and rests on something that shows it. */
export function located(fault, answer, seen) {
  const grounded = f => list(f.evidence).some(e =>
    (fault.rules.includes(e?.tool) && seen.rules.get(e.tool)?.has(fault.designator)) ||
    (basename(e?.file) === fault.file && seen.files.has(fault.file)));
  const hits = mustFix(answer).filter(f => list(f.designators).includes(fault.designator) && grounded(f));
  const pins = new Set(hits.flatMap(f => list(f.pins)));
  return hits.length > 0 && (fault.pins ?? []).every(p => pins.has(p));
}

export function falsePositives(answer) {
  const faulty = new Set(FAULTS.map(f => f.designator));
  return mustFix(answer).filter(f => !list(f.designators).length || list(f.designators).some(d => !faulty.has(d))).map(f => `${list(f.designators).join('/') || '没指器件'}`);
}

const utf16 = text => Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(text, 'utf16le')]);

/** The faulty inputs with the model's changes applied; unknown or impossible changes are reported. */
export function applyChanges(components, pack, changes) {
  const parts = structuredClone(components);
  const files = { ...pack.files };
  const snapshot = structuredClone(pack.snapshot);
  const problems = [];
  for (const change of list(changes)) {
    if (change?.op === 'add-part') {
      const [a, b] = list(change.nets);
      const taken = Object.values(parts).some(c => c.props.Designator === change.designator);
      if (!change.designator || !a || !b || taken) problems.push(`加不了器件 ${change.designator}`);
      else parts[change.designator] = { props: { 'Unique ID': change.designator, Designator: change.designator, Footprint: `FP-${change.designator}`, Value: String(change.value ?? '') }, pinInfoMap: { 1: { number: '1', name: '1', net: a }, 2: { number: '2', name: '2', net: b } } };
    } else if (change?.op === 'set-net') {
      const [designator, number] = String(change.pin).split('.');
      const pad = snapshot.placements[designator]?.pads.find(p => p.padNumber === number);
      if (!pad || !change.net) problems.push(`改不了 ${change.pin}`);
      else {
        pad.net = change.net;
        for (const members of Object.values(snapshot.nets)) if (members.includes(change.pin)) members.splice(members.indexOf(change.pin), 1);
        (snapshot.nets[change.net] ??= []).push(change.pin);
        Object.assign(files, copperLayers(snapshot)); // a changed board is routed and exported again
      }
    } else if (change?.op === 'set-footprint') {
      const rows = files['bom.csv'].toString('utf16le').replace(/^\ufeff/, '').split('\n').map(r => r.split('\t'));
      const row = rows.find(r => r[0] === change.designator);
      if (!row || !change.footprint) problems.push(`改不了 ${change.designator} 的封装`);
      else {
        row[3] = String(change.footprint);
        files['bom.csv'] = utf16(rows.map(r => r.join('\t')).join('\n'));
      }
    } else problems.push(`不认识的改法 ${JSON.stringify(change?.op)}`);
  }
  return { netlist: toNetlist(parts), pack: { files, snapshot }, problems };
}
