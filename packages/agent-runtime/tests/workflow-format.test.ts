// Reading a workflow file (#546, docs/编排流程.md): the three real ones read as meant, and what is wrong is
// said for every place at once, with the line and what to write instead.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  describeWorkflowProblem,
  fillInputs,
  parseWorkflow,
  stepsBefore,
  type Workflow,
} from "../src/workflow/format.js";

const example = (name: string) =>
  readFileSync(new URL(`./fixtures/workflows/${name}.yaml`, import.meta.url), "utf8");

/** What the person reads for a text, one line per problem. */
const says = (text: string) => parseWorkflow(text).problems.map((p) => describeWorkflowProblem(p));
const head = "name: 试\ndescription: 试\n";
const steps = (...rows: string[]) => `${head}steps:\n${rows.map((r) => `  ${r}\n`).join("")}`;
const read = (text: string): Workflow => {
  const { workflow, problems } = parseWorkflow(text);
  if (!workflow) throw new Error(problems.map((p) => describeWorkflowProblem(p)).join("\n"));
  return workflow;
};

describe("the three workflows of docs/编排流程.md", () => {
  it("read without a remark, with their steps in order", () => {
    const ids = {
      "schematic-cross-review": ["prepare", "review_a", "review_b", "signoff"],
      "part-selection": [
        "select_parts",
        "read_library",
        "check_supply",
        "check_five_gates",
        "confirm_selection",
      ],
      "before-production": [
        "export_mfg",
        "mfg_check",
        "impedance_check",
        "independent_review",
        "release_signoff",
        "export_bundle",
      ],
    };
    for (const [name, order] of Object.entries(ids)) {
      const parsed = parseWorkflow(example(name));
      expect(parsed.problems, name).toEqual([]);
      expect(
        parsed.workflow?.steps.map((s) => s.id),
        name,
      ).toEqual(order);
    }
  });

  it("keep every setting of a step", () => {
    const { workflow, lines } = parseWorkflow(example("schematic-cross-review"));
    expect(workflow?.limits).toEqual({ steps: 80, tokens: 400_000 });
    expect(workflow?.inputs[1]).toEqual({
      name: "reviewer_a",
      label: "复核模型 A",
      default: "anthropic/claude-sonnet-5-6",
    });
    expect(workflow?.steps[1]).toMatchObject({
      kind: "role",
      label: "复核 A",
      role: "reviewer",
      model: "{{reviewer_a}}",
      needs: ["prepare"],
      pass: ["review"],
      redo: { step: "prepare", times: 3 },
    });
    expect(workflow?.steps[3]).toMatchObject({
      kind: "confirm",
      label: "冻结原理图？",
      needs: ["review_a", "review_b"],
    });
    expect(lines.get("steps.review_a.redo")).toBe(24);
  });
});

