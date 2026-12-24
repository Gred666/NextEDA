import { readFileSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { crc32, deflateSync } from "node:zlib";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  AgentProfileRegistry,
  type AssistantMessage,
  cropRgba,
  DEFAULT_IMAGE_MAX_SIDE,
  DELEGATE_SUBAGENT_TOOL_NAME,
  decodePng,
  encodePng,
  type HostMcpGateway,
  type HostResourceContents,
  type HostToolResult,
  LeadEngineerAgent,
  LinkedRunFiles,
  ModelRouter,
  type ModelTransport,
  type ModelTurnInput,
  OfficialSdkTransport,
  OPEN_IMAGE_TOOL_NAME,
  PngError,
  PolicyEngine,
  ProviderRegistry,
  pngSize,
  type RgbaImage,
  shrinkRgba,
} from "../src/index.js";
import { PNG_FIXTURES } from "./fixtures/png-fixtures.js";

// #313：模型能按需打开本次运行里工具画出的图，只限宿主给过的链接；大图先缩小，或只看一块。

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "..", "..", "..");
const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };

describe("PNG reader", () => {
  for (const [name, { png, rgba }] of Object.entries(PNG_FIXTURES)) {
    it(`decodes ${name} (every row filter) to the RGBA the independent writer expects`, () => {
      const image = decodePng(Buffer.from(png, "base64"));
      expect([image.width, image.height]).toEqual([5, 5]);
      expect(Buffer.from(image.data).toString("base64")).toBe(rgba);
    });
  }

  it("reads a real screenshot and writes it back losslessly", () => {
    const bytes = readFileSync(path.join(REPO, "design", "screens", "decision-diff-light.png"));
    const image = decodePng(bytes);
    expect(pngSize(bytes)).toEqual({ width: image.width, height: image.height });
    expect(image.width).toBeGreaterThan(500);
    const again = decodePng(encodePng(image));
    expect(Buffer.from(again.data).equals(Buffer.from(image.data))).toBe(true);
  });

  it("refuses broken files instead of guessing", () => {
    const good = Buffer.from(PNG_FIXTURES.rgb8?.png ?? "", "base64");
    expect(() => decodePng(Buffer.from("not a png"))).toThrow(PngError);
    const badCrc = Buffer.from(good);
    badCrc[30] = (badCrc[30] as number) ^ 0xff;
    expect(() => decodePng(badCrc)).toThrow(/CRC/);
    expect(() => decodePng(good.subarray(0, good.length - 20))).toThrow(PngError);
  });

  it("refuses image data that inflates past what the header needs, without inflating it all", () => {
    // A 1x1 picture whose 32 KiB of image data inflates to 32 MiB: the host serves files up to
    // 16 MiB, which could otherwise inflate to gigabytes and take the whole agent down.
    const chunk = (type: string, body: Buffer) => {
      const head = Buffer.alloc(8);
      head.writeUInt32BE(body.length, 0);
      head.write(type, 4, "latin1");
      const crc = Buffer.alloc(4);
      crc.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), body])) >>> 0, 0);
      return Buffer.concat([head, body, crc]);
    };
    const ihdr = Buffer.from([0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    const bomb = Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      chunk("IHDR", ihdr),
      chunk("IDAT", deflateSync(Buffer.alloc(32 * 1024 * 1024))),
      chunk("IEND", Buffer.alloc(0)),
    ]);
    expect(bomb.length).toBeLessThan(64 * 1024);
    expect(() => decodePng(bomb)).toThrow(PngError);
    // The same picture with exactly the data its header needs still reads.
    const fine = Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      chunk("IHDR", ihdr),
      chunk("IDAT", deflateSync(Buffer.from([0, 200]))),
      chunk("IEND", Buffer.alloc(0)),
    ]);
    expect([...decodePng(fine).data]).toEqual([200, 200, 200, 255]);
  });
});

/** w x h, every pixel a function of its position. */
function pattern(
  width: number,
  height: number,
  at: (x: number, y: number) => [number, number, number],
): RgbaImage {
  const data = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const [r, g, b] = at(x, y);
      data.set([r, g, b, 255], (y * width + x) * 4);
    }
  }
  return { width, height, data };
}

describe("crop and shrink", () => {
  it("averages the pixels under each output pixel", () => {
    const checker = pattern(4, 4, (x, y) => ((x + y) % 2 ? [255, 255, 255] : [0, 0, 0]));
    const small = shrinkRgba(checker, 2);
    expect([small.width, small.height]).toEqual([2, 2]);
    expect([...small.data.subarray(0, 4)]).toEqual([128, 128, 128, 255]);
    expect(shrinkRgba(checker, 8)).toBe(checker);
  });

  it("keeps the region's pixels as they were and clamps it to the picture", () => {
    const img = pattern(10, 6, (x, y) => [x * 10, y * 10, 7]);
    const part = cropRgba(img, { x: 8, y: 4, width: 50, height: 50 });
    expect([part.width, part.height]).toEqual([2, 2]);
    expect([...part.data.subarray(0, 3)]).toEqual([80, 40, 7]);
    expect(() => cropRgba(img, { x: 20, y: 0, width: 5, height: 5 })).toThrow(/outside/);
  });
});

