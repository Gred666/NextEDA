// Commands through the real host's `guard-exec`. Skipped where there is no built host; CI's
// testcases job builds it and runs this file.
import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { type CommandGuard, execProjectCommand } from "../src/exec.js";
import { PolicyEngine, type SideEffectCategory } from "../src/policy.js";

const repo = fileURLToPath(new URL("../../..", import.meta.url));
const hostBin = process.env.NEXTEDA_HOST_BIN ?? path.join(repo, "target", "debug", "nexteda-host.exe");

describe.runIf(process.platform === "win32" && existsSync(hostBin))(
  "guarded commands",
  { timeout: 30_000 },
  () => {
    let root: string;
    let project: string;
    let guard: CommandGuard;
    const saved = { data: process.env.NEXTEDA_DATA_DIR, key: process.env.ANTHROPIC_API_KEY };
    // The person said yes to everything: what stops a command here is the guard, not the question.
    const policy = new PolicyEngine({ approvalHandler: async () => ({ approved: true }) });
    const run = (command: string, extra: { timeoutMs?: number; signal?: AbortSignal } = {}) =>
      execProjectCommand(policy, { projectRoot: project, command, guard, ...extra });

    beforeAll(() => {
      root = mkdtempSync(path.join(os.tmpdir(), "nexteda guard 测试-"));
      project = path.join(root, "项目");
      mkdirSync(path.join(project, ".nexteda"), { recursive: true });
      mkdirSync(path.join(root, "settings"));
      writeFileSync(path.join(project, ".nexteda", "evidence.jsonl"), "line1\n");
      writeFileSync(path.join(root, "settings", "keys.json"), "SECRET");
      process.env.NEXTEDA_DATA_DIR = path.join(root, "data");
      process.env.ANTHROPIC_API_KEY = "test-value-not-a-key";
      guard = { hostBin, privateDirs: [path.join(root, "settings")], hiddenEnv: ["ANTHROPIC_API_KEY"] };
    });
    afterAll(() => {
      process.env.NEXTEDA_DATA_DIR = saved.data;
      if (saved.data === undefined) delete process.env.NEXTEDA_DATA_DIR;
      process.env.ANTHROPIC_API_KEY = saved.key;
      if (saved.key === undefined) delete process.env.ANTHROPIC_API_KEY;
      rmSync(root, { recursive: true, force: true });
    });

    it("passes the text to the shell as written and returns output and exit code", async () => {
      const ok = await run('echo "a b" & node -p "\'电阻 µF 100%\'.length > 0"');
      expect(ok).toMatchObject({ executed: true, exitCode: 0 });
      expect(ok.stdout).toContain('"a b"');
      expect(ok.stdout).toContain("true");
      expect((await run("exit /b 3")).exitCode).toBe(3);
    });

    it("keeps the records, private folders and injected keys out of reach", async () => {
      await run("echo forged>>.nexteda\\evidence.jsonl");
      expect(readFileSync(path.join(project, ".nexteda", "evidence.jsonl"), "utf8")).toBe("line1\n");
      const read = await run('type "..\\settings\\keys.json" & set ANTHROPIC');
      expect(read.stdout + read.stderr).not.toContain("SECRET");
      expect(read.stdout).not.toContain("test-value-not-a-key");
    });

    it("keeps role files out of reach, one moved in by hand included (#546)", async () => {
      const mine = path.join(root, "data", "agents");
      const projects = path.join(project, ".nexteda", "agents");
      for (const dir of [mine, projects]) {
        mkdirSync(dir, { recursive: true });
        writeFileSync(path.join(dir, "own.md"), "own");
        // A moved file keeps the access rules of the folder it came from.
        writeFileSync(path.join(project, "moved.md"), "moved");
        renameSync(path.join(project, "moved.md"), path.join(dir, "moved.md"));
        for (const name of ["own.md", "moved.md", "new.md"]) {
          const result = await run(`echo forged>>"${path.join(dir, name)}"`);
          expect(result.executed, name).toBe(true);
          expect(result.exitCode, name).not.toBe(0);
        }
        expect(readdirSync(dir).sort()).toEqual(["moved.md", "own.md"]);
        expect(readFileSync(path.join(dir, "own.md"), "utf8")).toBe("own");
        expect(readFileSync(path.join(dir, "moved.md"), "utf8")).toBe("moved");
      }
    });

    it("changes ordinary files without asking, and asks before anything that may take the project", async () => {
      const board = path.join(project, "hardware", "board.eprj3");
      const git = (...args: string[]) => execFileSync("git", args, { cwd: project, stdio: "pipe" });
      mkdirSync(path.dirname(board));
      writeFileSync(board, "committed");
      git("init", "-q");
      git("add", "hardware");
      git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "board");
      writeFileSync(board, "edited by hand");
      writeFileSync(path.join(project, "hardware", "new.txt"), "never committed");

      const asked: SideEffectCategory[] = [];
      const refuse = new PolicyEngine({
        approvalHandler: async (card) => {
          asked.push(card.category);
          return { approved: false };
        },
      });
      const attempt = (command: string) =>
        execProjectCommand(refuse, { projectRoot: project, command, guard });

      const wrote = await attempt("echo console.log(6*7)>calc.cjs& node calc.cjs>out.txt");
      expect(wrote).toMatchObject({ executed: true, exitCode: 0 });
      expect(readFileSync(path.join(project, "out.txt"), "utf8").trim()).toBe("42");
      expect(await attempt("del calc.cjs out.txt")).toMatchObject({ executed: true, exitCode: 0 });
      expect(readdirSync(project).filter((name) => name.endsWith(".cjs") || name === "out.txt")).toEqual([]);
      expect(asked).toEqual([]);

      const risky = [
        "rm -rf hardware",
        "rmdir /s /q hardware",
        "del /q hardware 2>nul",
        "echo it's & rd /s /q hardware & echo it's",
        "robocopy missing hardware /MIR",
        'powershell -Command "Remove-Item -Recurse -Force hardware"',
        "git reset --hard",
        "git clean -fdx",
        "git checkout -- .",
        "move hardware\\board.eprj3 old.txt",
      ];
      for (const command of risky) {
        expect(await attempt(command), command).toMatchObject({
          executed: false,
          blockedCategory: "native_eda_write",
        });
      }
      expect(asked).toHaveLength(risky.length);
      expect(readFileSync(board, "utf8")).toBe("edited by hand");
      expect(existsSync(path.join(project, "hardware", "new.txt"))).toBe(true);
    });

    it("kills the whole tree on timeout and on cancel", async () => {
      for (const how of ["timeout", "cancel"] as const) {
        const mark = path.join(root, `${how}.txt`);
        // A child of the shell that would leave a mark if it outlived the command.
        const late = path.join(project, "late.cjs");
        writeFileSync(late, "setTimeout(() => require('fs').writeFileSync(process.argv[2], 'late'), 2500)");
        const command = `node late.cjs "${mark}"`;
        const controller = new AbortController();
        if (how === "cancel") setTimeout(() => controller.abort(), 700);
        const result = await run(
          command,
          how === "cancel" ? { signal: controller.signal } : { timeoutMs: 700 },
        );
        expect(how === "cancel" ? result.aborted : result.timedOut).toBe(true);
        await new Promise((resolve) => setTimeout(resolve, 3000));
        expect(existsSync(mark)).toBe(false);
      }
    });

    it("runs nothing when the protection cannot start", async () => {
      const missing = await execProjectCommand(new PolicyEngine(), {
        projectRoot: project,
        command: "echo ran",
      });
      expect(missing.executed).toBe(false);
      const gone = await execProjectCommand(new PolicyEngine(), {
        projectRoot: project,
        command: "echo ran",
        guard: { hostBin: path.join(root, "no-host.exe") },
      });
      expect(gone).toMatchObject({ executed: false, stdout: "" });
      expect(gone.blockedReason).toBeTruthy();
      const refused = await execProjectCommand(new PolicyEngine(), {
        projectRoot: project,
        command: "echo ran",
        guard: { hostBin, privateDirs: [root] },
      });
      expect(refused.executed).toBe(false);
      expect(refused.blockedReason).toContain("nexteda-guard:");
      expect(refused.stdout).toBe("");
    });

    it("says what to use when Windows' own TLS cannot work", async () => {
      const failed = await run("echo schannel: SEC_E_NO_CREDENTIALS 1>&2 & exit /b 35");
      expect(failed.stderr).toContain("改用 python、gh 或 git");
      const other = await run("echo some other failure 1>&2 & exit /b 1");
      expect(other.stderr).not.toContain("改用");
    });
  },
);
