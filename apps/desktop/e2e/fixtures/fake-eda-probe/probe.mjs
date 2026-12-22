// e2e 用的假嘉立创插件：零依赖 MCP stdio 服务，只有 `jlceda_probe`。结果由同目录的 mode.json 决定
// （ok / missing / old），文字与官方插件出错时的原话一致（plugins/eda-jlceda/src/process.rs）。测试夹具，不是插件模板。
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";
import { fileURLToPath } from "node:url";

const dir = path.dirname(fileURLToPath(import.meta.url));
const mode = () => JSON.parse(fs.readFileSync(path.join(dir, "mode.json"), "utf8")).mode;

function probe() {
  const m = mode();
  if (m === "missing")
    throw new Error("found 0 official CLI candidates; configure the absolute executable path");
  if (m === "old") throw new Error("CLI 4.1.99.abcd is older than reviewed baseline 4.1.123.e61f456f");
  return {
    source: "tool",
    build: "4.1.123.e61f456f",
    compatibility: { status: "exact_match", build: "4.1.123.e61f456f" },
  };
}

const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  const reply = (result) => send({ jsonrpc: "2.0", id: msg.id, result });
  if (msg.method === "initialize")
    return reply({
      protocolVersion: msg.params.protocolVersion,
      capabilities: { tools: {} },
      serverInfo: { name: "fake-eda-probe", version: "0.0.0" },
    });
  if (msg.method === "ping") return reply({});
  if (msg.method === "tools/list")
    return reply({
      tools: [
        {
          name: "jlceda_probe",
          description: "Fake probe for the desktop e2e.",
          inputSchema: { type: "object", properties: {}, additionalProperties: false },
          annotations: { readOnlyHint: true },
        },
      ],
    });
  if (msg.method === "tools/call") {
    try {
      const out = probe();
      return reply({ content: [{ type: "text", text: JSON.stringify(out) }], structuredContent: out });
    } catch (e) {
      const out = {
        source: "tool",
        status: "failed",
        errorKind: "failed",
        doNotReplay: false,
        message: String(e.message),
      };
      return reply({
        content: [{ type: "text", text: JSON.stringify(out) }],
        structuredContent: out,
        isError: true,
      });
    }
  }
  return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "method not found" } });
});
rl.on("close", () => process.exit(0));
