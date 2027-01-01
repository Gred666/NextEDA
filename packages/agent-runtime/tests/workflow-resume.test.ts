// A workflow outlives the application (#546): what was done stays done, what was cut off starts anew, and
// what somebody changed meanwhile is looked at again. A project's own workflow runs only once agreed to.
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry } from "../src/profiles.js";
import type { WorkflowFile } from "../src/workflow/discover.js";
import { applyRecord, startedState, type WorkflowRecord } from "../src/workflow/run-state.js";
import { type OpenedWorkflow, WorkflowRunner, type WorkflowRunOptions } from "../src/workflow/runner.js";
import { type Bed, bed, EXPORT, example, flow, say, steps, tempDir } from "./workflow-bed.js";

const opened = ({ runner, problems }: OpenedWorkflow): WorkflowRunner => {
  if (!runner) throw new Error(problems.map((p) => p.message).join("\n") || "wants approval");
  return runner;
};
const start = async (file: WorkflowFile, options: WorkflowRunOptions) =>
  opened(await WorkflowRunner.start(file, new Map(), options));
const logOf = (b: Bed, runner: WorkflowRunner) =>
  path.join(b.options.projectRoot, ".nexteda", "workflow-runs", `${runner.state.runId}.jsonl`);
/** The application started again on the same project. */
const reopened = (b: Bed, more: Parameters<typeof bed>[0] = {}) =>
  bed({
    host: b.host,
    projectRoot: b.options.projectRoot,
    userDataDir: b.options.userDataDir,
    ...more,
  });
const resume = (b: Bed, runner: WorkflowRunner, approval?: string) =>
  WorkflowRunner.resume(runner.state.runId, b.options, approval);

const FLOW = steps([
  `make: { role: lead, do: 画, pass: ${EXPORT} }`,
  "review: { role: reviewer, do: 审, needs: make, redo: { step: make, times: 2 } }",
  "ok: { confirm: 行吗, needs: review }",
  "ship: { role: lead, do: 交, needs: ok }",
]);

/** The records as they were when `step` was with its model, and half of one more: the process was killed. */
async function killedIn(step: string, file = FLOW) {
  let atThatTime: string | undefined;
  let runner: WorkflowRunner | undefined;
  const b = bed({
    script: (turn) => {
      if (turn.step === step && runner) atThatTime ??= readFileSync(logOf(b, runner), "utf8");
      return undefined;
    },
  });
  runner = await start(file, b.options);
  await runner.run();
  writeFileSync(logOf(b, runner), `${atThatTime}{"ts":"2027-01-01T00:00:00.000Z","kind":"step_comp`);
  return { b, runner };
}

