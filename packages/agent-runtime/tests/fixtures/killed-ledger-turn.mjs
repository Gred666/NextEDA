// A turn whose process is killed inside a tool call, for tests/turn-ledger.test.ts: `<projectRoot>`.
import { registerHooks } from "node:module";

// The sources import each other as `.js`; this process runs them as they are, without a build.
const src = new URL("../../src/", import.meta.url).href;
registerHooks({
  resolve(specifier, context, next) {
    const ours = specifier.startsWith(".") && context.parentURL?.startsWith(src);
    return next(ours ? specifier.replace(/\.js$/, ".ts") : specifier, context);
  },
});

const { JsonlSessionStore, LeadEngineerAgent, PolicyEngine } = await import("../../src/index.ts");
const root = process.argv[2];

const agent = new LeadEngineerAgent({
  projectRoot: root,
  target: { provider: "anthropic", model: "claude-test" },
  transport: {
    complete: async () => ({
      role: "assistant",
      origin: "anthropic",
      blocks: [{ type: "tool_call", id: "c1", name: "look", arguments: {} }],
    }),
  },
  policy: new PolicyEngine(),
  sessionStore: new JsonlSessionStore(root, "desktop"),
  host: {
    listTools: async () => [
      { name: "look", description: "look", input_schema: { type: "object" }, annotations: {} },
    ],
    callTool: async () => process.kill(process.pid, "SIGKILL"),
  },
});
await agent.runTurn("revise the board");
