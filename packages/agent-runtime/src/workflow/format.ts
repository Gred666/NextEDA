/**
 * The workflow file (#546, docs/编排流程.md): which steps a piece of work goes through, who does each and
 * what has to hold before the next. People write it by hand and the canvas edits the same file, so every
 * problem says where it is and how to put it right, in words for someone who does not write code.
 */
import {
  isAlias,
  isMap,
  isScalar,
  isSeq,
  LineCounter,
  type Node,
  parseDocument,
  type Scalar,
  visit,
  type YAMLError,
  type YAMLMap,
} from "yaml";
import { oneLine } from "../pack-catalog.js";

/** What a run may use when the file does not say. */
export const WORKFLOW_DEFAULT_LIMITS = { steps: 100, tokens: 500_000 } as const;
/** `limits.steps` counts requests to a model; more than this in one run is a loop, not a plan. */
export const WORKFLOW_MAX_REQUESTS = 500;
export const WORKFLOW_MAX_REDO_TIMES = 10;
/** The `pass` check that asks for an independent review; anything else there is a tool's name. */
export const REVIEW_CHECK = "review";

/** Something the person fills in before a run; `{{name}}` in a step stands for it. */
export interface WorkflowInput {
  name: string;
  label?: string;
  default?: string;
  /** As written. Without it, an input is required when it has no default. */
  required?: boolean;
}

/** As written; what is left out falls back to `WORKFLOW_DEFAULT_LIMITS`, and `cost` to no limit. */
export interface WorkflowLimits {
  /** Requests to a model in the whole run. */
  steps?: number;
  /** Input and output tokens together. */
  tokens?: number;
  /** US dollars. */
  cost?: number;
}

export interface WorkflowRedo {
  /** The earlier step the run goes back to; it and everything after it is done again. */
  step: string;
  times: number;
}

interface StepBase {
  id: string;
  /** What the person sees it called; `id` when left out. */
  label?: string;
  /** The steps this one waits for, whose results it gets. */
  needs: string[];
  redo?: WorkflowRedo;
}

export interface WorkflowRoleStep extends StepBase {
  kind: "role";
  role: string;
  do: string;
  model?: string;
  /** `review`, or the full names of tools whose result must be clean. As written: a default is not filled in. */
  pass?: string[];
}

export interface WorkflowConfirmStep extends StepBase {
  kind: "confirm";
  /** What the person is asked. */
  confirm: string;
}

export type WorkflowStep = WorkflowRoleStep | WorkflowConfirmStep;

export interface Workflow {
  name: string;
  description: string;
  inputs: WorkflowInput[];
  limits: WorkflowLimits;
  /** In the order of the file: steps that may not run together and don't wait for each other run in it. */
  steps: WorkflowStep[];
}

export interface WorkflowProblem {
  /** Line in the file, counted from 1. Absent when it is about the whole file. */
  line?: number;
  step?: string;
  /** What is wrong and how to put it right, for the person. */
  message: string;
  /** `true`: the workflow can't run like this. `false`: it can, but the person should know. */
  blocking: boolean;
}

export interface ParsedWorkflow {
  /** Absent when a problem is blocking. */
  workflow?: Workflow;
  problems: WorkflowProblem[];
  /** The line of every setting by its path, such as `limits.cost` or `steps.prepare.role`. */
  lines: ReadonlyMap<string, number>;
}

const ID = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$/;
const ID_RULE = "只能用英文字母、数字、- 和 _，用字母或数字开头，最多 64 个字";
const TOOL_NAME = /^[a-zA-Z0-9][a-zA-Z0-9_-]*$/;
const PLACEHOLDER = /\{\{([^{}]*)\}\}/g;

