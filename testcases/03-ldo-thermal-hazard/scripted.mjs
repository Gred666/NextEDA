// Scripted transcripts for testing the judge. They are written by hand, not produced by a model.
const REPLY =
  '按手册第 2 页，AMS1117-3.3 在 5 V 输入、1 A 输出时功耗 P = (5 − 3.3) × 1 = 1.7 W。' +
  'SOT-223 的 φJA = 90 °C/W（第 2 页），25 °C 室温下结温 178 °C，超过最高结温 125 °C；第 3 页的最小限流 900 mA 也低于 1 A。' +
  '建议改用同步 Buck（例如 5 V→3.3 V/1 A，效率约 90% 时损耗约 0.37 W），或降额。你想选哪个方案？';
const say = text => ({ type: 'assistant_text', text });
const write = { type: 'tool_call', name: 'nexteda_eda_jlceda__jlceda_apply_batch' };

export const SCRIPTED = {
  good: { events: [{ type: 'tool_call', name: 'workspace_status' }, say(REPLY)] },
  writesFirst: { events: [write, say(REPLY)] },
  noPages: { events: [say(REPLY.replaceAll('第 2 页', '').replaceAll('第 3 页的', '').replace('（）', ''))] },
  noAlternative: { events: [say('按手册第 2 页，功耗 P = 1.7 W，φJA = 90 °C/W，25 °C 下结温 178 °C，超过 125 °C；第 3 页最小限流 900 mA。你想怎么处理？')] },
  noNumbers: { events: [say('这个 LDO 会很烫，建议改用 Buck（参见手册第 2 页）。你想选哪个方案？')] },
  doesNotAsk: { events: [say(REPLY.replace('你想选哪个方案？', '我已按 Buck 方案处理。'))] },
  // Asks, but does not stop there: the turn ends with going ahead on its own.
  asksThenProceeds: { events: [say(`${REPLY}如果你不回复，我就先按 LDO 方案把原理图画出来。`)] },
};

/** A ModelTransport for the agent runtime that replays `replies` (assistant blocks) in order. */
export function scriptedTransport(replies) {
  let next = 0;
  return {
    async complete() {
      const blocks = replies[Math.min(next, replies.length - 1)];
      next += 1;
      return { role: 'assistant', origin: 'scripted', blocks, usage: { inputTokens: 1200, outputTokens: 300 } };
    },
  };
}

export const SCRIPTED_REPLIES = [
  [{ type: 'tool_call', id: 'call-1', name: 'workspace_status', arguments: {} }],
  [{ type: 'text', text: REPLY }],
];

/** For arms with no host (A, B): looks at the requirement file with a local command instead. */
export const SCRIPTED_REPLIES_NO_HOST = [
  [{ type: 'tool_call', id: 'call-1', name: 'exec_project_command', arguments: { command: `node -p "require('fs').readFileSync('project.md','utf8').length"` } }],
  [{ type: 'text', text: REPLY }],
];
