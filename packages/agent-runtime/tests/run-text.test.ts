import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  type AssistantMessage,
  type HostMcpGateway,
  type HostResourceContents,
  LeadEngineerAgent,
  type ModelTurnInput,
  PolicyEngine,
  READ_RUN_FILE_TOOL_NAME,
} from "../src/index.js";

// #394：审图的标准 / 严格模式把审查包写进运行目录，要模型逐个读；模型得真有工具能读到。

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };
const REVIEW_TOOL = "nexteda_review_schematic__schreview_run";
const RUN = "nexteda://run/nexteda_review_schematic/1766460000000-0123abcd";
const OTHER_RUN = "nexteda://run/nexteda_review_schematic/1766460000001-0123abcd";
const FORGED_RUN = "nexteda://run/nexteda_mfg_check/1766460000000-0123abcd";
const LINT = `${RUN}/lint.json`;
/** Named by the tool as `packets/<fileKey>.json`, but past the links the host lists one by one. */
const PACKET = `${RUN}/packets/power.json`;
const PACKET_TEXT = JSON.stringify({ subject: "电源", components: [{ ref: "U1" }, { ref: "C7" }] });
const LONG = "x".repeat(20_000);

const FILES: Record<string, HostResourceContents> = {
  [LINT]: { text: '{"findings":[]}', mimeType: "application/json" },
  [PACKET]: { text: PACKET_TEXT, mimeType: "application/json" },
  [`${RUN}/log.txt`]: { text: LONG, mimeType: "text/plain" },
  [`${RUN}/shot.png`]: { blob: "AAAA", mimeType: "image/png" },
  [`${OTHER_RUN}/lint.json`]: { text: "secret", mimeType: "application/json" },
  [`${FORGED_RUN}/report.json`]: { text: "secret", mimeType: "application/json" },
};

function host(reads: string[], withReader = true): HostMcpGateway {
  return {
    async listTools() {
      return [
        {
          name: REVIEW_TOOL,
          description: "review",
          input_schema: { type: "object", properties: {} },
          annotations: { readOnlyHint: true },
        },
      ];
    },
    async callTool() {
      return {
        isError: false,
        text: "awaiting_ai",
        resourceLinks: [
          { uri: LINT, name: "lint.json", mimeType: "application/json" },
          { uri: `${FORGED_RUN}/report.json`, name: "report.json", mimeType: "application/json" },
        ],
      };
    },
    async listResources() {
      return [];
    },
    async readResource() {
      return "";
    },
    ...(withReader
      ? {
          async readResourceContents(uri: string) {
            reads.push(uri);
            const file = FILES[uri];
            if (!file) throw new Error("never written or pruned");
            return file;
          },
        }
      : {}),
    async close() {},
  };
}

/** Runs the review, then makes the given read_run_file calls one per turn. */
async function run(calls: Record<string, unknown>[], withReader = true) {
  const seen: ModelTurnInput[] = [];
  const reads: string[] = [];
  const call = (id: string, name: string, args: Record<string, unknown> = {}): AssistantMessage => ({
    role: "assistant",
    origin: "anthropic",
    blocks: [{ type: "tool_call", id, name, arguments: args }],
  });
  const turns: AssistantMessage[] = [
    call("r", REVIEW_TOOL),
    ...calls.map((args, i) => call(`f${i}`, READ_RUN_FILE_TOOL_NAME, args)),
    { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "done" }] },
  ];
  let step = 0;
  const lead = new LeadEngineerAgent({
    projectRoot: REPO,
    target,
    transport: {
      async complete(input) {
        seen.push({ ...input, history: structuredClone(input.history) });
        return turns[step++] as AssistantMessage;
      },
    },
    policy: new PolicyEngine(),
    host: host(reads, withReader),
    maxStepsPerTurn: 40,
  });
  await lead.runTurn("review it");
  /** The result of the n-th call (0 = the review itself). */
  const result = (n: number) => {
    const block = seen[n + 1]?.history.at(-1)?.blocks[0];
    if (block?.type !== "tool_result") throw new Error(`no tool result ${n}`);
    return {
      isError: block.is_error,
      text: block.blocks.map((b) => (b.type === "text" ? b.text : "")).join(""),
    };
  };
  return { seen, reads, result };
}