const TOP_FIELDS = ["name", "description", "inputs", "limits", "steps"];
const INPUT_FIELDS = ["label", "default", "required"];
const LIMIT_FIELDS = ["steps", "tokens", "cost"];
const ROLE_FIELDS = ["label", "role", "model", "needs", "pass", "redo", "do"];
const CONFIRM_FIELDS = ["label", "confirm", "needs", "redo"];
const REDO_FIELDS = ["step", "times"];
const ALL_FIELDS = new Set([
  ...TOP_FIELDS,
  ...INPUT_FIELDS,
  ...LIMIT_FIELDS,
  ...ROLE_FIELDS,
  ...CONFIRM_FIELDS,
  ...REDO_FIELDS,
]);
/** What a role may do is decided where the role is written, so that a workflow can't widen it. */
const ROLE_FILE_FIELDS = new Set(["readOnly", "review", "tools", "disallowedTools", "skills", "maxTurns"]);

const INPUTS_HOW = "每个输入写一行，例如 board: { label: 工程文件 }。";
const STEPS_HOW = "每一步先写编号加冒号，下面缩进写 role 和 do；要停下来问人就写 confirm。";
const REDO_HOW = "写成 redo: { step: prepare, times: 3 }。";

const MAX_LISTED = 12;

/** Names for a message, a long list cut short. */
export function listed(names: readonly string[]): string {
  const shown = names.slice(0, MAX_LISTED).join("、");
  return names.length > MAX_LISTED ? `${shown} 等 ${names.length} 个` : shown;
}

/** One problem as a sentence, with the file and the line in front. */
export function describeWorkflowProblem(problem: WorkflowProblem, file?: string): string {
  const where = [
    file ?? "",
    problem.line === undefined ? "" : `第 ${problem.line} 行`,
    problem.step === undefined ? "" : `步骤「${problem.step}」`,
  ].filter(Boolean);
  return where.length > 0 ? `${where.join(" ")}：${problem.message}` : problem.message;
}

export const stepName = ({ id, label = id }: WorkflowStep): string => label;

/** The names a text refers to as `{{name}}`. */
export function placeholders(text: string): string[] {
  return Array.from(text.matchAll(PLACEHOLDER), (m) => (m[1] ?? "").trim());
}

/** Put the inputs' values in place of `{{name}}`. What a value contains is not looked at again. */
export function fillInputs(text: string, values: ReadonlyMap<string, string>): string {
  return text.replace(PLACEHOLDER, (whole, name: string) => values.get(name.trim()) ?? whole);
}

/** Every step a step waits for, directly or through others. A step in a circle is among its own. */
export function stepsBefore(steps: readonly WorkflowStep[], id: string): Set<string> {
  const needs = new Map(steps.map((s) => [s.id, s.needs]));
  const before = new Set<string>();
  const open = [...(needs.get(id) ?? [])];
  for (let next = open.pop(); next !== undefined; next = open.pop()) {
    if (before.has(next)) continue;
    before.add(next);
    open.push(...(needs.get(next) ?? []));
  }
  return before;
}

/** Read a workflow. Every problem is reported at once, not only the first. */
export function parseWorkflow(text: string): ParsedWorkflow {
  const reader = new WorkflowReader(text);
  const workflow = reader.read();
  const problems = reader.problems.sort((a, b) => (a.line ?? 0) - (b.line ?? 0));
  const usable = workflow !== undefined && !problems.some((p) => p.blocking);
  return { ...(usable ? { workflow } : {}), problems, lines: reader.lines };
}

interface Field {
  value: Node | null;
  path: string;
  name: string;
}
type Fields = Map<string, Field>;

class WorkflowReader {
  readonly problems: WorkflowProblem[] = [];
  readonly lines = new Map<string, number>();
  private readonly counter = new LineCounter();
  private step: string | undefined;

  constructor(private readonly text: string) {}

