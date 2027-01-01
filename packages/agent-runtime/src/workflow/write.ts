/**
 * Saving a workflow back into the file someone wrote by hand (#546). Only the lines a change touches are
 * replaced; every other byte stays, with its comments, blank lines and order. The `yaml` library's own
 * `toString()` rewrites the whole file: with 2.9.1 a comment between two steps moves into the first of
 * them, a folded paragraph becomes one line and alignment is lost, without any change being made.
 */
import {
  isMap,
  isScalar,
  isSeq,
  Lexer,
  type Node,
  type Pair,
  parseDocument,
  stringify,
  type YAMLMap,
} from "yaml";
import { describeWorkflowProblem, parseWorkflow, type Workflow, type WorkflowStep } from "./format.js";

type Value = string | number | boolean | string[] | Group;
type Group = Map<string, Value>;
/** The groups whose names the person chooses. */
type Named = "steps" | "inputs" | undefined;

/**
 * The text of `workflow`, keeping everything in `text` that it does not change. Empty `text` gives a new
 * file. Throws, for the person, when `text` can't be read, when `workflow` is not a valid one, and when
 * steps that were there changed places, since the comments around them can't be told to move along.
 */
export function writeWorkflow(text: string, workflow: Workflow): string {
  const next = groupOf(workflow);
  const mark = text.startsWith("\ufeff") ? "\ufeff" : "";
  const body = text.slice(mark.length);
  const written = mark + (body.trim() === "" ? `${renderAll(next, 0, 2).join("\n")}\n` : patch(body, next));
  // The file is someone's work: never hand back one that says something else than what was asked for.
  const check = parseWorkflow(written);
  if (!check.workflow) throw new Error(`没有保存。${firstProblem(check.problems)}`);
  if (!same(groupOf(check.workflow), next)) {
    throw new Error("没有保存：原来就有的步骤或输入换了先后，这里还改不了。请直接在文件里挪动那几行。");
  }
  return written;
}

const firstProblem = (problems: ReturnType<typeof parseWorkflow>["problems"]): string => {
  const first = problems.find((p) => p.blocking);
  return first ? describeWorkflowProblem(first) : "";
};

/** The settings in the order they are written; a default that the file leaves out stays out. */
function groupOf({ name, description, inputs, limits, steps }: Workflow): Group {
  const inputGroups = inputs.map((i) => {
    return [i.name, group({ label: i.label, default: i.default, required: i.required })] as const;
  });
  const limitGroup = group({ steps: limits.steps, tokens: limits.tokens, cost: limits.cost });
  return group({
    name,
    description,
    inputs: inputGroups.length > 0 ? new Map(inputGroups) : undefined,
    limits: limitGroup.size > 0 ? limitGroup : undefined,
    steps: new Map(steps.map((step) => [step.id, stepGroup(step)])),
  });
}

function stepGroup(step: WorkflowStep): Group {
  const needs = step.needs.length > 0 ? step.needs : undefined;
  const pass = step.kind === "role" && step.pass?.length ? step.pass : undefined;
  const redo = step.redo && group({ step: step.redo.step, times: step.redo.times });
  return step.kind === "confirm"
    ? group({ label: step.label, confirm: step.confirm, needs, redo })
    : group({ label: step.label, role: step.role, model: step.model, needs, pass, redo, do: step.do });
}

function group(settings: Record<string, Value | undefined>): Group {
  const out: Group = new Map();
  for (const [name, value] of Object.entries(settings)) {
    if (value !== undefined) out.set(name, typeof value === "string" ? value.trim() : value);
  }
  return out;
}

function same(a: Value | undefined, b: Value | undefined): boolean {
  if (!(a instanceof Map) || !(b instanceof Map)) return JSON.stringify(a) === JSON.stringify(b);
  const right = [...b];
  return a.size === b.size && [...a].every(([k, v], i) => right[i]?.[0] === k && same(v, right[i][1]));
}

function patch(text: string, next: Group): string {
  const now = parseWorkflow(text);
  if (!now.workflow) {
    throw new Error(`没有保存：文件现在的内容有错，先改好再存。${firstProblem(now.problems)}`);
  }
  const root = parseDocument(text, { schema: "failsafe" }).contents as YAMLMap;
  if (root.flow) {
    const [from, to] = rangeOf(root);
    return same(groupOf(now.workflow), next) ? text : text.slice(0, from) + inline(next) + text.slice(to);
  }
  const patcher = new Patcher(text);
  patcher.group(root, groupOf(now.workflow), next, 0, undefined);
  return patcher.apply();
}