const RUN = "nexteda://run/nexteda_eda_jlceda/1766460000000-0123abcd";
const BIG_PNG_URI = `${RUN}/render/schematic-page1.png`;
const SVG_URI = `${RUN}/render/schematic-page1.svg`;
const OTHER_RUN_URI = "nexteda://run/nexteda_eda_jlceda/1766460000001-0123abcd/render/schematic-page1.png";
/** As the host names it: `<plugin slug>__<tool>`, the same slug as its run links. */
const RENDER_TOOL = "nexteda_eda_jlceda__jlceda_render_visuals";
const EARLIER_RUN_URI = "nexteda://run/nexteda_eda_jlceda/1766460000000-00000000/";
/** A link the plugin wrote into its own result, pointing at another plugin's run: not the host's. */
const FORGED_URI = "nexteda://run/nexteda_mfg_check/1766460000000-0123abcd/report.png";

/** 3000 x 1200 with a sharp mark at (2900, 1100) that only a full-detail region shows unblurred. */
function bigRender(): Buffer {
  return encodePng(
    pattern(3000, 1200, (x, y) =>
      x >= 2900 && x < 2910 && y >= 1100 && y < 1110 ? [255, 0, 0] : [255, 255, 255],
    ),
  );
}

function renderHost(reads: string[], withReader = true): HostMcpGateway {
  const big = bigRender().toString("base64");
  const files: Record<string, HostResourceContents> = {
    [BIG_PNG_URI]: { blob: big, mimeType: "image/png" },
    [SVG_URI]: { text: "<svg/>", mimeType: "image/svg+xml" },
    [OTHER_RUN_URI]: { blob: big, mimeType: "image/png" },
    [FORGED_URI]: { blob: big, mimeType: "image/png" },
  };
  const render: HostToolResult = {
    isError: false,
    text: "rendered 1 page",
    structuredContent: { pages: 1 },
    resourceLinks: [
      { uri: BIG_PNG_URI, name: "render/schematic-page1.png", mimeType: "image/png" },
      { uri: SVG_URI, name: "render/schematic-page1.svg", mimeType: "image/svg+xml" },
      { uri: "nexteda://workspace/project.md", name: "project.md" },
      { uri: FORGED_URI, name: "report.png", mimeType: "image/png" },
      // The plugin names an earlier run of its own; the host's link comes last.
      { uri: EARLIER_RUN_URI, name: "run-index.json" },
      { uri: `${RUN}/`, name: "run-index.json" },
    ],
  };
  return {
    async listTools() {
      return [
        {
          name: RENDER_TOOL,
          description: "render",
          input_schema: { type: "object", properties: {} },
          annotations: { readOnlyHint: true },
        },
      ];
    },
    async callTool(name) {
      return name === RENDER_TOOL ? render : { isError: true, text: "unknown tool" };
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
            const file = files[uri];
            if (!file) throw new Error(`unknown resource ${uri}`);
            return file;
          },
        }
      : {}),
    async close() {},
  };
}

function call(id: string, name: string, args: Record<string, unknown> = {}): AssistantMessage {
  return {
    role: "assistant",
    origin: "anthropic",
    blocks: [{ type: "tool_call", id, name, arguments: args }],
  };
}

/** Renders once, then makes the given open_image calls one per turn, then answers. */
function script(seen: ModelTurnInput[], opens: Record<string, unknown>[]): ModelTransport {
  const turns: AssistantMessage[] = [
    call("r1", RENDER_TOOL),
    ...opens.map((args, i) => call(`o${i + 1}`, OPEN_IMAGE_TOOL_NAME, args)),
    { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "done" }] },
  ];
  let step = 0;
  return {
    async complete(input) {
      seen.push({ ...input, history: structuredClone(input.history) });
      return turns[step++] as AssistantMessage;
    },
  };
}

async function run(opens: Record<string, unknown>[], withReader = true) {
  const seen: ModelTurnInput[] = [];
  const reads: string[] = [];
  const lead = new LeadEngineerAgent({
    projectRoot: REPO,
    target,
    transport: script(seen, opens),
    policy: new PolicyEngine(),
    host: renderHost(reads, withReader),
  });
  await lead.runTurn("draw it and check the designators");
  /** The tool result that answered the n-th call (0 = the render). */
  const result = (n: number) => {
    const msg = seen[n + 1]?.history.at(-1);
    if (msg?.role !== "user" || msg.blocks[0]?.type !== "tool_result") throw new Error(`no tool result ${n}`);
    return msg.blocks[0];
  };
  return { seen, reads, result };
}