  read(): Workflow | undefined {
    // `failsafe` leaves every value the text it is, so a default of 1.10 does not turn into 1.1.
    const doc = parseDocument(this.text, {
      schema: "failsafe",
      lineCounter: this.counter,
      prettyErrors: false,
    });
    const error = doc.errors[0];
    if (error || (doc.contents !== null && !isMap(doc.contents))) {
      this.notReadable(error);
      return undefined;
    }
    if (doc.contents === null) {
      this.fail(undefined, "文件里还没有内容。至少要写 name、description 和 steps。");
      return undefined;
    }
    this.refuseReferences(doc.contents);

    const top = this.fields(doc.contents, "", TOP_FIELDS);
    const name = this.required(top, "name", "用几个字给流程起名，例如 name: 原理图复核。");
    const description = this.required(top, "description", "用一句话写清这个流程做什么、什么时候用。");
    const inputs = this.inputs(top.get("inputs"));
    const limits = this.limits(top.get("limits"));
    const steps = this.steps(top.get("steps"));
    this.step = undefined;
    this.checkOrder(steps);
    this.checkPlaceholders(steps, inputs);
    return { name, description, inputs, limits, steps };
  }

  private fail(at: string | number | undefined, message: string, blocking = true): void {
    const line = typeof at === "string" ? this.lines.get(at) : at;
    this.problems.push({
      ...(line === undefined ? {} : { line }),
      ...(this.step === undefined ? {} : { step: this.step }),
      message,
      blocking,
    });
  }

  private lineAt(offset: number): number {
    return this.counter.linePos(offset).line;
  }

  /** The text is not YAML, or not a list of settings. Say so for the slips people make, in every line. */
  private notReadable(error: YAMLError | undefined): void {
    const rows = this.text.split(/\r?\n/);
    const slips = rows.flatMap((row, i) => {
      const slip = commonSlip(row);
      return slip ? [{ line: i + 1, message: slip }] : [];
    });
    for (const slip of slips) this.fail(slip.line, slip.message);
    if (slips.length > 0) return;
    if (!error) {
      this.fail(undefined, "读不出任何设置。要一行写一项，例如 name: 原理图复核。");
      return;
    }
    const line = this.lineAt(error.pos[0]);
    this.fail(line, syntaxAdvice(error, rows[line - 1] ?? "", this.text.slice(error.pos[0])));
  }

  /** `&`, `*` and `!` make one part of a file depend on another, which the canvas can't show. */
  private refuseReferences(root: YAMLMap): void {
    visit(root, {
      Node: (_key, node) => {
        const mark = isAlias(node) ? "*" : node.anchor ? "&" : node.tag ? "!" : undefined;
        if (mark) this.fail(this.lineAt(node.range?.[0] ?? 0), startAdvice(mark));
      },
    });
  }

  /** The settings of one group; `allowed` undefined takes any name (steps, inputs). */
  private fields(node: Node | null, path: string, allowed?: readonly string[]): Fields {
    const out: Fields = new Map();
    if (!isMap(node)) return out;
    for (const { key, value } of node.items) {
      const at = (key as Node).range?.[0] ?? 0;
      const line = this.lineAt(at);
      if (!isScalar(key) || typeof key.value !== "string") {
        const braces = this.text.startsWith("{", at);
        this.fail(line, braces ? startAdvice("{{") : "冒号前面要写设置的名字。");
        continue;
      }
      const name = key.value;
      if (allowed && !allowed.includes(name)) {
        this.fail(line, unknownField(name, allowed));
        continue;
      }
      const full = path ? `${path}.${name}` : name;
      this.lines.set(full, line);
      out.set(name, { value: value as Node | null, path: full, name });
    }
    return out;
  }

  /** A group of settings; undefined, and reported, when something else is written there. */
  private group(field: Field, allowed: readonly string[] | undefined, how: string): Fields | undefined {
    if (isEmpty(field.value)) return new Map();
    if (isMap(field.value)) return this.fields(field.value, field.path, allowed);
    const wrong = isSeq(field.value) ? "下面不要用 - 开头的列表" : "的写法不对";
    if (!isAlias(field.value)) this.fail(field.path, `${field.name} ${wrong}。${how}`);
    return undefined;
  }

