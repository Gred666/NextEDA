import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { ModelRouter } from "@nexteda/agent-runtime";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { providerRegistry } from "./registry";
import { loadRoles, readonlyCacheDir, userDataDir } from "./roles";

let root: string;
let project: string;
beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "nexteda-roles-"));
  project = join(root, "project");
});
afterEach(() => {
  vi.unstubAllEnvs();
  rmSync(root, { recursive: true, force: true });
});

function write(where: "user" | "project", name: string, settings = "", body = "正文") {
  const dir = where === "user" ? join(root, "data", "agents") : join(project, ".nexteda", "agents");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, `${name}.md`), `---\ndescription: 查电源\n${settings}\n---\n${body}`);
}

/** 主程用 DeepSeek，复核用通义；只有这两家有密钥 */
function load(options: { trusted?: boolean; hostTools?: string[]; env?: Record<string, string> } = {}) {
  const env = {
    NEXTEDA_DATA_DIR: join(root, "data"),
    DEEPSEEK_API_KEY: "a",
    DASHSCOPE_API_KEY: "b",
    ...options.env,
  };
  const registry = providerRegistry({});
  const router = new ModelRouter({
    registry,
    transport: { complete: () => Promise.reject(new Error("这里不发请求")) },
    routing: {
      default: { provider: "deepseek", model: "lead-model" },
      overrides: { reviewer: { provider: "qwen", model: "review-model" } },
    },
    env,
  });
  const { trusted = true, hostTools } = options;
  return loadRoles({
    env,
    projectDir: project,
    trusted,
    registry,
    router,
    ...(hostTools ? { hostTools } : {}),
  });
}

describe("loadRoles（#546）", () => {
  it("自带复核总在，用的是设置里的复核模型；用户的和项目的都加进来", () => {
    write("user", "电源审查员");
    write("project", "emc", "model: reviewer");
    const { report } = load();
    expect(report.roles.map((r) => [r.name, r.source, r.runsOn])).toEqual([
      ["reviewer", "builtin", "qwen/review-model"],
      ["电源审查员", "user", "deepseek/lead-model"],
      ["emc", "project", "qwen/review-model"],
    ]);
    expect(report).toMatchObject({ problems: [], projectRolesOff: false });
    expect(report.roles[2]?.file).toBe(join(project, ".nexteda", "agents", "emc.md"));
  });

  it("没信任的项目：项目里的一个不读（含 review: true），只告诉用户有；用户自己的照常", () => {
    write("user", "电源审查员");
    write("project", "emc", "review: true");
    write("project", "broken", "readOnly: maybe");
    const { report, profiles } = load({ trusted: false });
    expect(report.roles.map((r) => r.name)).toEqual(["reviewer", "电源审查员"]);
    expect(profiles.get("emc")).toBeUndefined();
    expect(report).toMatchObject({ problems: [], projectRolesOff: true });
    expect(profiles.formatDelegationCatalog()).not.toContain("emc");
  });

  it("模型写错、厂商不认识、没有密钥：这个角色不能用，说清原因，不换成别的模型", () => {
    write("user", "a-short", "model: opus");
    write("user", "b-vendor", "model: nobody/some-model");
    write("user", "c-custom", "model: custom/some-model");
    write("user", "d-key", "model: openai/gpt-x");
    write("user", "e-effort", "model: qwen/qwen4-max#hihg");
    write("user", "f-ok", "model: qwen/qwen4-max#high");
    const { report, profiles } = load();
    expect(report.roles.map((r) => [r.name, r.runsOn])).toEqual([
      ["reviewer", "qwen/review-model"],
      ["f-ok", "qwen/qwen4-max"],
    ]);
    expect(report.problems.map((p) => [p.name, p.loaded])).toEqual(
      ["a-short", "b-vendor", "c-custom", "d-key", "e-effort"].map((name) => [name, false]),
    );
    const says = report.problems.map((p) => p.message);
    expect(says[0]).toContain("厂商/模型名");
    expect(says[1]).toContain("没有「nobody」这个厂商");
    expect(says[2]).toContain("自定义端点");
    expect(says[3]).toContain("「openai」还没有密钥");
    expect(says[4]).toContain("思考档位");
    expect(profiles.whyUnavailable("d-key")).toContain("「openai」还没有密钥");
    // 填上密钥就能用
    expect(load({ env: { OPENAI_API_KEY: "c" } }).report.roles.map((r) => r.name)).toContain("d-key");
  });

  it("工具名写错、写了不认识的设置：能用，但说出来；没连宿主时不知道有哪些工具，不乱说", () => {
    write("user", "a", "tools: [workspace_read_file, open_image, Bash]\ndisallowedTools: jlceda_probe");
    write("user", "b", "skills: [hw-checklist]");
    const hostTools = ["workspace_read_file", "eda-jlceda__jlceda_probe"];
    const { report } = load({ hostTools });
    expect(report.roles.map((r) => r.name)).toEqual(["reviewer", "a", "b"]);
    expect(report.problems).toMatchObject([
      { name: "b", loaded: true, message: expect.stringContaining("skills") },
      { name: "a", loaded: true, message: expect.stringContaining("Bash、jlceda_probe。") },
    ]);
    expect(load().report.problems.map((p) => p.name)).toEqual(["b"]);
  });

  it("review: true 角色把 submit_review 写进 tools 不误报；非复核角色写它照样提醒", () => {
    write("user", "power-rev", "review: true\ntools: [workspace_read_file, submit_review]");
    write("user", "plain", "tools: [workspace_read_file, submit_review]");
    const { report, profiles } = load({ hostTools: ["workspace_read_file"] });
    expect(profiles.get("power-rev")?.review).toBe(true);
    expect(report.problems).toMatchObject([
      { name: "plain", loaded: true, message: expect.stringContaining("submit_review。") },
    ]);
  });

  it("仓库里的例子拿来就能用", async () => {
    const { AgentProfileRegistry } = await import("@nexteda/agent-runtime");
    const examples = AgentProfileRegistry.discover({
      userDir: join(__dirname, "../../../../examples/roles"),
    });
    expect(examples.problems()).toEqual([]);
    expect(examples.get("电源审查员")).toMatchObject({ readOnly: true, model: "reviewer" });
  });
});

it("只读项目的长结果放在用户数据目录；项目包着数据目录时不存", () => {
  const env = { NEXTEDA_DATA_DIR: join(root, "data") };
  expect(readonlyCacheDir(env, project)).toBe(join(root, "data", "cache"));
  for (const inside of [root, join(root, "data")]) expect(readonlyCacheDir(env, inside)).toBeUndefined();
  expect(readonlyCacheDir({ NEXTEDA_DATA_DIR: join(project, "..data") }, project)).toBeUndefined();
  // 打开的就是缓存文件夹自己
  expect(readonlyCacheDir(env, join(root, "data", "cache"))).toBeUndefined();
});

describe("userDataDir", () => {
  it("听 NEXTEDA_DATA_DIR 的，要绝对路径", () => {
    expect(userDataDir({ NEXTEDA_DATA_DIR: ` ${root} ` })).toBe(root);
    expect(userDataDir({ NEXTEDA_DATA_DIR: "data" })).toBeUndefined();
  });

  it.runIf(process.platform === "win32")("默认位置问系统要，不看能被改掉的 USERPROFILE", () => {
    vi.stubEnv("USERPROFILE", root);
    expect(userDataDir({})).toBe(join(userInfo().homedir, ".nexteda-data"));
    expect(userDataDir({})).not.toContain(root);
  });
});