function rangeOf(node: unknown): [from: number, to: number] {
  const [from, to] = (node as Node).range as [number, number, number];
  return [from, to];
}

class Patcher {
  private readonly edits: Array<{ from: number; to: number; text: string }> = [];
  private readonly eol: string;
  /** How far this file indents, from its first indented setting. */
  private readonly unit: number;

  constructor(private readonly text: string) {
    this.eol = text.includes("\r\n") ? "\r\n" : "\n";
    this.unit = /^( +)[^\s#]/m.exec(text)?.[1]?.length ?? 2;
  }

  apply(): string {
    // What is added at a place comes before what is taken away there, and stays in the order it was added.
    const edits = this.edits.sort((a, b) => a.from - b.from || a.to - b.to);
    let out = "";
    let at = 0;
    for (const { from, to, text } of edits) {
      out += this.text.slice(at, from);
      const added = text.endsWith("\n");
      if (added && out !== "" && !out.endsWith("\n")) out += this.eol;
      out += text.replaceAll("\n", this.eol);
      at = to;
    }
    return out + this.text.slice(at);
  }

  /** Bring the settings under `map` from `old` to `next`; one that comes first goes to `head`. */
  group(map: YAMLMap, old: Group, next: Group, head: number, named: Named): void {
    const pairs = new Map((map.items as Pair[]).map((pair) => [nameOf(pair), pair]));
    const indent = this.column(rangeOf(map.items[0]?.key)[0]);
    const renamed = named ? renames(old, next) : new Map<string, string>();
    const kept = new Set([...next.keys(), ...renamed.values()]);
    for (const [name, pair] of pairs) {
      if (!old.has(name) || kept.has(name)) continue;
      this.edits.push({ from: this.lineStart(rangeOf(pair.key)[0]), to: this.end(pair), text: "" });
    }
    let place = head;
    for (const [name, value] of next) {
      const was = renamed.get(name) ?? name;
      const pair = pairs.get(was);
      if (!pair) {
        const lines = render(name, value, indent, this.unit, named === "inputs");
        this.edits.push({ from: place, to: place, text: `${lines.join("\n")}\n` });
        continue;
      }
      if (was !== name) {
        const [from, to] = rangeOf(pair.key);
        this.edits.push({ from, to, text: name });
      }
      this.value(pair, name, old.get(was), value, indent, named);
      place = this.end(pair);
    }
  }

  private value(
    pair: Pair,
    name: string,
    old: Value | undefined,
    next: Value,
    indent: number,
    named: Named,
  ): void {
    if (same(old, next)) return;
    const node = pair.value as Node | null;
    const [keyStart, keyEnd] = rangeOf(pair.key);
    if (isMap(node) && !node.flow && old instanceof Map && next instanceof Map) {
      const below = !named && (name === "steps" || name === "inputs") ? name : undefined;
      this.group(node, old, next, this.lineAfter(keyStart), below);
      return;
    }
    const lines = render(name, next, indent, this.unit, named === "inputs");
    const end = this.end(pair);
    const [from, to] = node ? rangeOf(node) : [0, 0];
    if (from < to && lines.length === 1 && this.lineAfter(keyEnd) === end) {
      this.edits.push({ from, to, text: (lines[0] as string).slice(indent + name.length + ": ".length) });
      return;
    }
    // Comments among the lines that go have no place in the new ones, so they are put above.
    const notes = comments(this.text.slice(keyEnd, end)).map((note) => " ".repeat(indent) + note);
    this.edits.push({
      from: this.lineStart(keyStart),
      to: end,
      text: `${[...notes, ...lines].join("\n")}\n`,
    });
  }

  /**
   * Where the line after a setting starts: past its value and a comment beside it. Comments below belong to
   * what follows, unless they are indented as part of a group.
   */
  private end(pair: Pair): number {
    const node = pair.value as Node | null;
    if ((isMap(node) || isSeq(node)) && !node.flow) {
      const last = node.items.at(-1);
      const end = isMap(node) ? this.end(last as Pair) : this.lineAfter(rangeOf(last)[1]);
      const note = new RegExp(`(?:[ \\t]*\\r?\\n)*[ ]{${this.column(rangeOf(pair.key)[0]) + 1},}#`, "y");
      let at = end;
      for (note.lastIndex = at; note.test(this.text); note.lastIndex = at)
        at = this.lineAfter(note.lastIndex);
      return at;
    }
    const [from, to] = rangeOf(node ?? pair.key);
    if (!isScalar(node) || (node.type !== "BLOCK_FOLDED" && node.type !== "BLOCK_LITERAL")) {
      return this.lineAfter(to);
    }
    // The blank lines below a block of text belong to it in YAML, but are spacing to the person.
    return this.lineAfter(from + this.text.slice(from, to).trimEnd().length);
  }

  private lineStart(offset: number): number {
    return offset === 0 ? 0 : this.text.lastIndexOf("\n", offset - 1) + 1;
  }

  private lineAfter(offset: number): number {
    const at = this.text.indexOf("\n", offset);
    return at < 0 ? this.text.length : at + 1;
  }

  private column(offset: number): number {
    return offset - this.lineStart(offset);
  }
}

const nameOf = (pair: Pair): string => String(isScalar(pair.key) ? pair.key.value : "");

/** What makes an entry the same one under another name. */
function textOf(entry: Value | undefined): Value | undefined {
  return entry instanceof Map ? (entry.get("do") ?? entry.get("confirm") ?? entry.get("label")) : undefined;
}

/**
 * New name → old name, for entries that say the same under another name, or took another name in the same
 * place. Without this they are one gone and one added, and the comments in them go too.
 */
function renames(old: Group, next: Group): Map<string, string> {
  const out = new Map<string, string>();
  const gone = new Set([...old.keys()].filter((name) => !next.has(name)));
  const come = [...next.keys()].filter((name) => !old.has(name));
  const pair = (name: string, was: string | undefined) => {
    if (was !== undefined && !out.has(name) && gone.delete(was)) out.set(name, was);
  };
  for (const name of come) {
    const text = textOf(next.get(name));
    pair(name, text === undefined ? undefined : [...gone].find((was) => textOf(old.get(was)) === text));
  }
  const places = old.size === next.size ? [...old.keys()] : [];
  for (const name of come) pair(name, places[[...next.keys()].indexOf(name)]);
  return out;
}

/** The comments in a piece of the file. A `#` inside a value is not one. */
function comments(piece: string): string[] {
  const out: string[] = [];
  let previous = "";
  // The lexer puts \x1f before every value.
  for (const token of new Lexer().lex(piece)) {
    if (token.startsWith("#") && previous !== "\x1f") out.push(token.trimEnd());
    previous = token;
  }
  return out;
}

const renderAll = (settings: Group, indent: number, unit: number, oneLine = false): string[] =>
  [...settings].flatMap(([name, value]) => render(name, value, indent, unit, oneLine));

/** One setting as lines, laid out as in the examples of docs/编排流程.md. */
function render(name: string, value: Value, indent: number, unit: number, oneLine: boolean): string[] {
  const start = `${" ".repeat(indent)}${name}:`;
  if (value instanceof Map && !oneLine && name !== "redo") {
    return [start, ...renderAll(value, indent + unit, unit, indent === 0 && name === "inputs")];
  }
  if (typeof value === "string" && value.includes("\n") && !CONTROL.test(value)) {
    return [`${start} |-`, ...value.split("\n").map((row) => row && " ".repeat(indent + unit) + row)];
  }
  return [`${start} ${inline(value)}`];
}

// biome-ignore lint/suspicious/noControlCharactersInRegex: these are the ones a block of text can't hold
const CONTROL = /[\x00-\x08\x0b-\x1f\x7f\x85\u2028\u2029]/;

/** A value on one line. `flow`: inside brackets, where a comma ends it too. */
function inline(value: Value, flow = false): string {
  if (value instanceof Map) {
    return `{ ${[...value].map(([name, v]) => `${name}: ${inline(v, true)}`).join(", ")} }`;
  }
  if (Array.isArray(value)) {
    const items = value.map((item) => inline(item, true));
    return items.length === 1 ? inline(value[0] as string, flow) : `[${items.join(", ")}]`;
  }
  // In these the library's answer takes several lines, or is the mark between two files.
  if (typeof value === "string" && /\n|^(?:---|\.\.\.)$/.test(value)) return JSON.stringify(value);
  const text = stringify(flow ? [value] : value, { lineWidth: 0, collectionStyle: "flow" }).trimEnd();
  return flow ? text.slice(1, -1).trim() : text;
}