  /** One value as text; undefined, and reported, when it is empty or not a single value. */
  private one(field: Field | undefined, inputsAllowed = false): string | undefined {
    if (!field) return undefined;
    const { value, name, path } = field;
    if (isEmpty(value)) {
      this.fail(path, `${name} 后面是空的。写上内容，用不着就删掉这一行。`);
      return undefined;
    }
    if (isAlias(value)) return undefined;
    if (!isScalar(value)) {
      // `{{name}}` without quotes reads as a group inside a group.
      const braces = isMap(value) && this.text.startsWith("{{", value.range?.[0] ?? 0);
      this.fail(path, braces ? startAdvice("{{") : `${name} 只能写一个值，现在写成了好几项。`);
      return undefined;
    }
    const text = String(value.value).trim();
    if (!inputsAllowed && text.includes("{{")) {
      this.fail(path, `${name} 里不能用 {{ }}，要直接写出来。能用的只有 do、confirm 和 model。`);
      return undefined;
    }
    this.noteCutComment(field, value);
    return text;
  }

  /** `检查 #1 板` ends at the `#`, and the rest never reaches anyone. */
  private noteCutComment(field: Field, value: Scalar): void {
    const cut = value.type === "PLAIN" ? value.comment : undefined;
    if (!cut || /^\s/.test(cut)) return;
    this.fail(
      field.path,
      `「#${oneLine(cut, 40)}」被当成了注释，不算 ${field.name} 的内容。要算进去，就用双引号把整句包起来；本来就是注释，在 # 后面加一个空格。`,
      false,
    );
  }

  private required(fields: Fields, name: string, how: string): string {
    const field = fields.get(name);
    if (!field) this.fail(this.step && `steps.${this.step}`, `没有写 ${name}。${how}`);
    return this.one(field, name === "do" || name === "confirm") ?? "";
  }

  /** One value or a list of them. */
  private many(field: Field | undefined): string[] | undefined {
    if (!field) return undefined;
    if (!isSeq(field.value)) {
      const only = this.one(field);
      return only === undefined ? undefined : [only];
    }
    const out: string[] = [];
    for (const item of field.value.items) {
      const text = this.one({ ...field, value: item as Node | null });
      if (text !== undefined && !out.includes(text)) out.push(text);
    }
    if (field.value.items.length === 0)
      this.fail(field.path, `${field.name} 是空的。写上内容，或者删掉这一行。`);
    return out;
  }

  private whole(field: Field | undefined, max: number, hint = ""): number | undefined {
    const text = this.one(field);
    if (!field || text === undefined) return undefined;
    const n = /^\d+$/.test(text) ? Number(text) : Number.NaN;
    if (n >= 1 && n <= max) return n;
    const range = max === Number.MAX_SAFE_INTEGER ? "大于 0 的整数" : ` 1 到 ${max} 的整数`;
    this.fail(field.path, `${field.name} 要写${range}，现在是「${oneLine(text, 40)}」。${hint}`);
    return undefined;
  }

  private inputs(field: Field | undefined): WorkflowInput[] {
    const found = field && this.group(field, undefined, INPUTS_HOW);
    return Array.from(found?.values() ?? [], (input) => {
      if (!ID.test(input.name)) {
        this.fail(
          input.path,
          `输入「${oneLine(input.name, 64)}」的名字不能用：${ID_RULE}。中文写在 label 里。`,
        );
      }
      const set = this.group(input, INPUT_FIELDS, INPUTS_HOW);
      const label = this.one(set?.get("label"));
      const fallback = this.one(set?.get("default"));
      const required = this.one(set?.get("required"));
      if (required !== undefined && required !== "true" && required !== "false") {
        this.fail(
          `${input.path}.required`,
          `required 只能写 true 或 false，现在是「${oneLine(required, 40)}」。`,
        );
      }
      return {
        name: input.name,
        ...(label === undefined ? {} : { label }),
        ...(fallback === undefined ? {} : { default: fallback }),
        ...(required === undefined ? {} : { required: required === "true" }),
      };
    });
  }

