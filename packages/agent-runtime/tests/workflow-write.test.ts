// Saving a workflow back into its file (#546): the person's comments, spacing and order are theirs, so a
// change shows up in the lines it is about and nowhere else.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  parseWorkflow,
  type Workflow,
  type WorkflowInput,
  type WorkflowLimits,
  type WorkflowRoleStep,
  type WorkflowStep,
} from "../src/workflow/format.js";
import { writeWorkflow } from "../src/workflow/write.js";

const EXAMPLES = ["schematic-cross-review", "part-selection", "before-production"];
const example = (name: string) =>
  readFileSync(new URL(`./fixtures/workflows/${name}.yaml`, import.meta.url), "utf8");

const FILE = `# 电源板用的流程，改之前先问小王
name: 电源复核   # 名字别改

description: 画完电源就跑一遍
inputs:
  # 只认工程文件
  board: { label: 工程文件, default: main.eprj3 }   # 可换
limits:
  steps: 80        # 够用了

# ---- 先画 ----
steps:
  draw:   # 画图
    role: lead
    do: >
      先画 {{board}} 的电源，
      电感留 30% 余量 # 这不是注释

      再画接口。

  # ---- 再查 ----
  check:
    role: reviewer   # 换人看
    needs:
      - draw   # 等画完
    do: "查纹波: 不超过 50mV"
    # 下次加上热仿真

  sign:
    confirm: 可以冻结吗？
    needs: check
# 完
`;

interface Draft {
  name: string;
  inputs: WorkflowInput[];
  limits: WorkflowLimits;
  steps: Array<Omit<WorkflowRoleStep, "kind"> | WorkflowStep>;
}
type AnyStep = Partial<Omit<WorkflowRoleStep, "kind">> & { confirm?: string };
type Change = (workflow: Draft, step: (id: string) => AnyStep) => void;

/** The file after a change made to what was read from it. */
function save(text: string, change: Change): string {
  const workflow = structuredClone(parseWorkflow(text).workflow) as Workflow;
  change(workflow, (id) => workflow.steps.find((s) => s.id === id) as AnyStep);
  return writeWorkflow(text, workflow);
}
/** The file with some of its text replaced: what an edit must give, to the byte. */
function edited(...changes: Array<[from: string, to: string]>): string {
  return changes.reduce((text, [from, to]) => {
    expect(text.split(from)).toHaveLength(2);
    return text.replace(from, () => to);
  }, FILE);
}
const role = (id: string, needs: string[] = []): WorkflowRoleStep => ({
  id,
  kind: "role",
  role: "lead",
  do: "做事",
  needs,
});

