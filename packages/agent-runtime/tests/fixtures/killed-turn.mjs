// A turn whose process is killed inside a tool call, for tests/resume.test.ts: `<projectRoot> <serverUrl> <wire>`.
import { registerHooks } from "node:module";

// The sources import each other as `.js`; this process runs them as they are, without a build.
const src = new URL("../../src/", import.meta.url).href;
registerHooks({
  resolve(specifier, context, next) {
    const ours = specifier.startsWith(".") && context.parentURL?.startsWith(src);
    return next(ours ? specifier.replace(/\.js$/, ".ts") : specifier, context);
  },
});

const { JsonlSessionStore, LeadEngineerAgent, OfficialSdkTransport, PolicyEngine } = await import(
  "../../src/index.ts"
);
const { target, tools } = await import("./resume-shared.ts");
const [root, url, wire] = process.argv.slice(2);

const agent = new LeadEngineerAgent({
  projectRoot: root,
  target: target(wire, url),
  transport: new OfficialSdkTransport(),
  policy: new PolicyEngine(),
  sessionStore: new JsonlSessionStore(root, "desktop"),
  host: {
    listTools: async () => tools,
    callTool: async (name, args) => {
      if (name === "workspace_create_workcopy") process.kill(process.pid, "SIGKILL");
      return { isError: false, text: `read ${args.path}` };
    },
  },
});
await agent.runTurn("revise the board");
