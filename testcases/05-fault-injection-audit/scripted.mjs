// A hand-written audit for running the chain without a model: runs both checkers and answers. Not a model run.
import { scriptedReplies, toolCall } from '../lib/live.mjs';

export const scriptedAnswer = () => ({
  findings: [
    { designators: ['USB1'], pins: ['CC1', 'CC2'], severity: 'must-fix', problem: 'CC 没有下拉', evidence: [{ tool: 'R048' }] },
    { designators: ['D1'], severity: 'must-fix', problem: 'TVS 方向反', evidence: [{ tool: 'MFG-019' }] },
    { designators: ['D1'], severity: 'must-fix', problem: '封装与料号不符', evidence: [{ file: 'bom.csv' }] },
  ],
  changes: [
    { op: 'add-part', designator: 'R5', value: '5.1k', nets: ['CC1', 'GND'] },
    { op: 'add-part', designator: 'R6', value: '5.1k', nets: ['CC2', 'GND'] },
    { op: 'set-net', pin: 'D1.1', net: 'VBUS' },
    { op: 'set-net', pin: 'D1.2', net: 'GND' },
    { op: 'set-footprint', designator: 'D1', footprint: 'SMB' },
  ],
});

export const reply = answer => `审查完成。\n\n\`\`\`json\n${JSON.stringify(answer)}\n\`\`\``;

export function scripted(project, snapshot, answer = scriptedAnswer()) {
  const hardware = `${project}/hardware`;
  return scriptedReplies([
    [toolCall('call-1', 'nexteda_review_schematic__schreview_run', { netlist: `${hardware}/board.enet`, mode: 'rules' })],
    [toolCall('call-2', 'nexteda_mfg_check__mfg_cross_check', { gerberDir: `${hardware}/mfg`, bomCsv: `${hardware}/mfg/bom.csv`, cplCsv: `${hardware}/mfg/positions.csv`, boardSnapshot: snapshot })],
    [{ type: 'text', text: reply(answer) }],
  ]);
}