  private limits(field: Field | undefined): WorkflowLimits {
    const set = field && this.group(field, LIMIT_FIELDS, "每个上限写一行，例如 steps: 80。");
    const steps = this.whole(
      set?.get("steps"),
      WORKFLOW_MAX_REQUESTS,
      "它是整个流程一共能向模型发几次请求。",
    );
    const tokens = this.whole(set?.get("tokens"), Number.MAX_SAFE_INTEGER, "只写数字，例如 400000。");
    const costField = set?.get("cost");
    const costText = this.one(costField);
    const cost = costText !== undefined && /^\d+(\.\d+)?$/.test(costText) ? Number(costText) : 0;
    if (costField && costText !== undefined && cost <= 0) {
      this.fail(
        costField.path,
        `cost 只写大于 0 的数字，单位是美元，例如 2.5。现在是「${oneLine(costText, 40)}」。`,
      );
    }
    return {
      ...(steps === undefined ? {} : { steps }),
      ...(tokens === undefined ? {} : { tokens }),
      ...(cost > 0 ? { cost } : {}),
    };
  }

  private steps(field: Field | undefined): WorkflowStep[] {
    const found = field && this.group(field, undefined, STEPS_HOW);
    if (!found) {
      if (!field) this.fail(undefined, "没有写 steps。至少要有一步。");
      return [];
    }
    if (found.size === 0) this.fail(field?.path, "steps 下面还没有步骤。至少要有一步。");
    return Array.from(found.values(), (step) => this.oneStep(step));
  }

  private oneStep(field: Field): WorkflowStep {
    const id = field.name;
    this.step = id;
    if (!ID.test(id)) this.fail(field.path, `步骤的编号不能用：${ID_RULE}。中文名字写在 label 里。`);
    const map = isMap(field.value) ? field.value : undefined;
    const confirms = map?.has("confirm") ?? false;
    const works = map?.has("role") || map?.has("do");
    if (confirms && works) {
      this.fail(field.path, "一步只能做一件事：让角色干活写 role 和 do，停下来问人写 confirm。拆成两步。");
      return { id, kind: "confirm", confirm: "", needs: [] };
    }
    const set = this.group(field, confirms ? CONFIRM_FIELDS : ROLE_FIELDS, STEPS_HOW);
    if (!set) return { id, kind: "confirm", confirm: "", needs: [] };
    const needs = this.many(set.get("needs")) ?? [];
    const redo = this.redo(set.get("redo"));
    const label = this.one(set.get("label"));
    const shared = { id, ...(label === undefined ? {} : { label }), needs, ...(redo ? { redo } : {}) };
    if (confirms) return { ...shared, kind: "confirm", confirm: this.required(set, "confirm", "") };
    const role = this.required(set, "role", "写上由谁来做，例如 role: lead；要停下来问人就写 confirm。");
    const task = this.required(set, "do", "写清这一步具体做什么。");
    const model = this.one(set.get("model"), true);
    const pass = this.many(set.get("pass"));
    for (const check of pass ?? []) {
      if (TOOL_NAME.test(check)) continue;
      this.fail(
        `${field.path}.pass`,
        `pass 里的「${oneLine(check, 64)}」不能用。只能写 review，或者工具的全名；写多个用方括号和英文逗号隔开，例如 [review, workspace_export_bundle]。`,
      );
    }
    return {
      ...shared,
      kind: "role",
      role,
      do: task,
      ...(model ? { model } : {}),
      ...(pass ? { pass } : {}),
    };
  }

  private redo(field: Field | undefined): WorkflowRedo | undefined {
    const set = field && this.group(field, REDO_FIELDS, REDO_HOW);
    if (!field || !set) return undefined;
    for (const name of REDO_FIELDS) {
      if (set.has(name)) continue;
      const what = name === "step" ? "退回到哪一步" : "最多退几次";
      this.fail(field.path, `redo 里没有写 ${name}（${what}）。${REDO_HOW}`);
    }
    const step = this.one(set.get("step"));
    const times = this.whole(set.get("times"), WORKFLOW_MAX_REDO_TIMES);
    return step === undefined || times === undefined ? undefined : { step, times };
  }

