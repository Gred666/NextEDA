// Finding workflow files (#546): the project's before the person's own, one bad file stops only itself, and a
// project that is not trusted is not looked into.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { findWorkflows, workflowNamed } from "../src/workflow/discover.js";

// Counts what is opened; everything still goes to the real files.
vi.mock("node:fs", async (original) => {
  const real = await original<typeof import("node:fs")>();
  const watched = {
    readFileSync: vi.fn(real.readFileSync),
    readdirSync: vi.fn(real.readdirSync),
  };
  return { ...real, ...watched, default: { ...real, ...watched } };
});

const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) fs.rmSync(d, { recursive: true, force: true });
});
function folder(files: Record<string, string | Buffer> = {}): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-workflows-"));
  dirs.push(dir);
  for (const [name, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    fs.writeFileSync(path.join(dir, name), text);
  }
  return dir;
}
const flow = (name: string) => `name: ${name}\ndescription: 试\nsteps:\n  a: { role: lead, do: x }\n`;
const IN_PROJECT = ".nexteda/workflows";
/** `junction` needs no rights on Windows; elsewhere it is an ordinary link. */
const link = (to: string, at: string) => {
  fs.mkdirSync(path.dirname(at), { recursive: true });
  fs.symlinkSync(to, at, "junction");
};