describe("a workflow file with a mistake", () => {
  const cases: Record<string, [text: string, says: RegExp]> = {
    空文件: ["", /^文件里还没有内容/],
    只有注释: ["# 待写\n", /^文件里还没有内容/],
    一段话: ["随便写点什么", /^读不出任何设置。要一行写一项/],
    没写名字: ["description: x\nsteps:\n  a: { role: lead, do: x }", /^没有写 name。/],
    没有步骤: [head, /^没有写 steps。至少要有一步/],
    步骤是空的: [`${head}steps:\n`, /^第 3 行：steps 下面还没有步骤/],
    步骤写成列表: [`${head}steps:\n  - role: lead\n`, /^第 3 行：steps 下面不要用 - 开头的列表/],
    不认识的设置: [`${head}author: 我\n`, /^第 3 行：没有「author」这个设置。这里能写的有 name、/],
    步骤里不认识的设置: [steps("a: { role: lead, do: x, tool: y }"), /^第 4 行 步骤「a」：没有「tool」/],
    流程里放宽角色: [
      steps("a:", "  role: reviewer", "  do: x", "  readOnly: false"),
      /^第 7 行 步骤「a」：流程里不能写 readOnly：角色能做什么由角色文件决定/,
    ],
    没写谁来做: [steps("a:", "  do: x"), /^第 4 行 步骤「a」：没有写 role。/],
    没写做什么: [steps("a:", "  role: lead"), /^第 4 行 步骤「a」：没有写 do。/],
    做什么是空的: [steps("a:", "  role: lead", "  do:"), /^第 6 行 步骤「a」：do 后面是空的/],
    又干活又问人: [steps("a: { role: lead, do: x, confirm: 好吗 }"), /一步只能做一件事.*拆成两步/],
    步骤编号有中文: [
      steps("画图: { role: lead, do: x }"),
      /^第 4 行 步骤「画图」：步骤的编号不能用：只能用英文.*中文名字写在 label 里/,
    ],
    等一个没有的步骤: [
      steps("a: { role: lead, do: x }", "b: { role: lead, do: x, needs: c }"),
      /^第 5 行 步骤「b」：needs 里的「c」不是流程里的步骤。现有的步骤是 a、b。/,
    ],
    多个步骤没用方括号: [
      steps("a: { role: lead, do: x }", "b:", "  role: lead", "  do: x", "  needs: a，c"),
      /方括号和英文逗号，例如 \[prepare, review_a\]/,
    ],
    等自己: [steps("a: { role: lead, do: x, needs: a }"), /needs 写了这一步自己/],
    绕成一圈: [
      steps(
        "z: { role: lead, do: x, needs: a }",
        "a: { role: lead, do: x, needs: c }",
        "b: { role: lead, do: x, needs: a }",
        "c: { role: lead, do: x, needs: b }",
      ),
      /^第 5 行：这几步绕成了一圈，谁都没法开始：a 要等 c，c 要等 b，b 要等 a。/,
    ],
    退回到并排的步骤: [
      steps(
        "a: { role: lead, do: x }",
        "b: { role: lead, do: x, needs: a }",
        "c: { role: reviewer, do: x, needs: a, redo: { step: b, times: 1 } }",
      ),
      /^第 6 行 步骤「c」：redo 只能退回到前面的步骤，「b」不在它前面.*能退回的有 a。/,
    ],
    退回到自己: [
      steps("a: { role: lead, do: x }", "b: { role: lead, do: x, needs: a, redo: { step: b, times: 1 } }"),
      /「b」不在它前面/,
    ],
    退回但没有前面: [
      steps("a: { role: lead, do: x }", "b: { role: lead, do: x, redo: { step: a, times: 1 } }"),
      /没有用 needs 接在任何步骤后面，所以没有地方可退/,
    ],
    退回次数太多: [
      steps("a: { role: lead, do: x }", "b: { confirm: x, needs: a, redo: { step: a, times: 11 } }"),
      /times 要写 1 到 10 的整数，现在是「11」/,
    ],
    退回没写次数: [
      steps("a: { role: lead, do: x }", "b: { confirm: x, needs: a, redo: { step: a } }"),
      /redo 里没有写 times（最多退几次）/,
    ],
    上限太大: [`${head}limits: { steps: 501 }\n`, /steps 要写 1 到 500 的整数.*一共能向模型发几次请求/],
    上限带单位: [`${head}limits:\n  tokens: 40万\n`, /^第 4 行：tokens 要写大于 0 的整数，现在是「40万」/],
    花费不是数字: [`${head}limits: { cost: 免费 }\n`, /cost 只写大于 0 的数字，单位是美元/],
    花费是零: [`${head}limits: { cost: 0 }\n`, /cost 只写大于 0 的数字/],
    检查写法不对: [
      steps("a: { role: lead, do: x, pass: 通过 }"),
      /pass 里的「通过」不能用。只能写 review，或者工具的全名/,
    ],
    引用没有的输入: [steps("a: { role: lead, do: '看 {{板子}}' }"), /\{\{板子\}\} 没有在 inputs 里定义/],
    引用步骤的结果: [
      steps("a: { role: lead, do: x }", "b: { role: lead, do: '改 {{a}}', needs: a }"),
      /\{\{a\}\} 是一个步骤，这里不能引用步骤的结果。写进 needs/,
    ],
    括号没成对: [steps("a: { role: lead, do: '看 {{board}' }"), /\{\{ 和 \}\} 没有成对/],
    步骤名用输入: [steps("a: { label: '画 {{x}}', role: lead, do: x }"), /label 里不能用 \{\{ \}\}/],
    步骤名是空的: [steps("a: { label: , confirm: 好吗 }"), /^第 4 行 步骤「a」：label 后面是空的/],
    角色名用输入: [steps('a: { role: "{{who}}", do: x }'), /role 里不能用 \{\{ \}\}，要直接写出来/],
    中文冒号: [`name：试\ndescription: 试\n`, /^第 1 行：「name」后面是中文冒号「：」。换成英文冒号/],
    冒号后没空格: [`name:试\ndescription: 试\n`, /^第 1 行：「name:」后面要空一格/],
    用了制表符: [`${head}steps:\n\ta:\n`, /^第 4 行：这一行用了 Tab 缩进/],
    括号开头没引号: [
      steps("a:", "  role: lead", "  do: {{board}} 看一下"),
      /^第 6 行：.*双引号.*"\{\{board\}\}"/,
    ],
    值里有冒号: [steps("a:", "  role: lead", "  do: 查电源: 纹波"), /^第 6 行：.*又有一个冒号.*双引号/],
    写了两次: [`${head}name: 又一个\n`, /^第 3 行：「name」在同一处写了两次/],
    两个流程: [`${head}---\n${head}`, /一个文件只能写一个流程/],
    引用别处: [`name: &x 试\ndescription: 试\n`, /^第 1 行：值不能直接用「&」开头。用双引号/],
  };

  it.each(Object.entries(cases))("%s", (_name, [text, expected]) => {
    const { workflow, problems } = parseWorkflow(text);
    const blocking = problems.filter((p) => p.blocking).map((p) => describeWorkflowProblem(p));
    expect(workflow).toBeUndefined();
    expect(blocking.filter((line) => expected.test(line))).toHaveLength(1);
  });

  it("is told about all of it at once, in the order of the file", () => {
    const text = steps(
      "a:",
      "  role: lead",
      "  retry: 3",
      "b: { role: reviewer, do: x, needs: [a, q], pass: '?' }",
      "c: { confirm: '{{没有}}', needs: b, redo: { step: z, times: 0 } }",
    );
    expect(parseWorkflow(text).problems.map((p) => [p.line, p.step])).toEqual([
      [4, "a"],
      [6, "a"],
      [7, "b"],
      [7, "b"],
      [8, "c"],
      [8, "c"],
    ]);
  });

  it("only gets a remark for what still runs", () => {
    const { workflow, problems } = parseWorkflow(
      `${head}inputs: { spare: { label: 备用 } }\nsteps:\n  a:\n    role: lead\n    do: 检查 #1 板\n`,
    );
    expect(workflow?.steps[0]).toMatchObject({ do: "检查" });
    expect(problems.map((p) => [p.line, p.blocking])).toEqual([
      [3, false],
      [7, false],
    ]);
    expect(problems[0]?.message).toMatch(/「spare」没有哪一步用到/);
    expect(problems[1]?.message).toMatch(/「#1 板」被当成了注释.*双引号/);
  });

  it("can't make a message of many lines, or one without end", () => {
    const text = `${head}"x\\n\\u001b[31m${"长".repeat(5000)}": 1\nsteps:\n  a: { role: lead, do: x }\n`;
    const line = says(text).join("|");
    expect(line).not.toContain("\n");
    expect(line).not.toContain("\u001b");
    expect(line.length).toBeLessThan(300);
  });

  it("is refused quickly when it nests without end", () => {
    const started = performance.now();
    expect(parseWorkflow(`name: ${"[".repeat(60_000)}`).workflow).toBeUndefined();
    expect(performance.now() - started).toBeLessThan(5000);
  });
});

describe("what a workflow says", () => {
  it("is taken as written: a version stays 1.10, and yes, null and 007 stay words", () => {
    const text = `${head}inputs:\n  v: { default: 1.10 }\n  n: { default: null }\n  s: { default: 007 }\nsteps:\n  a: { role: yes, do: "{{v}}{{n}}{{s}}" }\n`;
    const workflow = read(text);
    expect(workflow.inputs.map((i) => i.default)).toEqual(["1.10", "null", "007"]);
    expect(workflow.steps[0]).toMatchObject({ role: "yes" });
  });

  it("keeps the order of the file for steps named like numbers or like parts of the language", () => {
    const ids = ["10", "2", "constructor", "1", "toString"];
    const text = steps(
      ...ids.map((id, i) => `${id}: { role: lead, do: x${i ? `, needs: "${ids[i - 1]}"` : ""} }`),
    );
    expect(read(text).steps.map((s) => s.id)).toEqual(ids);
    expect([...stepsBefore(read(text).steps, "toString")].sort()).toEqual(ids.slice(0, -1).sort());
  });

  it("reads the same with Windows line ends, a byte order mark and wide indents", () => {
    const text = example("before-production");
    const wanted = read(text);
    expect(read(text.replaceAll("\n", "\r\n"))).toEqual(wanted);
    expect(read(`\ufeff${text}`)).toEqual(wanted);
    expect(read(text.replace(/^ +/gm, (spaces) => spaces.repeat(2)))).toEqual(wanted);
  });

  it("puts an input's value in as it is, never reading it again", () => {
    const values = new Map([
      ["a", "{{b}} $& $1"],
      ["b", "不该出现"],
    ]);
    expect(fillInputs("看 {{ a }} 和 {{c}}", values)).toBe("看 {{b}} $& $1 和 {{c}}");
  });
});