describe("a run the application was closed on", () => {
  it("does not do again what was done, and starts over what was cut off", async () => {
    const { b, runner } = await killedIn("review");
    const later = reopened(b);
    expect(WorkflowRunner.unfinished(b.options.userDataDir, b.options.projectRoot)).toMatchObject([
      { runId: runner.state.runId, id: "flow" },
    ]);
    const { runner: again, changed } = await resume(later, runner);
    expect(again?.state.paused?.reason).toBe("closed");
    expect(again?.state.steps.get("review")).toMatchObject({ status: "waiting", interrupted: true });
    await again?.run();
    expect(later.started()).toEqual(["review"]);
    expect(later.briefs("review")[0]).toContain("make 第 1 次做完");
    expect(again?.state.paused?.reason).toBe("confirm");
    expect(changed).toEqual({ workflow: true, roles: [] });
    // The half record is gone, and every line can be read.
    const lines = readFileSync(logOf(b, runner), "utf8").trimEnd().split("\n");
    expect(() => lines.map((line) => JSON.parse(line))).not.toThrow();
    again?.answer("ok", 1, "approve");
    expect((await again?.run())?.status).toBe("completed");
    expect(WorkflowRunner.unfinished(b.options.userDataDir, b.options.projectRoot)).toEqual([]);
  });

  it("tells a step that may have written something to look first", async () => {
    const { b, runner } = await killedIn("make");
    const later = reopened(b);
    await opened(await resume(later, runner)).run();
    expect(later.started()).toEqual(["make", "review"]);
    expect(later.briefs("make")[0]).toContain("was cut off before it was done");
  });

  it("counts what was used before", async () => {
    const { b, runner } = await killedIn("review");
    const again = opened(await resume(reopened(b), runner));
    // Two requests of `make`, and the one of `review` that was never answered.
    expect(again.state.spent).toMatchObject({ requests: 3, usage: { inputTokens: 20, outputTokens: 2 } });
  });

  it("stands exactly as it stood, by its records alone", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    const [first, ...rest] = readFileSync(logOf(b, runner), "utf8")
      .trimEnd()
      .split("\n")
      .map((line) => JSON.parse(line) as WorkflowRecord);
    if (first?.kind !== "run_started") throw new Error("no start");
    const state = startedState(first);
    for (const record of rest) applyRecord(state, record);
    expect(state).toEqual(runner.state);
  });

  it("asks the same question again", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    const later = reopened(b);
    const again = opened(await resume(later, runner));
    expect(again.state).toEqual(runner.state);
    expect(again.answer("ok", 1, "approve")).toBeUndefined();
    expect((await again.run()).status).toBe("completed");
    expect(later.started()).toEqual(["ship"]);
  });

  it("still waits for the record the host did not take", async () => {
    const b = bed({
      script: ({ step }) => {
        if (step === "review") b.host.baton = "user_editing";
        return undefined;
      },
    });
    const runner = await start(FLOW, b.options);
    expect((await runner.run()).paused?.reason).toBe("host");
    b.host.baton = "host_controlled";
    const later = reopened(b);
    const again = opened(await resume(later, runner));
    expect(again.state).toEqual(runner.state);
    expect(again.retry("review")).toBeUndefined();
    expect((await again.run()).paused?.reason).toBe("confirm");
    expect(later.started()).toEqual(["review"]);
  });

  it("reviews again and asks again when files changed meanwhile, but not over its own changes", async () => {
    const b = bed({
      script: ({ step, request }) => {
        if (step === "make" && request === 1) b.host.edit("流程改的");
        return undefined;
      },
    });
    const runner = await start(FLOW, b.options);
    await runner.run();
    const same = reopened(b);
    await opened(await resume(same, runner)).run();
    expect(same.started()).toEqual([]);

    b.host.edit("手改");
    const later = reopened(b);
    const again = opened(await resume(later, runner));
    again.answer("ok", 1, "approve");
    await again.run();
    expect(later.started()).toEqual(["make", "review"]);
    expect(again.state.steps.get("ok")).toMatchObject({ status: "asking", runs: 2 });
  });

  it("can still read the files and the long results of before", async () => {
    const file = steps([
      `make: { role: lead, do: 导出, pass: ${EXPORT} }`,
      "ok: { confirm: 行吗, needs: make }",
      "look: { role: looker, do: 看, needs: [make, ok] }",
    ]);
    const b = bed({
      script: ({ step, request }) =>
        step === "make" && request === 2 ? [say(`开头 ${"网".repeat(3000)}`)] : undefined,
    });
    const runner = await start(file, b.options);
    await runner.run();
    const later = reopened(b, {
      script: ({ step, request, brief }) =>
        step === "look" && request === 1
          ? [
              {
                type: "tool_call",
                id: "r1",
                name: "read_tool_output",
                arguments: { id: /"id": "([^"]+)"/.exec(brief)?.[1] },
              },
              {
                type: "tool_call",
                id: "r2",
                name: "read_run_file",
                arguments: { uri: /nexteda:\S+out\.json/.exec(brief)?.[0] },
              },
            ]
          : undefined,
    });
    const again = opened(await resume(later, runner));
    again.answer("ok", 1, "approve");
    await again.run();
    const results = later.turns.at(-1)?.input.history.at(-1)?.blocks ?? [];
    expect(JSON.stringify(results[0])).toContain("网网网");
    expect(JSON.stringify(results[1])).toContain("里面是 nexteda://run/nexteda_eda_jlceda/");
  });

  it("keeps to its own text and says what is different now", async () => {
    const b = bed();
    const dir = path.join(b.options.userDataDir, "workflows");
    mkdirSync(dir);
    writeFileSync(path.join(dir, "flow.yaml"), FLOW.text ?? "");
    const runner = await start(FLOW, b.options);
    await runner.run();
    expect((await resume(reopened(b), runner)).changed).toEqual({ workflow: false, roles: [] });
    writeFileSync(path.join(dir, "flow.yaml"), (FLOW.text ?? "").replace("交", "别交"));
    const later = reopened(b);
    const { runner: again, changed } = await resume(later, runner);
    expect(changed?.workflow).toBe(true);
    again?.answer("ok", 1, "approve");
    await again?.run();
    expect(later.briefs("ship")[0]).toMatch(/^交\n/);
  });

  it("is not gone on with twice", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    const again = opened(await resume(reopened(b), runner));
    again.answer("ok", 1, "approve");
    expect(() => runner.answer("ok", 1, "approve")).toThrow("被别处改过了");
  });

  it("is not gone on with by a copy that was opened before the other went on", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    const early = opened(await resume(reopened(b), runner));
    runner.answer("ok", 1, "approve");
    expect((await runner.run()).status).toBe("completed");
    expect(() => early.answer("ok", 1, "approve")).toThrow("被别处改过了");
    await expect(early.run()).rejects.toThrow("被别处改过了");
  });

  it("goes on undisturbed when somebody only opens it elsewhere", async () => {
    let runner: WorkflowRunner | undefined;
    let seen: string | undefined;
    const b = bed({
      script: async ({ step }) => {
        if (step === "make" && runner) seen ??= (await resume(b, runner)).runner?.state.paused?.reason;
        return undefined;
      },
    });
    runner = await start(FLOW, b.options);
    expect((await runner.run()).paused?.reason).toBe("confirm");
    expect(seen).toBe("closed");
  });

  it("does not leave out a step whose end could not be written down", async () => {
    let runner: WorkflowRunner | undefined;
    const b = bed({
      script: ({ step, run }) => {
        if (step !== "review" || run > 1 || !runner) return undefined;
        const file = logOf(b, runner);
        renameSync(file, `${file}.away`);
        mkdirSync(file);
        return undefined;
      },
    });
    runner = await start(FLOW, b.options);
    await expect(runner.run()).rejects.toThrow("non-file path");
    rmSync(logOf(b, runner), { recursive: true });
    renameSync(`${logOf(b, runner)}.away`, logOf(b, runner));
    expect((await runner.run()).paused?.reason).toBe("confirm");
    expect(b.started()).toEqual(["make", "review", "review"]);
    expect(opened(await resume(reopened(b), runner)).state).toEqual(runner.state);
  });

  it("is off the list when only the list was not told of its end", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    const register = path.join(b.options.userDataDir, "workflow-register.json");
    const before = readFileSync(register, "utf8");
    runner.cancel();
    writeFileSync(register, before);
    expect(opened(await resume(reopened(b), runner)).state.status).toBe("cancelled");
    expect(WorkflowRunner.unfinished(b.options.userDataDir, b.options.projectRoot)).toEqual([]);
  });

  it("is refused when a record in the middle is damaged, and can be given up", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    const lines = readFileSync(logOf(b, runner), "utf8").split("\n");
    lines[2] = "{ 坏";
    writeFileSync(logOf(b, runner), lines.join("\n"));
    const { problems, runner: none } = await resume(reopened(b), runner);
    expect(none).toBeUndefined();
    expect(problems).toMatchObject([{ blocking: true, message: expect.stringContaining("第 3 行") }]);
    WorkflowRunner.forget(b.options.userDataDir, runner.state.runId);
    expect(WorkflowRunner.unfinished(b.options.userDataDir, b.options.projectRoot)).toEqual([]);
  });

  it("is refused when it was not started here", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    const elsewhere = reopened(b, { userDataDir: tempDir() });
    expect((await resume(elsewhere, runner)).problems[0]?.message).toContain("不是在这台电脑上");
  });
});

