// e2e 用的假嘉立创插件：零依赖的 MCP stdio 服务，只有 `jlceda_apply_changes`、`jlceda_apply_pcb`、
// `jlceda_read_board` 和 `jlceda_check_design`。
// 它不开编辑器，只返回固定的语义 Diff，并把前后两张 SVG 写进宿主给的运行目录（结果里的路径相对运行目录），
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
/** 用例想换一张图或改动说明时，把 `before.svg`、`after.svg`、`diff.json` 放在插件旁边 */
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

const SEMANTIC_DIFF = {
  partsAdded: ["R1"],
  partsRemoved: [],
  partsModified: [{ id: "U1", changes: [{ field: "supplier_part", before: "C100", after: "C200" }] }],
  placementsAdded: [],
  placementsRemoved: [],
  placementsModified: [],
  schematicNetsAdded: ["M0_LINK"],
  schematicNetsRemoved: [],
  schematicNetsModified: [{ net: "GND", addedPins: ["R1.2"], removedPins: [] }],
  pcbNetsAdded: [],
  pcbNetsRemoved: [],
  pcbNetsModified: [],
  viasAdded: [],
  viasRemoved: [],
  viasModified: [],
};

function applyChanges(_args, meta) {
  const dir = meta?.["io.nexteda/runDir"];
  if (!dir) throw new Error("no host run directory");
  const write = (side, content) => {
    const rel = `${side}/nexteda-render-1`;
    fs.mkdirSync(path.join(dir, rel), { recursive: true });
    fs.writeFileSync(path.join(dir, rel, "schematic.svg"), content);
    return { outputDir: rel, schematicSvg: `${rel}/schematic.svg` };
  };
  return {
    source: "tool",
    status: "verified",
    semanticDiff: override("diff.json") ? JSON.parse(override("diff.json")) : SEMANTIC_DIFF,
    visuals: {
      before: write("before", sheet("before", BEFORE)),
      after: write("after", sheet("after", AFTER)),
    },
    pathsRelativeToRunDir: true,
  };
}

/** 改 PCB：固定的摆放差异和读回数量，不带图（真插件的 PCB 图只有 PDF） */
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

function applyPcb() {
  return {
    source: "tool",
    status: "verified",
    semanticDiff: {
      ...SEMANTIC_DIFF,
      partsAdded: [],
      partsModified: [],
      schematicNetsAdded: [],
      schematicNetsModified: [],
      placementsModified: [{ id: "U1", changes: [{ field: "x", before: 100, after: 200 }] }],
    },
    counts: {
      before: { layers: 2, tracks: 0, vias: 0, pours: 0, keepouts: 0 },
      after: { layers: 2, tracks: 34, vias: 4, pours: 1, keepouts: 0 },
    },
    drcViolations: { before: 0, after: 0 },
    newViolations: [],
    unrouted: { connections: 0, nets: {} },
    warnings: [],
  };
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
            description:
              "Fake JLCEDA edit for the desktop e2e: returns a fixed semantic diff and two renders.",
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
        const fixed = {
          jlceda_apply_pcb: applyPcb,
          jlceda_read_board: readBoard,
          jlceda_check_design: checkDesign,
        }[msg.params.name];
        const out = fixed ? fixed() : applyChanges(msg.params.arguments ?? {}, msg.params._meta);
        return reply({ content: [{ type: "text", text: JSON.stringify(out) }], structuredContent: out });
      } catch (e) {
        return reply({ content: [{ type: "text", text: String(e.message) }], isError: true });
      }
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "method not found" } });
  }
});
rl.on("close", () => process.exit(0));
