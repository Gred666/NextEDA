import { existsSync, lstatSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { parse as parseYaml } from "yaml";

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
      "When you record evidence with workspace_record_evidence and a tool result you rely on carries an `evidence` list, copy each suggestion's `dependsOn` and `reference` exactly; in `files`, bind the design file the result came from (for an exported netlist, the design file it was exported from), plus every file a suggestion lists in its own `files` that is inside the project, written relative to the project root (tools give absolute paths; the host takes only project-relative ones), since that conclusion is about those exports. If the check ran on a work copy, pass its `runId` and still write `files` as project paths; the conclusion then holds once exactly that content is promoted. Never write a `dependsOn` that no tool gave you: without one the evidence is judged by whole files, which is safe.",
      "A `pass` with source `tool` needs `run`: the link after [run] in the result of the plugin call that made the check. The host compares it with its own record of that call and refuses when the call failed, reported a problem with the same thing, or read an older version of the files; then run the check again instead of rewording the evidence. What you computed yourself, with a script or a command, is `inference`: record it as `unverified`, or find a plugin that checks it.",
      "A `pass` with source `datasheet` needs `quotes`: for every datasheet it rests on, the page of the PDF (counted from 1, not the number printed on it) and the words copied from `datasheet_read_text`, a whole table row or sentence. The PDF must be in the datasheet cache: `datasheet_fetch` puts it there, `datasheet_import` does for one in the project. The host reads that page itself and refuses words that are not on it; then read the page again instead of changing the words. If the page has no text to check, show the person the crop, and record what they confirm as `user`.",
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
 * Parse a Markdown agent definition with optional YAML frontmatter (`--- ... ---`).
 */
export function parseAgentProfileMarkdown(
  markdown: string,
  fallbackName: string,
  source: AgentProfileSource,
): AgentProfile {
  const normalized = markdown.replace(/\r\n/g, "\n");
  let meta: Record<string, unknown> = {};
  let body = normalized.trim();

  if (normalized.startsWith("---\n")) {
    const closingMatch = /\n---(?:\n|$)/.exec(normalized.slice(3));
    if (closingMatch) {
      const endIdx = 3 + closingMatch.index;
      const frontmatter = normalized.slice(4, endIdx);
      meta = parseFrontmatter(frontmatter, fallbackName);
      body = normalized.slice(endIdx + closingMatch[0].length).trim();
    }
  }

  const name = scalar(meta.name) || fallbackName;
  const description = scalar(meta.description) || `Custom agent "${name}"`;
  const rawMode = scalar(meta.mode);
  const mode: AgentMode = rawMode === "primary" ? "primary" : "subagent";
  const model = scalar(meta.model) || "inherit";
  const rawReadOnly = (scalar(meta.readOnly) || scalar(meta.read_only)).toLowerCase();
  if (rawReadOnly && rawReadOnly !== "true" && rawReadOnly !== "false") {
    // Reading an unknown value as false would hand a meant-read-only subagent the shell and mutating tools.
    throw new Error(`Agent profile "${fallbackName}" readOnly must be true or false, got "${rawReadOnly}".`);
  }
  const readOnly = rawReadOnly ? rawReadOnly === "true" : mode === "subagent";
  const rawMaxTurns = Number.parseInt(scalar(meta.maxTurns) || scalar(meta.max_turns) || "", 10);
  const maxTurns = Number.isFinite(rawMaxTurns) && rawMaxTurns > 0 ? rawMaxTurns : SUBAGENT_MAX_STEPS;

  const rawReview = scalar(meta.review).toLowerCase();
  if (rawReview && rawReview !== "true" && rawReview !== "false") {
    throw new Error(`Agent profile "${fallbackName}" review must be true or false, got "${rawReview}".`);
  }
  if (rawReview === "true" && !readOnly) {
    // A reviewer that can change the files would be judging its own work.
    throw new Error(`Agent profile "${fallbackName}" review needs readOnly.`);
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
    throw new Error(
      `Agent profile "${fallbackName}" diversity must be same, cross_vendor or panel, got "${rawDiversity}".`,
    );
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
  /** Layer 1 pack agent directories (lowest file precedence). */
  packDirs?: string[];
  /** User global agents directory (e.g. `~/.nexteda/agents`). */
  userDir?: string;
  /** Project-local agents directory (e.g. `<project>/.nexteda/agents`, highest precedence). */
  projectDir?: string;
}

/**
 * Dynamic registry of agent & subagent profiles with strict override precedence:
 *   project > user > pack > builtin
 */
export class AgentProfileRegistry {
  private readonly profiles = new Map<string, AgentProfile>();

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
    if (!profile.name.trim()) {
      throw new Error("Agent profile name cannot be empty.");
    }
    this.profiles.set(profile.name, {
      ...profile,
      ...(profile.tools ? { tools: [...profile.tools] } : {}),
      ...(profile.disallowedTools ? { disallowedTools: [...profile.disallowedTools] } : {}),
      ...(profile.skills ? { skills: [...profile.skills] } : {}),
    });
  }

  get(name: string): AgentProfile | undefined {
    const found = this.profiles.get(name);
    return found ? { ...found } : undefined;
  }

  list(mode?: AgentMode): AgentProfile[] {
    const all = Array.from(this.profiles.values(), (p) => ({ ...p }));
    return mode ? all.filter((p) => p.mode === mode) : all;
  }

  loadDirectory(dir: string, source: AgentProfileSource): number {
    if (!existsSync(dir)) {
      return 0;
    }
    const stat = lstatSync(dir);
    if (stat.isSymbolicLink() || !stat.isDirectory()) {
      return 0;
    }
    const files = collectMarkdownFiles(dir, "");
    for (const rel of files) {
      const fullPath = path.join(dir, rel);
      const raw = readFileSync(fullPath, "utf8");
      const fallbackName = rel.replace(/\.md$/i, "").replace(/\\/g, "/");
      const profile = parseAgentProfileMarkdown(raw, fallbackName, source);
      this.register(profile);
    }
    return files.length;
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
    return lines.join("\n");
  }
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
function parseFrontmatter(raw: string, profileName: string): Record<string, unknown> {
  let parsed: unknown;
  try {
    parsed = parseYaml(raw);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new Error(`Invalid YAML frontmatter in agent profile "${profileName}": ${msg}`);
  }
  if (parsed === null || parsed === undefined) {
    return {};
  }
  if (typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`Agent profile "${profileName}" frontmatter must be a YAML mapping.`);
  }
  return parsed as Record<string, unknown>;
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