describe("finding workflows", () => {
  it("lists the project's and the person's own, and takes the project's of the same name", () => {
    const root = folder({
      [`${IN_PROJECT}/电源复核.yaml`]: flow("项目的"),
      [`${IN_PROJECT}/release.yaml`]: flow("发布"),
    });
    const userDataDir = folder({
      "workflows/Release.yaml": flow("自己的发布"),
      "workflows/parts.yaml": flow("选型"),
    });
    const found = findWorkflows({ userDataDir, project: { root, trusted: true } });
    expect(found.workflows.map((w) => [w.id, w.source, w.workflow?.name])).toEqual([
      ["release", "project", "发布"],
      ["电源复核", "project", "项目的"],
      ["parts", "user", "选型"],
    ]);
    expect(found.skipped).toEqual([
      {
        file: path.join(userDataDir, "workflows", "Release.yaml"),
        message: expect.stringMatching(/这个项目里有同名的流程，用的是项目里的/),
      },
    ]);
    expect(workflowNamed(found, " RELEASE ")?.source).toBe("project");
    expect(workflowNamed(found, "../../workflows/parts")).toBeUndefined();
  });

  it("does not run the person's own in place of a project's that is broken", () => {
    const outside = folder({ "release.yaml": flow("外面的") });
    const root = folder({ [`${IN_PROJECT}/release.yaml`]: "name: 缺\n" });
    const linked = folder();
    link(outside, path.join(linked, IN_PROJECT, "release.yaml"));
    const userDataDir = folder({ "workflows/release.yaml": flow("自己的") });
    const why = [
      [root, /没有写 description/],
      [linked, /^这是链接，没有读/],
    ] as const;
    for (const [project, message] of why) {
      const { workflows } = findWorkflows({ userDataDir, project: { root: project, trusted: true } });
      expect(workflows.map((w) => [w.id, w.source, w.workflow])).toEqual([["release", "project", undefined]]);
      expect(workflows[0]?.problems[0]).toMatchObject({
        blocking: true,
        message: expect.stringMatching(message),
      });
    }
  });

  it("stops only the file that is wrong, and says what to do", () => {
    const big = `${flow("大")}# ${"x".repeat(64 * 1024)}`;
    const userDataDir = folder({
      "workflows/big.yaml": big,
      "workflows/gbk.yaml": Buffer.from([0x6e, 0x3a, 0x20, 0xb2, 0xe9]),
      "workflows/slip.yaml": "name：中文冒号\n",
      "workflows/good.yaml": `\ufeff${flow("好的")}`,
      "workflows/wrong-end.yml": flow("x"),
      "workflows/a  b.yaml": flow("x"),
      "workflows/ｇood.yaml": flow("全角的同名"),
      "workflows/old/good.yaml": flow("x"),
      "workflows/.hidden.yaml": flow("x"),
      "workflows/说明.md": "随便写",
    });
    const { workflows, skipped } = findWorkflows({ userDataDir });
    const said = Object.fromEntries(workflows.map((w) => [w.id, w.problems[0]?.message]));
    expect(said).toEqual({
      big: expect.stringMatching(/^文件有 65 KB，最多 64 KB/),
      gbk: "文件不是 UTF-8 编码。用编辑器另存为 UTF-8。",
      slip: expect.stringMatching(/中文冒号/),
      good: undefined,
    });
    // Kept with its byte order mark, so that saving gives the same file back.
    expect(workflowNamed(findWorkflows({ userDataDir }), "good")?.text).toBe(`\ufeff${flow("好的")}`);
    expect(Object.fromEntries(skipped.map((s) => [path.basename(s.file), s.message]))).toEqual({
      "wrong-end.yml": expect.stringMatching(/把 \.yml 改成 \.yaml/),
      "a  b.yaml": expect.stringMatching(/文件名不能用/),
      "ｇood.yaml": expect.stringMatching(/和 good\.yaml 只差大小写或全角半角/),
      old: expect.stringMatching(/不读子文件夹/),
    });
  });

  it("takes a file of exactly 64 KB", () => {
    const text = flow("满");
    const full = `${text}# ${"x".repeat(64 * 1024 - Buffer.byteLength(text) - 2)}`;
    expect(Buffer.byteLength(full)).toBe(64 * 1024);
    const { workflows } = findWorkflows({ userDataDir: folder({ "workflows/full.yaml": full }) });
    expect(workflows[0]?.workflow?.name).toBe("满");
  });

  it("never goes through a link to a folder outside", () => {
    const outside = folder({ "workflows/secret.yaml": flow("外面的"), "secret.yaml": flow("外面的") });
    const whole = folder();
    link(outside, path.join(whole, ".nexteda"));
    const inner = folder({ ".nexteda/project.md": "" });
    link(path.join(outside, "workflows"), path.join(inner, IN_PROJECT));
    for (const root of [whole, inner]) {
      vi.mocked(fs.readFileSync).mockClear();
      const found = findWorkflows({ project: { root, trusted: true } });
      expect(found.workflows).toEqual([]);
      expect(found.skipped[0]?.message).toMatch(/这是一个链接，里面的流程没有读/);
      expect(fs.readFileSync).not.toHaveBeenCalled();
    }
  });

  it("reads and lists nothing of a project that is not trusted, and says there is something", () => {
    const root = folder({ [`${IN_PROJECT}/release.yaml`]: flow("别人的") });
    const userDataDir = folder({ "workflows/release.yaml": flow("自己的") });
    vi.mocked(fs.readFileSync).mockClear();
    vi.mocked(fs.readdirSync).mockClear();
    const found = findWorkflows({ userDataDir, project: { root, trusted: false } });
    expect(found).toMatchObject({ projectOff: true, skipped: [] });
    expect(found.workflows.map((w) => w.workflow?.name)).toEqual(["自己的"]);
    const opened = [...vi.mocked(fs.readFileSync).mock.calls, ...vi.mocked(fs.readdirSync).mock.calls];
    expect(opened.map(([file]) => String(file)).filter((file) => file.startsWith(root))).toEqual([]);
    expect(opened.length).toBeGreaterThan(0);
  });

  it("has nothing to say when there are no folders", () => {
    const none = { workflows: [], skipped: [], projectOff: false };
    const root = folder();
    expect(findWorkflows({})).toEqual(none);
    expect(findWorkflows({ userDataDir: root, project: { root, trusted: true } })).toEqual(none);
    expect(findWorkflows({ project: { root, trusted: false } })).toEqual(none);
  });
});
