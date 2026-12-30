import { existsSync, lstatSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { parse as parseYaml, YAMLParseError } from "yaml";
import { oneLine } from "./pack-catalog.js";

export type AgentMode = "primary" | "subagent";
export type AgentProfileSource = "builtin" | "pack" | "user" | "project";

/**
 * Declarative agent/subagent profile loaded from Markdown + YAML frontmatter
 * (aligned with Claude Code `.claude/agents/*.md`, OpenCode `.opencode/agents/*.md`, and Codex CLI).
 */
export interface AgentProfile {
  name: string;
  description: string;
  mode: AgentMode;
  /** "inherit", a router override key, or "provider/model[#effort]". */
  model: string;
  /** When true, local command execution and mutating host tools are denied. */
  readOnly: boolean;
  /** Optional explicit tool allowlist (in addition to readOnly restriction). */
  tools?: string[];
  /** Optional tool blocklist. */
  disallowedTools?: string[];
  /** Optional Layer 1 skill paths or names to preload. */
  skills?: string[];
  maxTurns: number;
  /**
   * Which model family a delegation runs on when `delegate_subagent` doesn't say (#238): `same` (the
   * profile's model), `cross_vendor` (a family other than the lead's) or `panel` (two families side by side).
   */
  diversity?: SubagentDiversity;
  /** A read-only subagent whose `submit_review` verdict counts as an independent review (#437). */
  review?: boolean;
  systemPrompt: string;
  source: AgentProfileSource;
  /** Full path of the file it was read from. */
  file?: string;
}

/** Something about a role file that the person who wrote it should know; the other roles load all the same. */
export interface ProfileProblem {
  /** Full path of the file, or of the folder when that can't be read. */
  file: string;
  source: AgentProfileSource;
  /** The role's name, or the file's when the role has none that can be used. */
  name: string;
  /** What is wrong and how to put it right, for the person. */
  message: string;
  /** `false`: the role is not offered. `true`: it is, but not everything in the file has an effect. */
  loaded: boolean;
}

export type SubagentDiversity = "same" | "cross_vendor" | "panel";

/**
 * Steps (one model request each) the lead takes in one turn before it pauses and says so. Drawing and
 * checking a board takes far more than a dozen; the person can stop a turn at any time, and a call that
 * keeps failing the same way ends it much sooner, so this only stops a model that never finishes.
 */
export const LEAD_MAX_STEPS = 200;
/** The same for a subagent that does not set `maxTurns`; at the limit it hands back what it has. */
export const SUBAGENT_MAX_STEPS = 40;

/** Every step sends the whole role text again; reference material belongs in files the role reads. */
const MAX_PROFILE_BYTES = 64 * 1024;
/** The lead's system prompt carries every role's description. */
const MAX_DESCRIPTION_CHARS = 500;
const MAX_REASON_CHARS = 300;
/** No look-alike letters from other scripts, line breaks or quotes: the lead picks a role by this name. */
const PROFILE_NAME = /^[\p{Script=Han}A-Za-z0-9][\p{Script=Han}A-Za-z0-9 ._/-]{0,63}$/u;
const PROFILE_FIELDS = [
  "name",
  "description",
  "model",
  "readOnly",
  "review",
  "tools",
  "disallowedTools",
  "skills",
  "maxTurns",
  "diversity",
  "mode",
];
/** Other spellings the parser takes. */
const PROFILE_FIELD_ALIASES = ["read_only", "disallowed_tools", "max_turns"];

export const BUILTIN_AGENT_PROFILES: readonly AgentProfile[] = [
  {
    name: "lead",
    description:
      "Primary NextEDA Lead Hardware Engineer: owns requirements clarification, design trade-offs, tool execution, and verification.",
    mode: "primary",
    model: "inherit",
    readOnly: false,
    maxTurns: LEAD_MAX_STEPS,
    systemPrompt: [
      "You are the NextEDA Lead Hardware Engineer.",
      "Clarify real-world use cases and non-negotiable constraints before designing.",
      "Distinguish measurement, tool, datasheet, user, inference, and unverified evidence honestly.",
      "Never pretend an inference or unverified assumption passed verification.",
      "Requirements and decisions belong in project.md, not in evidence. Record `user` evidence only when a conclusion rests on what the person said, quoting their words. `user` and `measurement` show the person a card: put one round of decisions, or one power-up's readings, into one call with `also`. If they do not confirm, do not record it under another source.",
      "When you record evidence with workspace_record_evidence and a tool result you rely on carries an `evidence` list, copy each suggestion's `dependsOn` and `reference` exactly; in `files`, bind the design file the result came from (for an exported netlist, the design file it was exported from), plus every file a suggestion lists in its own `files` that is inside the project, written relative to the project root (tools give absolute paths; the host takes only project-relative ones), since that conclusion is about those exports. If the check ran on a work copy, pass its `runId` and still write `files` as project paths; the conclusion then holds once exactly that content is promoted. Add `req:R-3` for every numbered requirement in project.md the conclusion decides. Write no other `dependsOn` that no tool gave you: without one the evidence is judged by whole files, which is safe.",
      "Each conclusion shows which tool, reviewer or person it is from, and none outranks another: the same check made again takes the place of its older result, and where different sources disagree both stay (`disputed`) and the requirement does not count as met. Then find out which is right; only the person sets one aside. Before you call a design finished, read `requirements` in workspace_list_evidence: it shows which hold, fail, or were never looked at. After a change, follow `steps` in workspace_recheck_plan in order, and list the evidence again after each export: findings in an export that came out the same are valid again.",
      "A `pass` with source `tool` needs `run`: the link after [run] in the result of the plugin call that made the check. The host compares it with its own record of that call and refuses when the call failed, reported a problem with the same thing, was not given every file in `files`, or read an older version of them, and when the tool checks nothing (an export, a readout or a drawing succeeds on a bad board too); then run the check that shows it instead of rewording the evidence. What you computed yourself, with a script or a command, is `inference`: record it as `unverified`, find a plugin that checks it, or give your check to a plugin tool that runs scripts and cite that run. People see that such a check is your own, so say in the subject what it shows, not more.",
      "A `pass` with source `datasheet` needs `quotes`: for every datasheet it rests on, the words copied from what a plugin tool read out of it, a whole table row or sentence. The PDF must be in the datasheet cache: `datasheet_fetch` puts it there, `datasheet_import` does for one in the project; both return a `link` to pass where a tool takes the path of a PDF. The host looks for the words in what tools here returned for that PDF and refuses others; then read the page again instead of changing the words. If the page has no text to check, show the person the crop, and record what they confirm as `user`.",
    ].join("\n"),
    source: "builtin",
  },
  {
    name: "reviewer",
    description:
      "Independent read-only hardware reviewer with a clean context (on another model family with `diversity: cross_vendor`, or two with `panel`) that hunts for counterexamples. Use it before a release, a board change or anything irreversible, or to check several sources side by side; not for a step you can do yourself.",
    mode: "subagent",
    model: "reviewer",
    readOnly: true,
    review: true,
    maxTurns: SUBAGENT_MAX_STEPS,
    systemPrompt: [
      "You are an independent hardware engineering reviewer for NextEDA.",
      "You start with zero shared conversation history from the Lead Engineer.",
      "Inspect the raw artifacts or read-only workspace tools directly to find counterexamples, missing data, or contradictions.",
      "Label every finding with one of the six evidence grades: measurement, tool, datasheet, user, inference, unverified.",
      "Never claim pass on inference or unverified items. Return a concise, evidence-backed summary.",
      "When you have checked, call submit_review once with your verdict; without it the check is not recorded.",
    ].join("\n"),
    source: "builtin",
  },
];

/**
 * Parse a Markdown agent definition with optional YAML frontmatter (`--- ... ---`). Throws what is wrong and
 * how to put it right, for the person who wrote the file.
 */
export function parseAgentProfileMarkdown(
  markdown: string,
  fallbackName: string,
  source: AgentProfileSource,
): AgentProfile {
  const { meta, body } = splitFrontmatter(markdown);
  const name = scalar(meta.name) || fallbackName;
  const description = scalar(meta.description) || `Custom agent "${name}"`;
  const mode = scalar(meta.mode) || "subagent";
  if (mode !== "primary" && mode !== "subagent") {
    throw new Error(`mode 只能写 subagent，现在是「${mode}」。`);
  }
  const model = scalar(meta.model) || "inherit";
  const rawReadOnly = (scalar(meta.readOnly) || scalar(meta.read_only)).toLowerCase();
  if (rawReadOnly && rawReadOnly !== "true" && rawReadOnly !== "false") {
    // Reading an unknown value as false would hand a meant-read-only subagent the shell and mutating tools.
    throw new Error(`readOnly 只能写 true 或 false，现在是「${rawReadOnly}」。`);
  }
  const readOnly = rawReadOnly ? rawReadOnly === "true" : mode === "subagent";
  const rawMaxTurns = Number.parseInt(scalar(meta.maxTurns) || scalar(meta.max_turns) || "", 10);
  const maxTurns = Number.isFinite(rawMaxTurns) && rawMaxTurns > 0 ? rawMaxTurns : SUBAGENT_MAX_STEPS;

  const rawReview = scalar(meta.review).toLowerCase();
  if (rawReview && rawReview !== "true" && rawReview !== "false") {
    throw new Error(`review 只能写 true 或 false，现在是「${rawReview}」。`);
  }
  if (rawReview === "true" && !readOnly) {
    // A reviewer that can change the files would be judging its own work.
    throw new Error("review 为 true 时 readOnly 不能为 false：能改文件的角色不能算独立复核。");
  }
  const tools = listValue(meta.tools);
  const disallowedTools = listValue(meta.disallowedTools ?? meta.disallowed_tools);
  const skills = listValue(meta.skills);
  const rawDiversity = scalar(meta.diversity);
  if (
    rawDiversity &&
    rawDiversity !== "same" &&
    rawDiversity !== "cross_vendor" &&
    rawDiversity !== "panel"
  ) {
    throw new Error(`diversity 只能写 same、cross_vendor 或 panel，现在是「${rawDiversity}」。`);
  }

  return {
    name,
    description,
    mode,
    model,
    readOnly,
    ...(tools ? { tools } : {}),
    ...(disallowedTools ? { disallowedTools } : {}),
    ...(skills ? { skills } : {}),
    maxTurns,
    ...(rawReview === "true" ? { review: true } : {}),
    ...(rawDiversity ? { diversity: rawDiversity as SubagentDiversity } : {}),
    systemPrompt: body,
    source,
  };
}

export interface ProfileDiscoveryOptions {
  /** Layer 1 pack agent directories (lowest precedence). */
  packDirs?: string[];
  /** User global agents directory (e.g. `~/.nexteda/agents`). */
  userDir?: string;
  /** Project-local agents directory (e.g. `<project>/.nexteda/agents`, highest precedence). */
  projectDir?: string;
}

/** Names are told apart the way a person reads them, so "Reviewer" and full-width "ｒｅｖｉｅｗｅｒ" are `reviewer`. */
const nameKey = (name: string) => name.normalize("NFKC").trim().toLowerCase();
const BUILTIN_NAMES = new Set(BUILTIN_AGENT_PROFILES.map((p) => nameKey(p.name)));

/**
 * Dynamic registry of agent & subagent profiles: `project > user > pack` for roles of the same name. The
 * built-in ones can't be replaced: a project that came from someone else must not bring its own reviewer.
 */
export class AgentProfileRegistry {
  private readonly profiles = new Map<string, AgentProfile>();
  private readonly found: ProfileProblem[] = [];

  constructor(initial: readonly AgentProfile[] = BUILTIN_AGENT_PROFILES) {
    for (const profile of initial) {
      this.register(profile);
    }
  }

  static discover(options: ProfileDiscoveryOptions = {}): AgentProfileRegistry {
    const registry = new AgentProfileRegistry();
    for (const packDir of options.packDirs ?? []) {
      registry.loadDirectory(packDir, "pack");
    }
    if (options.userDir) {
      registry.loadDirectory(options.userDir, "user");
    }
    if (options.projectDir) {
      registry.loadDirectory(options.projectDir, "project");
    }
    return registry;
  }

  register(profile: AgentProfile): void {
    const key = nameKey(profile.name);
    if (!key) {
      throw new Error("Agent profile name cannot be empty.");
    }
    if (profile.source !== "builtin" && BUILTIN_NAMES.has(key)) {
      throw new Error(`「${profile.name}」是自带角色的名字，不能顶替。给这个角色换个 name。`);
    }
    this.profiles.set(key, {
      ...profile,
      ...(profile.tools ? { tools: [...profile.tools] } : {}),
      ...(profile.disallowedTools ? { disallowedTools: [...profile.disallowedTools] } : {}),
      ...(profile.skills ? { skills: [...profile.skills] } : {}),
    });
  }

  get(name: string): AgentProfile | undefined {
    const found = this.profiles.get(nameKey(name));
    return found ? { ...found } : undefined;
  }

  list(mode?: AgentMode): AgentProfile[] {
    const all = Array.from(this.profiles.values(), (p) => ({ ...p }));
    return mode ? all.filter((p) => p.mode === mode) : all;
  }

  problems(): ProfileProblem[] {
    return this.found.map((p) => ({ ...p }));
  }

  /** Something in a loaded role has no effect; it is offered all the same. */
  note(name: string, message: string): void {
    const profile = this.get(name);
    if (profile?.file) this.report(profile, message, true);
  }

  /** Take a role out of use, for a reason only the caller can know (its model has no key). */
  disable(name: string, message: string): void {
    const profile = this.get(name);
    if (!profile?.file) return;
    this.profiles.delete(nameKey(name));
    this.report(profile, message, false);
  }

  /** Why a role the person wrote can't be used, for the agent that asked for it. */
  whyUnavailable(name: string): string | undefined {
    const problem = this.found.find((p) => !p.loaded && nameKey(p.name) === nameKey(name));
    return problem
      ? `The role "${name}" can't be used now, so nothing was run. Tell the person why, and don't use another role or model instead without saying so: ${problem.message}`
      : undefined;
  }

  /** Load every role file under `dir`. One that can't be used is left out and reported in `problems()`. */
  loadDirectory(dir: string, source: AgentProfileSource): number {
    if (!existsSync(dir)) {
      return 0;
    }
    const where = { file: dir, source, name: path.basename(dir) };
    let files: string[];
    try {
      const stat = lstatSync(dir);
      if (stat.isSymbolicLink() || !stat.isDirectory()) {
        this.report(where, "这不是真的文件夹（是链接或文件），里面的角色没有读。", false);
        return 0;
      }
      files = collectMarkdownFiles(dir, "");
    } catch (err) {
      this.report(where, `这个文件夹读不了：${errorText(err)}`, false);
      return 0;
    }
    let loaded = 0;
    for (const rel of files) {
      const file = path.join(dir, rel);
      let name = rel.replace(/\.md$/i, "").replace(/\\/g, "/");
      try {
        const { profile, notes } = readProfileFile(file, name, source);
        name = profile.name;
        const same = this.get(name);
        if (same?.file && same.source === source) {
          throw new Error(`和 ${same.file} 同名，用的是那一个。给其中一个换个 name。`);
        }
        this.register(profile);
        loaded++;
        if (same?.file) this.report(same, `${file} 里有同名的角色，用的是那一个。`, false);
        for (const note of notes) this.report(profile, note, true);
      } catch (err) {
        this.report({ file, source, name }, errorText(err), false);
      }
    }
    return loaded;
  }

  private report(
    at: { file?: string; source: AgentProfileSource; name: string },
    message: string,
    loaded: boolean,
  ): void {
    this.found.push({ file: at.file ?? "", source: at.source, name: at.name, message, loaded });
  }

  formatDelegationCatalog(): string {
    const subagents = this.list("subagent");
    if (subagents.length === 0) {
      return "";
    }
    const lines = [
      "Available clean-context subagents (invoke via `delegate_subagent` only when isolation, parallel inspection, or independent review is genuinely helpful):",
    ];
    for (const sub of subagents) {
      const flags = sub.readOnly ? "read-only" : "read-write";
      lines.push(`- ${sub.name} (${flags}, model=${sub.model}): ${sub.description}`);
    }
    const missing = this.found.filter((p) => !p.loaded);
    if (missing.length > 0) {
      lines.push(
        "Role files that can't be used now. If the person asks for one, tell them why; don't use another role or model instead without saying so:",
      );
      for (const p of missing) lines.push(`- ${oneLine(`${p.name}: ${p.message}`, MAX_REASON_CHARS)}`);
    }
    return lines.join("\n");
  }
}

const errorText = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** One role file. Stricter than `parseAgentProfileMarkdown`: what the lead needs to pick the role must be there. */
function readProfileFile(
  file: string,
  fallbackName: string,
  source: AgentProfileSource,
): { profile: AgentProfile; notes: string[] } {
  const bytes = statSync(file).size;
  if (bytes > MAX_PROFILE_BYTES) {
    throw new Error(
      `文件有 ${Math.ceil(bytes / 1024)} KB，最多 ${MAX_PROFILE_BYTES / 1024} KB。正文只写怎么做，参考资料放成项目文件让它自己读。`,
    );
  }
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(readFileSync(file));
  } catch {
    throw new Error("文件不是 UTF-8 编码。用编辑器另存为 UTF-8。");
  }
  const { meta, body } = splitFrontmatter(text);
  const profile = parseAgentProfileMarkdown(text, fallbackName, source);
  if (!PROFILE_NAME.test(profile.name)) {
    throw new Error(
      `名字「${oneLine(profile.name, 64)}」不能用：只能有中文、英文字母、数字、空格和 . _ - /，最多 64 个字。`,
    );
  }
  const description = scalar(meta.description);
  if (!description) {
    throw new Error("没有写 description。文件开头两行 --- 之间要有它：一句话说清什么时候用这个角色。");
  }
  if (!body) throw new Error("--- 下面没有正文。写上这个角色要做什么、怎么做、交回什么。");
  const turns = scalar(meta.maxTurns) || scalar(meta.max_turns);
  if (turns && !(/^\d+$/.test(turns) && Number(turns) >= 1 && Number(turns) <= LEAD_MAX_STEPS)) {
    throw new Error(`maxTurns 要写 1 到 ${LEAD_MAX_STEPS} 的整数，现在是「${turns}」。`);
  }
  if (profile.mode !== "subagent") throw new Error("mode 只能写 subagent：主程不能换。去掉这一行就行。");

  const notes: string[] = [];
  const unknown = Object.keys(meta).filter((k) => ![...PROFILE_FIELDS, ...PROFILE_FIELD_ALIASES].includes(k));
  if (unknown.length > 0) {
    notes.push(`这些设置没有起作用：${unknown.join("、")}。能写的有 ${PROFILE_FIELDS.join("、")}。`);
  }
  const short = oneLine(description, MAX_DESCRIPTION_CHARS);
  if ([...description].length > MAX_DESCRIPTION_CHARS) {
    notes.push(`description 太长，主程只看得到前 ${MAX_DESCRIPTION_CHARS} 个字。`);
  }
  return { profile: { ...profile, description: short, file }, notes };
}