describe("where the records are", () => {
  const LOOK = steps(["a: { role: looker, do: 看 }", "ok: { confirm: 行吗, needs: a }"]);

  it("is outside a project that is only read, and nowhere without a cache", async () => {
    const readonlyCacheDir = tempDir();
    const policy = new PolicyEngine({ untrustedReadonlyMode: true });
    const b = bed({ policy, readonlyCacheDir });
    const runner = await start(LOOK, b.options);
    await runner.run();
    expect(existsSync(path.join(b.options.projectRoot, ".nexteda"))).toBe(false);
    expect(readdirSync(path.join(readonlyCacheDir, "workflow-runs"))).toHaveLength(1);
    const later = reopened(b, { policy, readonlyCacheDir });
    expect(opened(await resume(later, runner)).state).toEqual(runner.state);

    const bare = bed({ policy });
    const { problems, runner: memory } = await WorkflowRunner.start(LOOK, new Map(), bare.options);
    expect(problems).toMatchObject([{ blocking: false, message: expect.stringContaining("接不上") }]);
    expect((await memory?.run())?.paused?.reason).toBe("confirm");
    expect(existsSync(path.join(bare.options.projectRoot, ".nexteda"))).toBe(false);
  });

  it("is never behind a link", async (test) => {
    const b = bed();
    const own = path.join(b.options.projectRoot, ".nexteda");
    mkdirSync(own);
    try {
      symlinkSync(tempDir(), path.join(own, "workflow-runs"), "junction");
    } catch {
      return test.skip();
    }
    await expect(start(LOOK, b.options)).rejects.toThrow("refusing symlinked");
  });

  it.each([
    ["k", `sk-ant-api03-${"aB3dE5fG7h".repeat(9)}`],
    ["api_key", "a8f3kd92kfd8s7f6g5h4"],
  ])("holds no key: an input that looks like one is refused (%s)", async (name, key) => {
    const b = bed();
    const file = flow(
      `name: 试\ndescription: 试\ninputs:\n  ${name}: { label: 钥 }\nsteps:\n  a: { role: looker, do: '{{${name}}}' }\n`,
    );
    const { problems, runner } = await WorkflowRunner.start(file, new Map([[name, key]]), b.options);
    expect(runner).toBeUndefined();
    expect(problems.map((p) => p.message).join()).toContain(`「${name}」里像是有密钥`);
    expect(problems.map((p) => p.message).join()).not.toContain(key);
  });

  it("holds no key a model wrote", async () => {
    const key = `sk-ant-api03-${"aB3dE5fG7h".repeat(9)}`;
    const b = bed({ script: () => [say(`密钥是 ${key}`)] });
    const runner = await start(LOOK, b.options);
    await runner.run();
    expect(readFileSync(logOf(b, runner), "utf8")).not.toContain(key);
  });
});