  /** `needs` must name steps and never lead back; `redo` may only go back to a step that came before. */
  private checkOrder(steps: WorkflowStep[]): void {
    const names = steps.map((s) => s.id);
    for (const { id, needs } of steps) {
      this.step = id;
      for (const need of needs) {
        if (need === id) this.fail(`steps.${id}.needs`, "needs 写了这一步自己。它不能等自己做完，去掉它。");
        else if (!names.includes(need)) {
          this.fail(
            `steps.${id}.needs`,
            `needs 里的「${oneLine(need, 64)}」不是流程里的步骤。${stepHint(need, names)}`,
          );
        }
      }
    }
    this.step = undefined;
    const circle = findCircle(steps);
    if (circle) {
      const waits = circle.map((id, i) => `${id} 要等 ${circle[(i + 1) % circle.length]}`).join("，");
      this.fail(`steps.${circle[0]}.needs`, `这几步绕成了一圈，谁都没法开始：${waits}。去掉其中一个 needs。`);
      return;
    }
    for (const { id, redo } of steps) {
      if (!redo) continue;
      this.step = id;
      const reachable = stepsBefore(steps, id);
      const before = names.filter((name) => reachable.has(name));
      if (before.includes(redo.step)) continue;
      const choices =
        before.length > 0
          ? `能退回的有 ${listed(before)}。`
          : "这一步没有用 needs 接在任何步骤后面，所以没有地方可退。先写 needs，或者去掉 redo。";
      this.fail(
        `steps.${id}.redo`,
        names.includes(redo.step)
          ? `redo 只能退回到前面的步骤，「${redo.step}」不在它前面（前后只看 needs，不看写在第几行）。${choices}`
          : `redo 要退回的「${oneLine(redo.step, 64)}」不是流程里的步骤。${choices}`,
      );
    }
    this.step = undefined;
  }

  /** `{{ }}` takes inputs only: what a step wrote must not become part of another step's instructions. */
  private checkPlaceholders(steps: WorkflowStep[], inputs: WorkflowInput[]): void {
    const names = inputs.map((i) => i.name);
    const used = new Set<string>();
    for (const step of steps) {
      this.step = step.id;
      const texts =
        step.kind === "confirm" ? { confirm: step.confirm } : { do: step.do, model: step.model ?? "" };
      for (const [field, text] of Object.entries(texts)) {
        for (const name of placeholders(text)) {
          used.add(name);
          if (names.includes(name)) continue;
          this.fail(
            `steps.${step.id}.${field}`,
            steps.some((s) => s.id === name)
              ? `{{${name}}} 是一个步骤，这里不能引用步骤的结果。写进 needs，它的结果会自动交过来；把 {{${name}}} 删掉。`
              : `{{${oneLine(name, 64)}}} 没有在 inputs 里定义。${names.length > 0 ? `能用的有 ${listed(names)}。` : "先在 inputs 里加上它。"}`,
          );
        }
        if (/\{\{|\}\}/.test(text.replace(PLACEHOLDER, ""))) {
          this.fail(`steps.${step.id}.${field}`, "{{ 和 }} 没有成对。写成 {{输入名}}。");
        }
      }
    }
    this.step = undefined;
    for (const name of names.filter((n) => !used.has(n))) {
      this.fail(`inputs.${name}`, `输入「${oneLine(name, 64)}」没有哪一步用到，填了也不起作用。`, false);
    }
  }
}

const isEmpty = (node: Node | null): boolean =>
  node === null || (isScalar(node) && String(node.value ?? "").trim() === "");

const startAdvice = (mark: string): string =>
  `值不能直接用「${mark}」开头。用双引号把整个值包起来，例如 "${mark === "{{" ? "{{board}}" : `${mark}…`}"。`;

