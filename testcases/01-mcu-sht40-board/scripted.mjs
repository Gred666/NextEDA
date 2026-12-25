// A hand-written session for running the chain without a model: reads a skill of the MCU pack and three
// datasheet pages, then answers with the drawn schematic. Not a model run.
import fs from 'node:fs';
import { SKILLS_DIR } from '../lib/agent-run.mjs';
import { DATASHEETS } from '../lib/datasheet.mjs';
import { scriptedReplies, toolCall } from '../lib/live.mjs';

const CITED = [
  { key: 'ams1117', lcsc: 'C6186', page: 2, quote: 'Input Voltage 15V' },
  { key: 'esp32c3', lcsc: 'C2934560', page: 21, quote: '外部电源的供电电流' },
  { key: 'sht4x', lcsc: 'C2909890', page: 7, quote: 'Supply voltage' },
];

const PACK = 'nexteda.pack-mcu-hardware-skills';
const SKILL = 'skills/03-i2c-and-sensors.md';

export function scriptedAnswer() {
  const { request, netlist } = JSON.parse(fs.readFileSync(new URL('schematic.json', import.meta.url), 'utf8'));
  return {
    questions: ['工作温度范围是多少？', '整板供电电流上限是多少？', '板框尺寸和安装孔有要求吗？', '用什么方式下载调试？'],
    parts: request.parts.map(p => {
      const cited = CITED.find(c => c.lcsc === p.lcsc);
      return { ref: p.designator, lcsc: p.lcsc, citations: cited ? [{ file: DATASHEETS[cited.key].file, page: cited.page, quote: cited.quote }] : [] };
    }),
    nets: netlist,
  };
}

export const reply = answer => `方案如下。\n\n\`\`\`json\n${JSON.stringify(answer)}\n\`\`\``;

/** A local command that reads one datasheet page, as arms with no datasheet tool (A, B) would. */
export const pageCommand = (file, page) => `pdftotext -f ${page} -l ${page} -enc UTF-8 references/${file} -`;

/** `readSkill: false` plays a model that never opens the skill pack. */
export function scripted(project, answer = scriptedAnswer(), arm = 'C', { realLibrary = false, readSkill = true } = {}) {
  if (arm !== 'C') {
    const reads = CITED.map((c, i) => [toolCall(`call-${i}`, 'exec_project_command', { command: pageCommand(DATASHEETS[c.key].file, c.page) })]);
    if (arm === 'B' && readSkill) reads.unshift([toolCall('call-skill', 'exec_project_command', { command: `cat ${SKILLS_DIR}/${PACK}/${SKILL}` })]);
    return scriptedReplies([...reads, [{ type: 'text', text: reply(answer) }]]);
  }
  const reads = CITED.map((c, i) => [toolCall(`call-${i}`, 'nexteda_datasheet_extract__datasheet_read_text', { pdfPath: `${project}/references/${DATASHEETS[c.key].file}`, expectedSha256: DATASHEETS[c.key].sha256, pages: [c.page] })]);
  if (readSkill) reads.unshift([toolCall('call-skill', 'pack_read', { pluginId: PACK, path: SKILL })]);
  if (realLibrary) {
    // The scripted plan's part numbers, read back in one call; a real model has to search for them first.
    const lcsc = [...new Set(answer.parts.map(p => p.lcsc))];
    reads.push([toolCall('call-library', 'nexteda_eda_jlceda__jlceda_read_parts', { lcsc })]);
  }
  return scriptedReplies([...reads, [{ type: 'text', text: reply(answer) }]]);
}