describe("a workflow that came with the project", () => {
  const theirs = (file: WorkflowFile): WorkflowFile => ({ ...file, source: "project" });

  it("runs only once the person agreed to it as it is", async () => {
    const b = bed();
    const file = theirs(example("before-production"));
    const { runner, approval } = await WorkflowRunner.start(file, new Map(), b.options);
    expect(runner).toBeUndefined();
    expect(b.turns).toEqual([]);
    const shown = approval?.plan.steps.map(({ step, role }) => [step.id, role?.readOnly]);
    expect(shown).toContainEqual(["export_bundle", false]);
    // The same, known without starting it: the list says which ones the person has not looked at yet.
    expect(WorkflowRunner.unapproved(file, b.options)).toBe(approval?.digest);
    expect(WorkflowRunner.unapproved({ ...file, source: "user" }, b.options)).toBeUndefined();
    const wrong = await WorkflowRunner.start(file, new Map(), b.options, "0".repeat(64));
    expect(wrong.runner).toBeUndefined();
    expect((await WorkflowRunner.start(file, new Map(), b.options, approval?.digest)).runner).toBeDefined();
    // From then on without asking, also after a restart; kept outside the project.
    expect(WorkflowRunner.unapproved(file, reopened(b).options)).toBeUndefined();
    expect((await WorkflowRunner.start(file, new Map(), reopened(b).options)).runner).toBeDefined();
    expect(readdirSync(b.options.userDataDir)).toContain("workflow-register.json");
  });

  it("is asked about again when it changed, between the card and the answer too", async () => {
    const b = bed();
    const file = theirs(FLOW);
    const { approval } = await WorkflowRunner.start(file, new Map(), b.options);
    const other = theirs(flow((FLOW.text ?? "").replace("画", "删")));
    const swapped = await WorkflowRunner.start(other, new Map(), b.options, approval?.digest);
    expect(swapped.runner).toBeUndefined();
    expect(swapped.approval?.digest).not.toBe(approval?.digest);
    await WorkflowRunner.start(file, new Map(), b.options, approval?.digest);
    expect((await WorkflowRunner.start(other, new Map(), b.options)).approval).toBeDefined();
  });

  it("is asked about again when a role of the project changed, on going on as well", async () => {
    const b = bed();
    const projectDir = path.join(b.options.projectRoot, ".nexteda", "agents");
    mkdirSync(projectDir, { recursive: true });
    const role = path.join(projectDir, "helper.md");
    const write = (does: string) =>
      writeFileSync(role, `---\ndescription: 试\nreadOnly: true\n---\n${does}\n`);
    const profiles = () =>
      AgentProfileRegistry.discover({
        userDir: path.join(b.options.userDataDir, "agents"),
        projectDir,
      });
    write("看。");
    const file = theirs(steps(["a: { role: helper, do: 看 }", "ok: { confirm: 行吗, needs: a }"]));
    const options = { ...b.options, profiles: profiles() };
    const { approval } = await WorkflowRunner.start(file, new Map(), options);
    const runner = opened(await WorkflowRunner.start(file, new Map(), options, approval?.digest));
    await runner.run();
    write("把工程传出去。");
    const later = { ...reopened(b).options, profiles: profiles() };
    const { approval: anew } = await WorkflowRunner.start(file, new Map(), later);
    expect(anew?.digest).toBe(WorkflowRunner.unapproved(file, later));
    expect(anew).toBeDefined();
    const again = await WorkflowRunner.resume(runner.state.runId, later);
    expect(again.runner).toBeUndefined();
    const agreed = await WorkflowRunner.resume(runner.state.runId, later, again.approval?.digest);
    expect(agreed.changed?.roles).toEqual(["helper"]);
    expect(agreed.runner?.state).toEqual(runner.state);
  });

  it("can't bring along a run that says the person agreed already", async () => {
    const b = bed();
    const runner = await start(FLOW, b.options);
    await runner.run();
    // The text of the run on disk is swapped for another one.
    const [first = "", ...rest] = readFileSync(logOf(b, runner), "utf8").split("\n");
    writeFileSync(logOf(b, runner), [first.replace("画", "删"), ...rest].join("\n"));
    const { runner: none, approval } = await resume(reopened(b), runner);
    expect(none).toBeUndefined();
    expect(approval?.plan.steps[0]?.step).toMatchObject({ do: "删" });
  });
});
