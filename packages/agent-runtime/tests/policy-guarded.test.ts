// Which commands ask first, where Windows' access rules hold them (`docs/命令护栏.md`) and everywhere else.
import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { type CommandGuard, execProjectCommand } from "../src/exec.js";
import { PolicyEngine, type SideEffectCategory } from "../src/policy.js";

const EDA = "native_eda_write";
const FILE = "destructive_file_op";
const NET = "external_network_upload";
const PAY = "account_order_payment";
type Asks = SideEffectCategory | null;

/** command, guarded on Windows, everywhere else (recorded from the rules before the two were told apart). */
const COMMANDS: [string, Asks, Asks][] = [
  // Ordinary files.
  ["python calc.py > out.txt", null, FILE],
  ["echo x > notes.txt", null, FILE],
  ["del tmp.txt", null, FILE],
  ["del /q tmp\\*.log", null, FILE],
  ["rm -f tmp.txt", null, FILE],
  ["Remove-Item -Force tmp.txt", null, FILE],
  ['powershell -Command "Remove-Item tmp.txt -ErrorAction SilentlyContinue"', null, FILE],
  ['powershell -Command "Set-Content notes.txt hi"', null, FILE],
  [`node -e "require('fs').writeFileSync('a.txt','x')"`, null, FILE],
  [`node -e "require('fs').mkdirSync('out',{recursive:true})"`, null, null],
  ["python -c \"import os; os.remove('tmp.txt')\"", null, FILE],
  ["python check.py hardware\\board.kicad_pcb > report.txt", null, FILE],
  ["python check.py board.kicad_pcb > report.txt & del report.txt", null, FILE],
  ["del tmp.txt 2>nul", null, FILE],
  ["type hardware\\board.eprj3", null, null],
  ["copy board.epro backup\\", null, null],
  ["docker run --rm -it image", null, null],
  ["pip install -r requirements.txt", null, null],
  ["python calc.py --package SC 70 --finish Ni 5um", null, null],

  // A whole folder may have the project in it.
  ["rm -r build", EDA, FILE],
  ["rm -rf hardware", EDA, FILE],
  ["rm -fr hardware", EDA, FILE],
  ["rm hardware -rf", EDA, FILE],
  ["rmdir /s /q hardware", EDA, FILE],
  ["rd /s/q hardware", EDA, null],
  ["if exist hardware rd /q /s hardware", EDA, null],
  ["Remove-Item -Recurse -Force hardware", EDA, FILE],
  ["ri -r hardware", EDA, FILE],
  ["Remove-Item hardware -rec", EDA, FILE],
  ['powershell -Command "Remove-Item -Recurse hardware"', EDA, FILE],
  ['powershell -Command "Get-ChildItem hardware -Recurse | Remove-Item -Force"', EDA, FILE],
  ['bash -c "rm -rf hardware"', EDA, null],
  ["python -c \"import shutil; shutil.rmtree('hardware')\"", EDA, FILE],
  [`node -e "require('fs').rmSync('hardware',{recursive:true,force:true})"`, EDA, FILE],
  [`node -e "fs.promises.rm('hardware', { recursive: true })"`, EDA, null],
  ["npx rimraf hardware", EDA, null],
  ["del /s /q *.txt", EDA, FILE],
  ["del *.*", EDA, FILE],
  ["del /q hardware\\*", EDA, FILE],
  ["rm *", EDA, FILE],
  ["del /q hardware", EDA, FILE],
  ["Format-Volume -DriveLetter E", EDA, FILE],

  // Git putting back or removing what was never committed.
  ["git reset --hard", EDA, FILE],
  ["git reset --hard HEAD~1", EDA, FILE],
  ["git -C hardware reset --hard", EDA, null],
  ['powershell -Command "git reset --hard"', EDA, null],
  [`python -c "import subprocess; subprocess.run(['git','reset','--hard'])"`, EDA, null],
  ["git clean -f", EDA, FILE],
  ["git clean -fdx", EDA, null],
  ["git clean -xdf", EDA, FILE],
  ["git clean -d -f", EDA, null],
  ["git clean --force -d", EDA, null],
  ["git checkout -- .", EDA, null],
  ["git checkout .", EDA, null],
  ["git checkout HEAD -- hardware", EDA, null],
  ["git checkout HEAD hardware", EDA, null],
  ["git checkout -f main", EDA, null],
  ["git switch --discard-changes main", EDA, null],
  ["git restore .", EDA, null],
  ["git restore hardware", EDA, null],
  ["git restore --staged --worktree .", EDA, null],
  ["git stash", EDA, null],
  ["if exist .git (git stash)", EDA, null],
  ["git stash -u", EDA, null],
  ["git stash drop", EDA, null],
  // Git itself refuses these when they would lose uncommitted work.
  ["git clean -n", null, null],
  ["git restore --staged .", null, null],
  ["git stash list", null, null],
  ["git stash pop", null, null],
  ["git checkout main", null, null],
  ["git checkout main 2>&1", null, null],
  ["git checkout -b fix origin/main", null, null],
  ["git switch main", null, null],
  ['git commit -m "restore the stash, clean up -f"', null, null],

  // A project file by name.
  ["del board.epro", EDA, EDA],
  ["echo x > board.kicad_pcb", EDA, EDA],
  ["lceda-pro invoke --edit board.eprj3", EDA, EDA],
  ["del sch\\Schematic1\\p1.esch2", EDA, FILE],
  ["echo x > pcb\\pcb1.epcb2", EDA, FILE],
  ["move new.epro board.epro", EDA, null],
  ["mv board.kicad_pcb old.txt", EDA, null],
  ["ren board.eprj3 old.eprj3", EDA, null],
  ["copy new.epro board.epro", EDA, null],
  ["copy /y new.kicad_sch board.kicad_sch", EDA, null],
  ['powershell -Command "Copy-Item new.epro board.epro -Force"', EDA, null],
  ['powershell -Command "Move-Item board.epro x"', EDA, null],
  ["python -c \"import shutil; shutil.copy('a.epro','board.epro')\"", EDA, null],
  ["python -c \"import os; os.replace('a.epro','board.epro')\"", EDA, null],
  ['powershell -Command "Set-Content board.eprj3 x"', EDA, FILE],
  ['powershell -Command "ri board.epro"', EDA, null],
  ["python -c \"from pathlib import Path; Path('board.epro').unlink()\"", EDA, FILE],
  ["powershell -Command \"$p = 'board.epro'; Remove-Item $p\"", EDA, FILE],

  // Sending out and paying ask everywhere, whatever else the command does.
  ["curl https://example.com", NET, NET],
  ["rm -rf out && git push", NET, NET],
  ["gh login", PAY, PAY],
  ["jlcpcb-order checkout --pay", PAY, PAY],
];

