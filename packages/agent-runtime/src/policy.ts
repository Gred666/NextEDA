/**
 * What asks the person first, and the untrusted/readonly project lock.
 *
 * Commands ask before they write the original EDA project, send something out, or order, pay or sign
 * in. Changing ordinary files asks too, except where Windows' access rules already hold the command
 * (`guarded`, `docs/命令护栏.md`): those protect NextEDA's records and keys but not the project, so
 * whatever may take the project with it still asks there.
 *
 * SECURITY BOUNDARY NOTE (verified empirically in 2026-12-14 audit E7):
 * - Command-string regex classification (`classifyCommand`) is a convenience guardrail for
 *   trusted repositories to reduce accidental side effects — it is NOT a security boundary.
 * - Real hard boundaries are enforced by:
 *   1. `untrustedReadonlyMode`: completely removes/disables local shell execution, routing
 *      all code/design inspection through host `workspace_list_files` / `workspace_read_file`.
 *   2. Rust `nexteda-host`: single-writer lock, handover baton (`user_editing` blocks scripts),
 *      scoped workcopy + `promote_workcopy(runId, expectedEpoch)`, and 6-grade provenance.
 */

import type { ToolAnnotations } from "./models/types.js";

export type SideEffectCategory =
  | "native_eda_write"
  | "external_network_upload"
  | "destructive_file_op"
  /** A confirmation the host asked for that has no category here: ask neutrally. */
  | "host_confirmation"
  | "account_order_payment";

export interface DecisionCardRequest {
  category: SideEffectCategory;
  action: string;
  summary: string;
  approvalEpoch?: number;
  /**
   * Opaque data for whatever shows the card (never sent to the model, never read by the policy):
   * the desktop puts the semantic diff and before/after renders of a change here.
   */
  attachment?: unknown;
}

export interface ApprovalDecision {
  approved: boolean;
  reason?: string;
}

/**
 * `options.signal` aborts when whoever asked withdraws the question (the host's review window ran
 * out), so the card can be closed instead of waiting for an answer nobody needs.
 */
export type ApprovalHandler = (
  request: DecisionCardRequest,
  options?: { signal?: AbortSignal },
) => Promise<ApprovalDecision>;

export interface PolicyEvaluation {
  allowed: boolean;
  requiresApproval?: SideEffectCategory;
  blockedReason?: string;
}

const NETWORK_SHELL_RE =
  /\b(?:curl|wget|Invoke-WebRequest|Invoke-RestMethod|scp|sftp|rsync|ftp|gh\s+pr|git\s+push|npm\s+publish|twine\s+upload)\b|(?:^|[;&|(\n]|\/[ck]\s+)\s*(?:iwr|irm)\s+/i;
const NETWORK_SCRIPT_API_RE =
  /\b(?:urllib|aiohttp|http\.client)\b|\b(?:requests\.(?:get|post|put|delete|patch|request)|httpx\.[a-z]+)\b|\b(?:fetch|https?\.request|socket\.(?:create_connection|connect)|net\.connect)\s*\(/i;
const DESTRUCTIVE_SHORT_SHELL_RE = /(?:^|[;&|(\n]|\/[ck]\s+)\s*(?:rm|ri|sc|ni|unlink|del|erase|tee)\s+/i;
const DESTRUCTIVE_SHELL_RE = /\b(?:rmdir|git\s+reset\s+--hard|git\s+clean\s+-[a-z]*f|format-volume)\b/i;
const DESTRUCTIVE_SCRIPT_API_RE =
  /\b(?:Remove-Item|Set-Content|Add-Content|Out-File|shutil\.rmtree|os\.(?:remove|unlink))\b|\b(?:pathlib\.)?Path\([^)]*\)\.(?:unlink|write_text|write_bytes)\b|\b(?:fs|require\s*\([^)]*fs[^)]*\))\.(?:rm|rmSync|unlink|unlinkSync|writeFile|writeFileSync)\b/i;
const ORDER_PAYMENT_RE =
  /\b(?:place[-_ ]?order|jlcpcb[-_ ]?order|lcsc[-_ ]?cart|sign[-_ ]?in)\b|\b(?:gh|npm|docker|aws|az|gcloud)\s+login\b|--pay\b|\b(?:cart|order|fab|pcb|bom)\S*\s+checkout\b/i;
