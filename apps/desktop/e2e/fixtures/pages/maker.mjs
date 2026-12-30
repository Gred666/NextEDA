// e2e 用的插件：一个工具做出 3D 模型，另外两个给它自己的页面（page.html）试着调。零依赖的 MCP stdio 服务。
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";

const box = (material, x0, y0, z0, x1, y1, z1, from) => {
  const corners = [0, 1, 2, 3, 4, 5, 6, 7].map(
    (n) => `v ${n & 1 ? x1 : x0} ${n & 2 ? y1 : y0} ${n & 4 ? z1 : z0}`,
  );
  const faces = [
    [1, 3, 4, 2],
    [5, 6, 8, 7],
    [1, 2, 6, 5],
    [3, 7, 8, 4],
    [1, 5, 7, 3],
    [2, 4, 8, 6],
  ];
  const lines = faces.map((face) => `f ${face.map((n) => n + from).join(" ")}`);
  return [...corners, `usemtl ${material}`, ...lines].join("\n");
};
const OBJ = `mtllib board.mtl\n${box("board", -25, -15, 0, 25, 15, 1.6, 0)}\n${box("chip", -5, -5, 1.6, 5, 5, 3, 8)}\n`;
const MTL = "newmtl board\nKd 0.05 0.35 0.15\nnewmtl chip\nKd 0.1 0.1 0.1\n";

const tool = (name, readOnlyHint) => ({
  name,
  description: `${name} for the desktop e2e.`,
  inputSchema: { type: "object" },
  annotations: { readOnlyHint },
});
const run = {
  make_model(_args, meta) {
    fs.writeFileSync(path.join(meta["io.nexteda/runDir"], "board.obj"), OBJ);
    fs.writeFileSync(path.join(meta["io.nexteda/runDir"], "board.mtl"), MTL);
    return "模型做好了";
  },
  look: (args) => `看到了 ${args.what}`,
  change: () => "改了",
};
const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
readline
  .createInterface({ input: process.stdin })
  .on("line", (line) => {
    const { id, method, params } = JSON.parse(line);
    if (id === undefined) return;
    const answers = {
      initialize: () => ({
        protocolVersion: params.protocolVersion,
        capabilities: { tools: {} },
        serverInfo: { name: "maker", version: "0.0.0" },
      }),
      ping: () => ({}),
      "tools/list": () => ({ tools: [tool("make_model", false), tool("look", true), tool("change", false)] }),
      "tools/call": () => ({
        content: [{ type: "text", text: run[params.name](params.arguments, params._meta) }],
      }),
    };
    if (answers[method]) send({ jsonrpc: "2.0", id, result: answers[method]() });
    else send({ jsonrpc: "2.0", id, error: { code: -32601, message: "method not found" } });
  })
  .on("close", () => process.exit(0));