function imageOf(block: { blocks: Array<{ type: string; data?: string }> }) {
  const img = block.blocks.find((b) => b.type === "image");
  if (!img?.data) throw new Error("no image");
  return decodePng(Buffer.from(img.data, "base64"));
}

describe("open_image", () => {
  it("lists the run files the host linked, and nothing is attached until the model asks", async () => {
    const { seen, reads, result } = await run([]);
    expect(seen[0]?.tools.map((t) => t.name)).toContain(OPEN_IMAGE_TOOL_NAME);
    const render = result(0);
    const listing = render.blocks.map((b) => (b.type === "text" ? b.text : "")).join("\n");
    expect(listing).toContain(`[run] ${RUN}/\n[linked files]`);
    expect(listing).not.toContain(EARLIER_RUN_URI);
    expect(listing).toContain(`- ${BIG_PNG_URI} (image/png)`);
    expect(listing).toContain(`- ${SVG_URI} (image/svg+xml)`);
    expect(listing).toContain(OPEN_IMAGE_TOOL_NAME);
    expect(listing).toContain("Where a plugin tool wants a path, give it a link from here");
    expect(listing).not.toContain("nexteda://workspace/project.md");
    expect(listing).not.toContain(FORGED_URI);
    expect(render.blocks.some((b) => b.type === "image")).toBe(false);
    expect(reads).toEqual([]);
  });

  it("names the run of a call that wrote no files, and of its own plugin only", () => {
    const link = { uri: `${RUN}/`, name: "run-index.json" };
    expect(new LinkedRunFiles().add([link], { openImages: true, readFiles: true }, RENDER_TOOL)).toBe(
      `[run] ${RUN}/`,
    );
    expect(
      new LinkedRunFiles().add(
        [link],
        { openImages: true, readFiles: true },
        "nexteda_mfg_check__mfg_cross_check",
      ),
    ).toBe("");
    expect(new LinkedRunFiles().add([link], { openImages: true, readFiles: true }, "workspace_status")).toBe(
      "",
    );
  });

  it("shows a large render shrunk to the default size, and a region at full detail", async () => {
    const { reads, result } = await run([
      { uri: BIG_PNG_URI },
      { uri: BIG_PNG_URI, region: { x: 2880, y: 1080, width: 60, height: 60 } },
    ]);
    const whole = result(1);
    expect(whole.is_error).toBe(false);
    const shrunk = imageOf(whole);
    expect([shrunk.width, shrunk.height]).toEqual([DEFAULT_IMAGE_MAX_SIDE, 627]);
    expect(whole.blocks[0]).toMatchObject({ type: "text" });
    expect(JSON.stringify(whole.blocks[0])).toContain("3000x1200");

    const part = result(2);
    const detail = imageOf(part);
    expect([detail.width, detail.height]).toEqual([60, 60]);
    // The 10 x 10 red mark sits at (20, 20) in the region, sharp: no averaging at full detail.
    const at = (x: number, y: number) => [...detail.data.subarray((y * 60 + x) * 4, (y * 60 + x) * 4 + 4)];
    expect(at(25, 25)).toEqual([255, 0, 0, 255]);
    expect(at(19, 25)).toEqual([255, 255, 255, 255]);
    expect(JSON.stringify(part.blocks[0])).toContain("at full detail");
    expect(reads).toEqual([BIG_PNG_URI, BIG_PNG_URI]);
  });

  it("honours a smaller maxSide", async () => {
    const { result } = await run([{ uri: BIG_PNG_URI, maxSide: 300 }]);
    expect(pngSize(Buffer.from((result(1).blocks[1] as { data: string }).data, "base64"))).toEqual({
      width: 300,
      height: 120,
    });
  });

  it("refuses links the host never gave, without asking the host", async () => {
    const { reads, result } = await run([
      { uri: OTHER_RUN_URI },
      { uri: "nexteda://workspace/project.md" },
      { uri: `${RUN}/render/../../../../secret.png` },
      { uri: "file:///etc/passwd" },
      { uri: `${RUN}/render/schematic-page1.png?x=1` },
      // A link the tool's result carried for another plugin's run is not one the host gave.
      { uri: FORGED_URI },
    ]);
    for (let n = 1; n <= 6; n++) {
      expect(result(n).is_error).toBe(true);
      expect(JSON.stringify(result(n).blocks)).toContain("opens only the nexteda://run/");
    }
    expect(reads).toEqual([]);
  });

  it("says an SVG is not a picture the model can look at, and points to the PNG", async () => {
    const { result } = await run([{ uri: SVG_URI }]);
    expect(result(1).is_error).toBe(true);
    expect(JSON.stringify(result(1).blocks)).toContain("SVG drawing");
  });

  it("is not offered when the host connection cannot read resources", async () => {
    const { seen, result } = await run([], false);
    expect(seen[0]?.tools.map((t) => t.name)).not.toContain(OPEN_IMAGE_TOOL_NAME);
    const listing = JSON.stringify(result(0).blocks);
    expect(listing).toContain("[linked files]");
    expect(listing).not.toContain(`${OPEN_IMAGE_TOOL_NAME} {`);
  });
});