describe("saving a workflow", () => {
  it("leaves a file that says the same byte for byte, however it is laid out", () => {
    for (const text of [FILE, ...EXAMPLES.map(example)]) {
      const forms = [
        text,
        text.replaceAll("\n", "\r\n"),
        `\ufeff${text}`,
        text.replace(/^ +/gm, (spaces) => spaces.repeat(2)),
        text.trimEnd(),
      ];
      for (const form of forms) expect(save(form, () => {})).toBe(form);
    }
  });

  const edits: Record<string, [change: Change, file: () => string]> = {
    "a value, and keeps the comment beside it": [
      (w) => {
        w.name = "电源: 复核 #2";
        w.limits.steps = 120;
        if (w.inputs[0]) w.inputs[0].default = "b.eprj3";
      },
      () =>
        edited(
          ["name: 电源复核 ", 'name: "电源: 复核 #2" '],
          ["steps: 80 ", "steps: 120 "],
          ["default: main.eprj3 }", "default: b.eprj3 }"],
        ),
    ],
    "a paragraph, and leaves the ones around it": [
      (_, step) => {
        step("draw").do = "先画电源\n\n  再画接口";
        step("check").do = "查 纹波";
      },
      () =>
        edited(
          [
            "do: >\n      先画 {{board}} 的电源，\n      电感留 30% 余量 # 这不是注释\n\n      再画接口。\n",
            "do: |-\n      先画电源\n\n        再画接口\n",
          ],
          ['"查纹波: 不超过 50mV"', "查 纹波"],
        ),
    ],
    "settings that were not there, in their usual place": [
      (w, step) => {
        w.limits.cost = 2.5;
        Object.assign(step("check"), {
          model: "reviewer",
          pass: ["review"],
          redo: { step: "draw", times: 3 },
        });
      },
      () =>
        edited(
          ["# 够用了\n", "# 够用了\n  cost: 2.5\n"],
          ["# 换人看\n", "# 换人看\n    model: reviewer\n"],
          ["# 等画完\n", "# 等画完\n    pass: review\n    redo: { step: draw, times: 3 }\n"],
        ),
    ],
    "a list, and puts the comment that was in it above": [
      (w, step) => {
        w.steps.splice(1, 0, role("layout", ["draw"]));
        step("check").needs = ["draw", "layout"];
      },
      () =>
        edited(
          ["再画接口。\n", "再画接口。\n  layout:\n    role: lead\n    needs: draw\n    do: 做事\n"],
          ["    needs:\n      - draw   # 等画完\n", "    # 等画完\n    needs: [draw, layout]\n"],
        ),
    ],
    "the name of a step, and keeps what is written in it": [
      (_, step) => {
        step("check").id = "audit";
        step("sign").needs = ["audit"];
      },
      () => edited(["  check:\n", "  audit:\n"], ["needs: check\n", "needs: audit\n"]),
    ],
    "a name while another step comes in": [
      (w, step) => {
        step("check").id = "audit";
        step("sign").needs = ["audit"];
        w.steps.unshift(role("plan"));
      },
      () =>
        edited(
          ["steps:\n  draw:", "steps:\n  plan:\n    role: lead\n    do: 做事\n  draw:"],
          ["  check:\n", "  audit:\n"],
          ["needs: check\n", "needs: audit\n"],
        ),
    ],
    "what people see a step called, without touching its id": [
      (_, step) => {
        step("check").label = "查纹波: 细看";
        step("sign").label = "冻结？";
      },
      () =>
        edited(
          ["  check:\n", '  check:\n    label: "查纹波: 细看"\n'],
          ["  sign:\n", "  sign:\n    label: 冻结？\n"],
        ),
    ],
    "a step that goes, and leaves the headings between steps": [
      (w, step) => {
        w.steps.splice(1, 1);
        step("sign").needs = ["draw"];
      },
      () => {
        const from = FILE.indexOf("  check:\n");
        const to = FILE.indexOf("\n  sign:");
        return `${FILE.slice(0, from)}${FILE.slice(to)}`.replace("needs: check", "needs: draw");
      },
    ],
    "a step at the end, after the comments of the last one": [
      (w) => {
        w.steps.push(role("pack", ["sign"]));
      },
      () =>
        edited(["needs: check\n", "needs: check\n  pack:\n    role: lead\n    needs: sign\n    do: 做事\n"]),
    ],
    "a whole group that goes": [
      (w) => {
        w.limits = {};
      },
      () => edited(["limits:\n  steps: 80        # 够用了\n", ""]),
    ],
  };
  it.each(Object.entries(edits))("changes %s", (_name, [change, file]) => {
    expect(save(FILE, change)).toBe(file());
    // Windows line ends stay Windows line ends, in the new lines too.
    expect(save(FILE.replaceAll("\n", "\r\n"), change)).toBe(file().replaceAll("\n", "\r\n"));
  });

  it("takes no notice of a byte order mark in front of the first setting", () => {
    const text = example("part-selection");
    const change: Change = (w) => {
      w.name = "两行\n名字";
    };
    expect(save(text, change)).toMatch(/^name: \|-\n {2}两行\n {2}名字\ndescription: /);
    expect(save(`\ufeff${text}`, change)).toBe(`\ufeff${save(text, change)}`);
  });

  it("writes a new file as the examples are laid out", () => {
    for (const name of EXAMPLES) {
      const { workflow } = parseWorkflow(example(name));
      const text = writeWorkflow("", workflow as Workflow);
      expect(parseWorkflow(text)).toMatchObject({ workflow, problems: [] });
      expect(text.split("\n").filter((row) => /^\S/.test(row))).toEqual(
        example(name)
          .split("\n")
          .filter((row) => /^\S/.test(row)),
      );
    }
  });

  it("gives back every text as it was given, whatever it looks like", () => {
    const texts = ["a: b # c", "#x", "- x", '"', "'", "true", "1.10", "~", "*b", "[x", "\\n"];
    texts.push("一\n\n  二\n三", "尾空 \n下", "  缩进\n下", "x\ry\nz", "---", "...\n---", "长".repeat(300));
    for (const text of texts) {
      const file = save(FILE, (w, step) => {
        step("draw").do = text;
        step("sign").confirm = text;
        w.inputs.push({ name: "extra", label: text, default: text });
      });
      const { workflow } = parseWorkflow(file);
      expect(workflow?.steps[0]).toMatchObject({ do: text.trim() });
      expect(workflow?.steps[2]).toMatchObject({ confirm: text.trim() });
      expect(workflow?.inputs[1]).toEqual({ name: "extra", label: text.trim(), default: text.trim() });
    }
  });

  it("saves nothing that can't run or can't be put in place, and says why", () => {
    const bad = (text: string, change: Change) => {
      try {
        return save(text, change);
      } catch (error) {
        return (error as Error).message;
      }
    };
    expect(bad(FILE, (_, step) => (step("check").needs = ["gone"]))).toMatch(
      /^没有保存。第 \d+ 行 步骤「check」：needs 里的「gone」不是流程里的步骤/,
    );
    expect(bad(FILE, (w) => w.steps.reverse())).toMatch(/^没有保存：.*换了先后.*直接在文件里挪动/);
    const workflow = parseWorkflow(FILE).workflow as Workflow;
    expect(() => writeWorkflow(`${FILE}name: 又一个\n`, workflow)).toThrow(
      /^没有保存：文件现在的内容有错，先改好再存。第 \d+ 行：「name」在同一处写了两次/,
    );
  });
});
