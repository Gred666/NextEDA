// e2e 用的假嘉立创插件：零依赖的 MCP stdio 服务，只有 `jlceda_apply_changes`、`jlceda_apply_pcb`、
// `jlceda_read_board` 和 `jlceda_check_design`。
// 它不开编辑器：改图就是把给它的那个文件写成 `rev4`，把前后两张 SVG 写进宿主给的运行目录，再照公开格式说改了什么，
// 用来在没有嘉立创的机器上跑通「转正决策卡显示改了什么」。它是测试夹具，不是插件模板。
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";
import { fileURLToPath } from "node:url";

const svg = (extra) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 150" width="240" height="150">` +
  `<rect x="1" y="1" width="238" height="148" fill="#fff" stroke="#222"/>` +
  `<text x="12" y="22" font-size="12" fill="#222">board1 原理图</text>` +
  `<rect x="30" y="50" width="50" height="36" fill="none" stroke="#222"/><text x="38" y="72" font-size="11">U1</text>` +
  extra +
  `</svg>`;
/** 用例想换一张图时，把 `before.svg`、`after.svg` 放在插件旁边 */
const override = (name) => {
  const file = path.join(path.dirname(fileURLToPath(import.meta.url)), name);
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : undefined;
};
const sheet = (side, fallback) => override(`${side}.svg`) ?? fallback;
const BEFORE = svg("");
const AFTER = svg(
  `<rect x="130" y="50" width="40" height="16" fill="none" stroke="#a2620a"/><text x="140" y="62" font-size="11">R1</text>` +
    `<path d="M80 68 L130 58" stroke="#16794f" stroke-width="2" fill="none"/><text x="92" y="100" font-size="10">M0_LINK</text>`,
);

/** 改完的结果：改了哪个文件，和给用户看的话 */
function changed({ workcopyManifest }, answer, changes) {
  fs.writeFileSync(workcopyManifest, "rev4\n");
  const _meta = { "io.nexteda/filesChanged": [workcopyManifest], "io.nexteda/changes": changes };
  return { answer: { source: "tool", status: "verified", ...answer }, _meta };
}

function applyChanges(args, meta) {
  const write = (side, content) => {
    fs.writeFileSync(path.join(meta["io.nexteda/runDir"], `${side}.svg`), content);
    return `${side}.svg`;
  };
  const semanticDiff = {
    partsRemoved: [],
    partsModified: [{ id: "U1", changes: [{ field: "supplier_part", before: "C100", after: "C200" }] }],
  };
  return changed(
    args,
    { semanticDiff },
    {
      lines: [
        "新增器件：R1",
        "改了器件 U1：料号 C100 → C200",
        "新增原理图网络：M0_LINK",
        "原理图网络 GND：接上 R1.2",
      ],
      before: write("before", sheet("before", BEFORE)),
      after: write("after", sheet("after", AFTER)),
    },
  );
}

/** 照插件 `jlceda_read_board` 的结果：快照里每个位号带料号和子件名（字段见插件的 `common.js`） */
function readBoard() {
  const part = (supplier_part, subPart) => ({ supplier_part, supplier: "LCSC", subPart });
  return {
    source: "tool",
    snapshot: {
      parts: {
        R7: part("C23162", "0603WAF4701T5E.1"),
        R8: part("C23162", "0603WAF4701T5E.1"),
        U1: part("C2934560", "ESP32-C3-MINI-1-N4.1"),
        U3: part("C1848017", "SHT40-AD1B-R2.1"),
      },
    },
  };
}

function checkDesign() {
  return { source: "tool", checks: { erc: [], drc: { state: "failed", violations: [{}, {}] } } };
}

function applyPcb(args) {
  const lines = ["移动了器件：U1", "画了 1 条走线：GND", "铺铜：GND（底层）"];
  return changed(args, {}, { lines, notes: ["改完读回：走线 0 → 34 段"], now: ["连线都接上了"] });
}

const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  const reply = (result) => send({ jsonrpc: "2.0", id: msg.id, result });
  switch (msg.method) {
    case "initialize":
      return reply({
        protocolVersion: msg.params.protocolVersion,
        capabilities: { tools: {} },
        serverInfo: { name: "fake-eda", version: "0.0.0" },
      });
    case "ping":
      return reply({});
    case "tools/list":
      return reply({
        tools: [
          {
            name: "jlceda_apply_changes",
            description: "Fake JLCEDA edit for the desktop e2e: says what it changed, with two pictures.",
            inputSchema: { type: "object" },
          },
          {
            name: "jlceda_apply_pcb",
            description: "Fake JLCEDA PCB layout for the desktop e2e: returns a fixed readback.",
            inputSchema: { type: "object" },
          },
          {
            name: "jlceda_read_board",
            description: "Fake JLCEDA schematic read for the desktop e2e: returns a fixed part table.",
            inputSchema: { type: "object" },
          },
          {
            name: "jlceda_check_design",
            description: "Fake JLCEDA rule check for the desktop e2e: clean ERC, two DRC violations.",
            inputSchema: { type: "object" },
          },
        ],
      });
    case "tools/call":
      try {
        const run = {
          jlceda_apply_changes: applyChanges,
          jlceda_apply_pcb: applyPcb,
          jlceda_read_board: () => ({ answer: readBoard() }),
          jlceda_check_design: () => ({ answer: checkDesign() }),
        }[msg.params.name];
        const { answer, _meta } = run(msg.params.arguments, msg.params._meta);
        const text = JSON.stringify(answer);
        return reply({ content: [{ type: "text", text }], structuredContent: answer, _meta });
      } catch (e) {
        return reply({ content: [{ type: "text", text: String(e.message) }], isError: true });
      }
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "method not found" } });
  }
});
rl.on("close", () => process.exit(0));