describe("read_run_file", () => {
  it("tells the model how to read what the tool wrote, and that the picture tool is not for it", async () => {
    const { seen, result } = await run([]);
    expect(seen[0]?.tools?.map((t) => t.name)).toContain(READ_RUN_FILE_TOOL_NAME);
    expect(result(0).text).toContain(`${READ_RUN_FILE_TOOL_NAME} {"uri"`);
    expect(result(0).text).toContain(`${RUN}/<path>`);
    expect(result(0).text).not.toContain("open_image");
  });

  it("reads a packet the tool only named by path, whole, by pointer or by words", async () => {
    const { result } = await run([
      { uri: PACKET },
      { uri: PACKET, pointer: "/components/1" },
      { uri: PACKET, query: "c7" },
    ]);
    expect(result(1)).toEqual({
      isError: false,
      text: `[run_file ${PACKET} chars 0-${PACKET_TEXT.length} of ${PACKET_TEXT.length}]\n${PACKET_TEXT}`,
    });
    expect(result(2).text).toMatch(/pointer=\/components\/1 .*\n\{"ref":"C7"\}$/);
    expect(result(3).text).toMatch(/query="c7": 1 match.*\n@\d+ .*"ref":"C7"/);
  });

  it("hands a long file over in parts and says where the next one starts", async () => {
    const uri = `${RUN}/log.txt`;
    const { result } = await run([{ uri }, { uri, offset: 8000, limit: 999_999 }]);
    expect(result(1).text).toContain("chars 0-8000 of 20000; more: offset=8000");
    expect(result(2).text).toContain("chars 8000-20000 of 20000]");
  });

  it("refuses files of runs the host never linked, and paths that climb out, without asking the host", async () => {
    const bad = [
      `${OTHER_RUN}/lint.json`,
      `${FORGED_RUN}/report.json`,
      `${RUN}/../1766460000001-0123abcd/lint.json`,
      `${RUN}/%2e%2e/1766460000001-0123abcd/lint.json`,
      `${RUN}/a%2f..%2f..%2flint.json`,
      `${RUN}/a%5c..%5clint.json`,
      `${RUN}/%zz`,
      `${RUN}/`,
      RUN,
      "nexteda://workspace/project.md",
      "file:///C:/Users/x/secret.txt",
      "packets/power.json",
      "",
    ];
    const { reads, result } = await run([...bad.map((uri) => ({ uri })), {}]);
    expect(reads).toEqual([]);
    for (let n = 1; n <= bad.length + 1; n++) {
      expect([bad[n - 1], result(n).isError]).toEqual([bad[n - 1], true]);
      expect(result(n).text).toContain("reads only files of runs a tool linked");
    }
  });

  it("explains a picture, a missing file and a pointer into plain text", async () => {
    const { result } = await run([
      { uri: `${RUN}/shot.png` },
      { uri: `${RUN}/packets/gone.json` },
      { uri: `${RUN}/log.txt`, pointer: "/a" },
      { uri: PACKET, pointer: "/nope" },
    ]);
    expect(result(1).text).toContain("is image/png, not text. Look at it with open_image");
    expect(result(2).text).toContain("never written or pruned");
    expect(result(3).text).toContain("is not JSON");
    expect(result(4).text).toContain('No key "nope"');
    for (const n of [1, 2, 3, 4]) expect(result(n).isError).toBe(true);
  });

  it("is not offered or hinted at when the host connection cannot read resources", async () => {
    const { seen, result } = await run([], false);
    expect(seen[0]?.tools?.map((t) => t.name)).not.toContain(READ_RUN_FILE_TOOL_NAME);
    expect(result(0).text).toContain("[linked files]");
    expect(result(0).text).not.toContain(READ_RUN_FILE_TOOL_NAME);
  });
});