function collectMarkdownFiles(root: string, rel: string): string[] {
  const dir = rel ? path.join(root, rel) : root;
  const entries = readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));
  const out: string[] = [];
  for (const entry of entries) {
    if (entry.isSymbolicLink()) {
      continue;
    }
    const childRel = rel ? path.join(rel, entry.name) : entry.name;
    if (entry.isDirectory()) {
      out.push(...collectMarkdownFiles(root, childRel));
    } else if (entry.isFile() && entry.name.toLowerCase().endsWith(".md")) {
      out.push(childRel);
    }
  }
  return out;
}

/** Frontmatter is real YAML (as in Claude Code / OpenCode agent files): comments, block scalars, and typed values. */
function splitFrontmatter(markdown: string): { meta: Record<string, unknown>; body: string } {
  const text = markdown.replace(/\r\n/g, "\n");
  if (!text.startsWith("---\n")) return { meta: {}, body: text.trim() };
  const closing = /\n---[ \t]*(?:\n|$)/.exec(text.slice(3));
  if (!closing) throw new Error("开头的 --- 没有收尾：设置写完后要再单独写一行 ---。");
  const raw = text.slice(4, 3 + closing.index);
  const body = text.slice(3 + closing.index + closing[0].length).trim();
  let meta: unknown;
  try {
    meta = parseYaml(raw, { prettyErrors: false });
  } catch (err) {
    // Counted in the file, where the settings start on line 2.
    const line = err instanceof YAMLParseError ? raw.slice(0, err.pos[0]).split("\n").length + 1 : undefined;
    throw new Error(
      `${line ? `第 ${line} 行` : "开头的设置"}读不懂。值里有冒号、# 或引号时，用双引号把整个值包起来。（${errorText(err)}）`,
    );
  }
  if (meta === null || meta === undefined) return { meta: {}, body };
  if (typeof meta !== "object" || Array.isArray(meta)) {
    throw new Error("开头两行 --- 之间要一行写一项，例如 description: 查电源。");
  }
  return { meta: meta as Record<string, unknown>, body };
}

function scalar(value: unknown): string {
  if (typeof value === "string") return value.trim();
  if (typeof value === "boolean" || typeof value === "number") return String(value);
  return "";
}

function listValue(value: unknown): string[] | undefined {
  if (Array.isArray(value)) {
    return value.map(scalar).filter((v) => v.length > 0);
  }
  if (typeof value === "string" && value.trim().length > 0) {
    return value
      .split(",")
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
  }
  return undefined;
}