describe("open_image beyond the lead", () => {
  const servers: http.Server[] = [];
  afterEach(() => {
    for (const s of servers.splice(0)) s.close();
  });

  it("lets a read-only reviewer open the pictures the lead's tools rendered, and nothing else", async () => {
    const seen: ModelTurnInput[] = [];
    const reads: string[] = [];
    const turns: AssistantMessage[] = [
      call("r1", RENDER_TOOL),
      call("d1", DELEGATE_SUBAGENT_TOOL_NAME, {
        agent: "reviewer",
        brief: `Check the designators in ${BIG_PNG_URI}`,
      }),
      call("s1", OPEN_IMAGE_TOOL_NAME, {
        uri: BIG_PNG_URI,
        region: { x: 2880, y: 1080, width: 60, height: 60 },
      }),
      call("s2", OPEN_IMAGE_TOOL_NAME, { uri: OTHER_RUN_URI }),
      {
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "text", text: "[tool] designators readable" }],
      },
      { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "reviewed" }] },
    ];
    let step = 0;
    const transport: ModelTransport = {
      async complete(input) {
        seen.push({ ...input, history: structuredClone(input.history) });
        return turns[step++] as AssistantMessage;
      },
    };
    const lead = new LeadEngineerAgent({
      projectRoot: REPO,
      target,
      transport,
      router: new ModelRouter({ registry: new ProviderRegistry(), transport, routing: { default: target } }),
      policy: new PolicyEngine(),
      host: renderHost(reads),
      profiles: new AgentProfileRegistry(),
    });
    await lead.runTurn("draw it and have it reviewed");

    // seen[2] is the reviewer's first request: a clean context that still offers open_image.
    expect(seen[2]?.history.some((m) => JSON.stringify(m).includes("rendered 1 page"))).toBe(false);
    expect(seen[2]?.tools.map((t) => t.name)).toContain(OPEN_IMAGE_TOOL_NAME);
    const opened = seen[3]?.history.at(-1);
    if (opened?.role !== "user" || opened.blocks[0]?.type !== "tool_result")
      throw new Error("no reviewer result");
    expect(opened.blocks[0].is_error).toBe(false);
    expect([imageOf(opened.blocks[0]).width]).toEqual([60]);
    const refused = seen[4]?.history.at(-1);
    expect(JSON.stringify(refused)).toContain("opens only the nexteda://run/");
    expect(reads).toEqual([BIG_PNG_URI]);
  });

  it("gives a model that takes no images a note in place of the picture, as for any other image (#342)", async () => {
    const bodies: Array<Record<string, unknown>> = [];
    let step = 0;
    const server = http.createServer((req, res) => {
      let raw = "";
      req.on("data", (c) => {
        raw += c;
      });
      req.on("end", () => {
        bodies.push(JSON.parse(raw));
        step++;
        const message =
          step === 1
            ? {
                role: "assistant",
                content: null,
                tool_calls: [
                  {
                    id: "r1",
                    type: "function",
                    function: { name: RENDER_TOOL, arguments: "{}" },
                  },
                ],
              }
            : step === 2
              ? {
                  role: "assistant",
                  content: null,
                  tool_calls: [
                    {
                      id: "o1",
                      type: "function",
                      function: {
                        name: OPEN_IMAGE_TOOL_NAME,
                        arguments: JSON.stringify({ uri: BIG_PNG_URI }),
                      },
                    },
                  ],
                }
              : { role: "assistant", content: "ok" };
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            choices: [{ index: 0, message, finish_reason: step < 3 ? "tool_calls" : "stop" }],
          }),
        );
      });
    });
    servers.push(server);
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    const events: AgentEvent[] = [];
    const registry = new ProviderRegistry();
    const lead = new LeadEngineerAgent({
      projectRoot: REPO,
      target: { provider: "deepseek", model: "deepseek-v4-pro", effort: "medium", baseUrl },
      transport: new OfficialSdkTransport({ registry, env: { DEEPSEEK_API_KEY: "k" } }),
      policy: new PolicyEngine(),
      host: renderHost([]),
      onEvent: (e) => events.push(e),
    });
    await lead.runTurn("draw it");
    const third = JSON.stringify(bodies[2]);
    expect(third).not.toContain("image_url");
    expect(third).toContain("takes no image input");
    expect(events.some((e) => e.type === "images_withheld")).toBe(true);
  });
});