const NATIVE_EDA_CLI_RE = /\b(?:lceda-pro|easyeda-pro|kicad-cli)\b/i;
const NATIVE_EDA_CLI_WRITE_VERB_RE = /\b(?:invoke|edit|apply|modify|save|write)\b/i;
const NATIVE_EDA_DIRECT_RE = /\b(?:jlceda_apply|eda_apply|write_back)\b/i;
const NATIVE_EDA_FILE_EXT_RE = /\.(?:eprj3|epro|kicad_pcb|kicad_sch)\b/i;
const NATIVE_EDA_FILE_WRITE_VERB_RE =
  />>?|\b(?:write|writeFile|writeFileSync|save|edit|modify|rm|del|Remove-Item)\b/i;

/** Project files on disk: a JLCEDA project folder, its single-file forms and archives, and KiCad. */
const PROJECT_FILE_RE = /\.(?:eprj[23]?|epro2?|esch2?|epcb2?|epan2?|ecfg|kicad_[a-z]+)\b/i;
/** What changes, moves or deletes the file it is given. The short aliases count only where a command starts. */
const CHANGE_RE =
  /(?<![-\w])(?:(?:mv|move|ren|rename|new|rm|ri|remove|del|erase|unlink|truncate|appendfile|writefile)(?:-item|sync)?|os\.replace|delete|checkout|shred|write_(?:text|bytes)|createwritestream|(?:write|append)all\w+|(?:set|add|clear)-content|out-file|tee(?:-object)?|open(?:sync)?(?=\((?:[^()]|\([^()]*\))*["'][rbt]*[wax+][bt+]*\\?["']))(?![-\w.])|(?<=(?:^|[|;({"'])\s?)(?:sc|ac|ni|clc)\s|\s-delete\b/gi;
/** What follows such a verb when the file it is given is spelled out: ` -Path "b.txt"`, `("b.txt", "w")`. */
const SPELLED_OUT_RE =
  /^(?:\s+(?:-(?:literal|file)?path\s+|-encoding\s+\w+\s+|-force\s+|\/\w\s+)*["']?|\(r?["'](?=[^()]*,))[^\s"'$%()]*\.[a-z]\w*(?=["'\s;|,)}]|$)/i;
const REDIRECT_TO_PROJECT_RE = new RegExp(`>\\s*(?:"[^"]*|[^\\s"'|<>]*)${PROJECT_FILE_RE.source}`, "i");
const COPY_RE = /(?<![-\w])(?:cp|copy|xcopy)(?:-item|filesync|file|2)?(?![-\w.])/i;
const DEL_RE = /(?<![-\w])(?:del|erase)(?![-\w.])/i;
/** Version numbers are not extensions: `board-v1.0` is a folder. */
const EXTENSION_RE = /\.[a-z]\w*["']?$/i;

/**
 * Commands that only print or search, and git's that leave the files alone: the words given to them
 * delete nothing. Not `echo` into a pipe or a script. Only `"` quotes: to cmd `'` is a letter.
 */
const HARMLESS_RE =
  /(?<=^|[&|;(])\s?@?(?:echo\b(?![^&;(\n|>]*[|>])|(?:e?grep|rg|findstr|select-string|sls|git(?:\s+-c\s+\S+)*\s+(?:commit|log|grep|branch|tag))\b)(?:"[^"]*"|[^"^&|;()>\n])*/gim;

/** A word of a git command line, which may be quoted (`['git', 'reset']`). */
const gitWord = (word: string) => new RegExp(`(?<=[\\s"'])${word}(?=[\\s"')]|$)`, "i");
const GIT_RE = /\bgit\b/i;
/**
 * What can take the project with it without naming it: a statement matching every pattern of a row.
 * Separate patterns instead of one with gaps between the words, which would backtrack quadratically.
 */
const LOSES_PROJECT: RegExp[][] = [
  // Deleting a folder, or everything in one (`*`, `*.*`, but not `*.log`).
  [
    /(?<![-\w])(?:rm|ri|rd|rmdir|remove-item)(?:sync)?(?![-\w.])/i,
    /[\s"']--?[fvidq]*r[a-z]*\b|(?<=[\s"']|rd|dir|\/q)\/s\b|\brecursive\s*:|\*["']?(?=\s|$)/i,
    /^(?!.*\s--cached\b)/,
  ],
  [/\b(?:rmtree|rimraf|format-volume)\b|\bdirectory\]::delete\b/i],
  [/\brobocopy\b/i, /\/(?:mir|purge|move?)\b/i],
  // Deleting whatever a listing gives, unless it lists one kind of file (`*.log`).
  [
    /(?<![-\w])(?:rm|ri|del|erase|remove-item|remove|unlink)(?:sync)?(?![-\w.])|\s-delete\b|\.delete\(/i,
    /\b(?:get-childitem|gci|ls|find|listdir|scandir|r?glob|iterdir|walk|xargs|readdir(?:sync)?)\b/i,
    /^(?!.*\*\.[a-z])/i,
  ],
  [PROJECT_FILE_RE, /\bsed\b/i, /\s(?:-i|--in-place)/],
  // Git, where it drops work that was never committed. Plain `checkout`, `switch` and `stash pop` refuse to.
  [GIT_RE, gitWord("(?:reset|read-tree)"), gitWord("--(?:hard|merge|reset)")],
  [
    GIT_RE,
    gitWord("(?:clean|checkout|checkout-index|switch|remove|submodule)"),
    gitWord("(?:-(?=[a-z]*f)[a-z]+|--force|--discard-changes)"),
  ],
  [GIT_RE, gitWord("stash(?!\\s+(?:list|show|pop|apply)\\b)")],
  [GIT_RE, gitWord("restore"), /^(?!.*\s(?:--staged|-S)\b)|\s(?:--worktree|-W)\b/],
  [GIT_RE, gitWord("checkout"), gitWord("(?:--(?:ours|theirs)?|[.:*][^\\s\"']*|[^\\s\"']*[\\\\/])")],
  [GIT_RE, /\bcheckout\s+(?:-q\s+)?[^\s-]\S*\s+(?!\d?>)[\w"':*/.]/i],
];

/** The host's own tools. Everything else is judged by its annotations, whoever made it. */
const GATED_HOST_TOOLS: Record<string, SideEffectCategory> = {
  workspace_promote_workcopy: "native_eda_write",
  // Taking the baton back lets the agent overwrite the user's hand edits.
  workspace_reclaim_from_user: "native_eda_write",
  // From then on whatever that key signed counts as checked, in every project.
  workspace_confirm_signer: "native_eda_write",
};

const FALLBACK_READONLY_HOST_TOOLS = new Set([
  "workspace_status",
  "workspace_fingerprints",
  "workspace_list_files",
  "workspace_read_file",
  "workspace_diff_workcopy",
  "workspace_list_evidence",
  "workspace_recheck_plan",
  "workspace_audit_log",
  "plugins_list",
  "pack_read",
]);

/**
 * Strip quoted literal strings so benign text like `python -c "print('check payment rail')"`
 * does not false-positive on order/payment keywords while preserving unquoted CLI commands.
 */
function stripQuotedLiterals(command: string): string {
  let out = "";
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < command.length; i++) {
    const ch = command[i] as string;
    if (ch === "\\" && quote === '"') {
      i++;
      continue;
    }
    if (quote) {
      if (ch === quote) {
        quote = null;
        out += " ";
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      out += " ";
      continue;
    }
    out += ch;
  }
  return out;
}

/**
 * Detect unquoted shell output redirection (`>` / `>>`) targeting files while ignoring
 * comparisons/arrow functions inside quotes and benign stderr/null redirects (`2>&1`, `/dev/null`, `nul`).
 */
function hasShellOutputRedirection(command: string): boolean {
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < command.length; i++) {
    const ch = command[i];
    if (ch === "\\" && quote === '"') {
      i++;
      continue;
    }
    if (quote) {
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (ch === ">") {
      const prev = i > 0 ? command[i - 1] : "";
      if (prev === "=" || prev === "-") continue;
      let nextIdx = i + 1;
      if (command[nextIdx] === ">") nextIdx++;
      if (command[nextIdx] === "&") continue;
      const target =
        command
          .slice(nextIdx)
          .trimStart()
          .split(/[\s;&|]/)[0]
          ?.toLowerCase() ?? "";
      if (target && target !== "/dev/null" && target !== "nul") {
        return true;
      }
    }
  }
  return false;
}

function runsNativeEdaWrite(command: string, unquoted: string): boolean {
  return (
    NATIVE_EDA_DIRECT_RE.test(command) ||
    (NATIVE_EDA_CLI_RE.test(unquoted) && NATIVE_EDA_CLI_WRITE_VERB_RE.test(unquoted))
  );
}

/** A write verb before a project file. Two linear scans: one pattern would backtrack quadratically on repeated verbs. */
function writesProjectFile(command: string, projectFile: RegExp): boolean {
  const extMatch = projectFile.exec(command);
  return !!extMatch && NATIVE_EDA_FILE_WRITE_VERB_RE.test(command.slice(0, extMatch.index));
}

/** What `verb` is given in a statement, without its options. */
function pathsAfter(statement: string, verb: RegExp): string[] | null {
  const found = verb.exec(statement);
  if (!found) return null;
  const given = statement.slice(found.index + found[0].length).split(/[|)}]|\d?>/, 1)[0] ?? "";
  return (given.match(/"[^"]*"|[^\s"'(,]+/g) ?? []).filter((word) => !/^(?:-|\/-?\w)/.test(word));
}

/** `copy a b` and its like overwrite without asking, so what counts is a project file after the first path. */
function copiesOntoProject(statement: string): boolean {
  const paths = pathsAfter(statement, COPY_RE);
  return !!paths && paths.slice(1).some((word) => PROJECT_FILE_RE.test(word));
}

/** `del folder` empties it, and so does `del` at the end of a pipe. */
function emptiesFolder(statement: string): boolean {
  const paths = pathsAfter(statement, DEL_RE);
  return !!paths && (paths.length === 0 || paths.some((word) => !EXTENSION_RE.test(word)));
}

/**
 * Does it name a project file, and change either that or something it does not spell out? The name may
 * come first: `$p = "a.epro"; Remove-Item $p`. `type a.epro | Out-File b.txt` leaves the project alone.
 */
function changesNamedProject(part: string): boolean {
  if (!PROJECT_FILE_RE.test(part)) return false;
  const verbs = [...part.matchAll(CHANGE_RE)];
  return verbs.some((verb, i) => {
    const given = part.slice(verb.index + verb[0].length, verbs[i + 1]?.index).split(/[;|]/, 1)[0] ?? "";
    return PROJECT_FILE_RE.test(given) || !SPELLED_OUT_RE.test(given);
  });
}

/** May the command delete, overwrite or move away the original project? Quoted text counts: an inner shell runs it. */
function mayLoseProject(command: string): boolean {
  return command
    .replace(HARMLESS_RE, "")
    .split(/[&\n]|\|\|/)
    .some(
      (part) =>
        writesProjectFile(part, PROJECT_FILE_RE) ||
        REDIRECT_TO_PROJECT_RE.test(part) ||
        changesNamedProject(part) ||
        part
          .split(";")
          .some(
            (statement) =>
              copiesOntoProject(statement) ||
              emptiesFolder(statement) ||
              LOSES_PROJECT.some((row) => row.every((pattern) => pattern.test(statement))),
          ),
    );
}

export class PolicyEngine {
  private untrustedReadonlyMode: boolean;
  private readonly approvalHandler?: ApprovalHandler;
  private asking = 0;
  private askingSince = 0;
  private waitedMs = 0;

  constructor(options: { untrustedReadonlyMode?: boolean; approvalHandler?: ApprovalHandler } = {}) {
    this.untrustedReadonlyMode = options.untrustedReadonlyMode ?? false;
    this.approvalHandler = options.approvalHandler;
  }

  isUntrustedReadonly(): boolean {
    return this.untrustedReadonlyMode;
  }

  setUntrustedReadonly(enabled: boolean): void {
    this.untrustedReadonlyMode = enabled;
  }

  /** How long questions have been open to a person in all: a time limit on the agent's work leaves it out. */
  humanWaitMs(): number {
    return this.waitedMs + (this.asking > 0 ? performance.now() - this.askingSince : 0);
  }

  /**
   * Convenience side-effect classifier for trusted repos (NOT a security boundary;
   * untrusted repositories must use `untrustedReadonlyMode = true` which disables shell completely).
   *
   * @param guarded Windows' access rules hold this very command. Only whoever starts it knows, so the
   * default is to ask as if nothing did.
   */
  classifyCommand(command: string, guarded = false): SideEffectCategory | null {
    const unquoted = stripQuotedLiterals(command);
    if (ORDER_PAYMENT_RE.test(unquoted)) return "account_order_payment";
    if (
      runsNativeEdaWrite(command, unquoted) ||
      (!guarded && writesProjectFile(command, NATIVE_EDA_FILE_EXT_RE))
    ) {
      return "native_eda_write";
    }
    if (NETWORK_SHELL_RE.test(unquoted) || NETWORK_SCRIPT_API_RE.test(command)) {
      return "external_network_upload";
    }
    if (guarded) return mayLoseProject(command) ? "native_eda_write" : null;
    if (
      DESTRUCTIVE_SHORT_SHELL_RE.test(unquoted) ||
      DESTRUCTIVE_SHELL_RE.test(unquoted) ||
      DESTRUCTIVE_SCRIPT_API_RE.test(command) ||
      hasShellOutputRedirection(command)
    ) {
      return "destructive_file_op";
    }
    return null;
  }

  evaluateCommand(command: string, guarded = false): PolicyEvaluation {
    if (this.untrustedReadonlyMode) {
      return {
        allowed: false,
        blockedReason: "Local script execution is blocked in untrusted/readonly project mode.",
      };
    }
    const category = this.classifyCommand(command, guarded);
    if (category) {
      return { allowed: false, requiresApproval: category };
    }
    return { allowed: true };
  }

  /**
   * @param hostConfirms the host asks the person itself before the call takes effect (MCP
   * elicitation routed to {@link confirmHostRequest}); a second card here would ask twice.
   */
  evaluateToolCall(toolName: string, annotations?: ToolAnnotations, hostConfirms = false): PolicyEvaluation {
    if (this.untrustedReadonlyMode) {
      const isReadOnly =
        annotations?.readOnlyHint !== undefined
          ? annotations.readOnlyHint
          : FALLBACK_READONLY_HOST_TOOLS.has(toolName);
      if (!isReadOnly) {
        return {
          allowed: false,
          blockedReason: `Tool "${toolName}" is blocked in untrusted/readonly project mode.`,
        };
      }
    }
    if (hostConfirms) {
      return { allowed: true };
    }
    const explicitCategory = GATED_HOST_TOOLS[toolName];
    if (explicitCategory) {
      return { allowed: false, requiresApproval: explicitCategory };
    }
    if (annotations?.destructiveHint === true) {
      return { allowed: false, requiresApproval: "destructive_file_op" };
    }
    if (annotations?.openWorldHint === true) {
      return { allowed: false, requiresApproval: "external_network_upload" };
    }
    return { allowed: true };
  }

  /**
   * `withdrawn` closes the card when whatever asked for this has ended; `guarded` as in
   * {@link classifyCommand}.
   */
  async authorizeCommand(
    command: string,
    summary: string,
    approvalEpoch?: number,
    withdrawn?: AbortSignal,
    guarded = false,
  ): Promise<{ approved: boolean; category?: SideEffectCategory; reason?: string }> {
    const evalResult = this.evaluateCommand(command, guarded);
    if (evalResult.allowed) {
      return { approved: true };
    }
    if (evalResult.blockedReason) {
      return { approved: false, reason: evalResult.blockedReason };
    }
    const category = evalResult.requiresApproval;
    if (!category) {
      return { approved: false, reason: "Action blocked by policy." };
    }
    return this.requestApproval(
      { category, action: command, summary, approvalEpoch },
      withdrawn ? { signal: withdrawn } : undefined,
    );
  }

  async authorizeToolCall(
    toolName: string,
    summary: string,
    approvalEpoch?: number,
    annotations?: ToolAnnotations,
    hostConfirms = false,
    withdrawn?: AbortSignal,
  ): Promise<{ approved: boolean; category?: SideEffectCategory; reason?: string }> {
    const evalResult = this.evaluateToolCall(toolName, annotations, hostConfirms);
    if (evalResult.allowed) {
      return { approved: true };
    }
    if (evalResult.blockedReason) {
      return { approved: false, reason: evalResult.blockedReason };
    }
    const category = evalResult.requiresApproval;
    if (!category) {
      return { approved: false, reason: "Tool call blocked by policy." };
    }
    return this.requestApproval(
      { category, action: toolName, summary, approvalEpoch },
      withdrawn ? { signal: withdrawn } : undefined,
    );
  }

  /**
   * Show a confirmation the host asked for on the decision card. The message is the host's own
   * rendering of the real change set; it goes to the person only, never back to the model.
   * Without an approval handler nobody can answer, so the answer is no.
   */
  async confirmHostRequest(
    request: { tool?: string; message: string; attachment?: unknown },
    options?: { signal?: AbortSignal },
  ): Promise<boolean> {
    const category = (request.tool && GATED_HOST_TOOLS[request.tool]) || "host_confirmation";
    const result = await this.requestApproval(
      {
        category,
        action: request.tool ?? "host confirmation",
        summary: request.message,
        ...(request.attachment !== undefined ? { attachment: request.attachment } : {}),
      },
      options,
    );
    return result.approved;
  }

  private async requestApproval(
    request: DecisionCardRequest,
    options?: { signal?: AbortSignal },
  ): Promise<{ approved: boolean; category: SideEffectCategory; reason?: string }> {
    if (!this.approvalHandler) {
      return {
        approved: false,
        category: request.category,
        reason: `Side-effect "${request.category}" requires explicit user approval via decision card.`,
      };
    }
    if (this.asking++ === 0) this.askingSince = performance.now();
    let decision: ApprovalDecision;
    try {
      decision = await this.approvalHandler(request, options);
    } finally {
      if (--this.asking === 0) this.waitedMs += performance.now() - this.askingSince;
    }
    return {
      approved: decision.approved,
      category: request.category,
      reason: decision.reason,
    };
  }
}