describe("which commands ask first", () => {
  let dir: string;
  beforeAll(() => {
    dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-asks-"));
  });
  afterAll(() => rmSync(dir, { recursive: true, force: true }));
  afterEach(() => vi.unstubAllGlobals());

  /** What the person is asked, through the real entry point. A folder outside the project stops the rest. */
  async function asked(
    command: string,
    platform: string,
    guard: CommandGuard | "none" | undefined,
  ): Promise<Asks> {
    vi.stubGlobal("process", Object.create(process, { platform: { value: platform } }));
    const cards: SideEffectCategory[] = [];
    const policy = new PolicyEngine({
      approvalHandler: async (card) => {
        cards.push(card.category);
        return { approved: false };
      },
    });
    const result = await execProjectCommand(policy, { projectRoot: dir, cwd: "..", command, guard });
    expect(result.executed).toBe(false);
    return cards[0] ?? null;
  }

  const guard: CommandGuard = { hostBin: "nexteda-host" };
  const elsewhere = Object.fromEntries(COMMANDS.map(([command, , asks]) => [command, asks]));
  it.each([
    // The desktop hands over a guard on every system; only Windows has the protection behind it.
    ["Windows, guarded", "win32", guard, Object.fromEntries(COMMANDS.map(([c, asks]) => [c, asks]))],
    ["Windows, guard turned off", "win32", "none" as const, elsewhere],
    ["Windows, no guard given", "win32", undefined, elsewhere],
    ["macOS", "darwin", guard, elsewhere],
    ["Linux", "linux", guard, elsewhere],
  ])("%s", async (_name, platform, given, expected) => {
    const got: Record<string, Asks> = {};
    for (const [command] of COMMANDS) got[command] = await asked(command, platform, given);
    expect(got).toEqual(expected);
  });

  it("runs nothing in a read-only project, guarded or not", () => {
    const readonly = new PolicyEngine({ untrustedReadonlyMode: true });
    expect(readonly.evaluateCommand("echo x > notes.txt", true)).toMatchObject({ allowed: false });
    expect(readonly.evaluateCommand("echo x > notes.txt", true).requiresApproval).toBeUndefined();
  });

  it("stays fast on long commands that almost match", () => {
    const policy = new PolicyEngine();
    const start = performance.now();
    const parts = [
      "rm ",
      "del a ",
      "git ",
      "git clean ",
      "copy ",
      '"',
      "' ",
      " -f",
      "checkout a ",
      "move.",
      " ",
    ];
    for (const text of [...parts.map((part) => part.repeat(20_000)), `git clean -${"f".repeat(200_000)}!`]) {
      policy.classifyCommand(`x ${text}!`, true);
      policy.classifyCommand(`x board.epro ${text}!`, true);
    }
    expect(performance.now() - start).toBeLessThan(2_000);
  });
});
