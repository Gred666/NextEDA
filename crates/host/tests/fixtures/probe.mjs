// A plugin for the tests of how the host runs one. With `keep-running` in its folder it asks not to
// be stopped when idle; after the mode `linger` it takes a second to end. `wait` and `pause` answer
// after a minute and half a second; `compute` and `block` hear nothing for a minute and three
// seconds.
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";

const hold = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
const modes = {
  linger: () => void (linger = true),
  wait: () => sleep(60_000),
  pause: () => sleep(500),
  compute: () => hold(60_000),
  block: () => hold(3_000),
};
let linger = false;

async function answer({ method, params }) {
  if (method === "initialize") {
    const keeps = existsSync("keep-running") ? { experimental: { "io.nexteda/keepRunning": {} } } : {};
    return {
      protocolVersion: params.protocolVersion,
      capabilities: { tools: {}, ...keeps },
      serverInfo: { name: "probe", version: "1" },
    };
  }
  if (method === "tools/list") {
    return { tools: [{ name: "probe", description: "test probe", inputSchema: { type: "object" } }] };
  }
  if (method === "tools/call") {
    await modes[params.arguments?.mode]?.();
    return { content: [{ type: "text", text: "done" }] };
  }
  return {};
}

const lines = createInterface({ input: process.stdin });
lines.on("line", async (line) => {
  const request = JSON.parse(line);
  if (request.id === undefined || !request.method) return;
  const result = await answer(request);
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", id: request.id, result })}\n`);
});
lines.on("close", () => {
  if (linger) hold(1_000);
  process.exit(0);
});