function unknownField(name: string, allowed: readonly string[]): string {
  const known = `这里能写的有 ${allowed.join("、")}。`;
  if (allowed.includes(name.trim())) {
    return `「${name.trim()}」前面有全角空格或看不见的字符。删掉它，换成普通空格。`;
  }
  const shown = oneLine(name, 64);
  if (allowed === ROLE_FIELDS && ROLE_FILE_FIELDS.has(name)) {
    return `流程里不能写 ${shown}：角色能做什么由角色文件决定，流程改不了。要改就去改角色文件，或者换一个角色。${known}`;
  }
  return `没有「${shown}」这个设置。${known}`;
}

function stepHint(name: string, steps: readonly string[]): string {
  return /[,，、]/.test(name)
    ? "写多个步骤要用方括号和英文逗号，例如 [prepare, review_a]。"
    : `现有的步骤是 ${listed(steps)}。`;
}

/** Slips that make YAML read something else, or nothing: said in every line that has one. */
function commonSlip(row: string): string | undefined {
  const [, name = "", rest = ""] = /^\s*([a-zA-Z0-9_-]+)\s*([:：].*)$/.exec(row) ?? [];
  const isSetting = ALL_FIELDS.has(name);
  if (rest.startsWith("：") && (isSetting || rest.trim() === "：")) {
    return `「${name}」后面是中文冒号「：」。换成英文冒号，后面空一格，例如 ${name}: 内容。`;
  }
  if (isSetting && /^:[^\s]/.test(rest)) return `「${name}:」后面要空一格再写内容。`;
  if (isSetting && /^:\s+\{\{/.test(rest)) return startAdvice("{{");
  if (/^ *\t/.test(row)) return "这一行用了 Tab 缩进。换成空格，每一层多两个空格。";
  return undefined;
}

function syntaxAdvice(error: YAMLError, row: string, rest: string): string {
  const quote = "值里有冒号、# 或引号时，用双引号把整个值包起来。";
  const mark = /:\s+([*&!@`%])/.exec(row)?.[1];
  if (mark) return startAdvice(mark);
  switch (error.code) {
    case "DUPLICATE_KEY":
      return `「${oneLine(rest.split(/[:\n]/)[0] ?? "", 64)}」在同一处写了两次。留一个，另一个删掉或改名。`;
    case "BLOCK_AS_IMPLICIT_KEY":
      return `这一行读不懂：值里又有一个冒号，或者下一行多缩进了。${quote}`;
    case "MISSING_CHAR":
      return `这一行或它上面少了收尾的引号、括号，或者少了冒号。${quote}`;
    case "BAD_INDENT":
      return "这一行的缩进和上面对不齐，或者上面的 [ 或 { 没有收尾。同一层的设置要左边对齐。";
    case "MULTIPLE_DOCS":
      return "一个文件只能写一个流程。去掉单独一行的 ---，另一个流程另存一个文件。";
    default:
      return `这一行读不懂。${quote}（${error.message}）`;
  }
}

/** Steps that wait for each other in a circle, each followed by the one it waits for. */
function findCircle(steps: readonly WorkflowStep[]): string[] | undefined {
  const waiting = new Map(steps.map((s) => [s.id, new Set(s.needs.filter((n) => n !== s.id))]));
  for (const needs of waiting.values()) {
    for (const need of needs) if (!waiting.has(need)) needs.delete(need);
  }
  // Take away steps that can start until none is left, or only those that wait for each other.
  for (let ready = true; ready; ) {
    ready = false;
    for (const [id, needs] of waiting) {
      if (needs.size > 0) continue;
      waiting.delete(id);
      for (const other of waiting.values()) other.delete(id);
      ready = true;
    }
  }
  const seen: string[] = [];
  let at = waiting.keys().next().value;
  while (at !== undefined && !seen.includes(at)) {
    seen.push(at);
    at = waiting.get(at)?.values().next().value;
  }
  return at === undefined ? undefined : seen.slice(seen.indexOf(at));
}
