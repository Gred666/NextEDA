/**
 * Which thinking effort levels a model takes (#238). Every level means what the vendor says it means: a
 * level a model doesn't take is never swapped for another in silence. It is sent as the vendor documents
 * it (an alias, and said once), refused with the levels that would work, or left out (and said once).
 *
 * The table holds what vendors publish but their model listings don't say, each row with where it was read
 * (2026-12-24, none tried against a real endpoint: no keys). A model with no row is unknown: the level the
 * user picked is sent as it is, and the server's refusal reaches the user.
 */

import type { ChatCompletionsCompat, ReasoningEffort, WireApi } from "./types.js";

export const REASONING_EFFORTS = ["none", "minimal", "low", "medium", "high", "xhigh", "max"] as const;

export interface EffortSupport {
  /** Levels the model takes, weakest first; empty when no effort level reaches it at all. */
  levels: readonly ReasoningEffort[];
  /** The level the vendor applies when none is sent, where it says. */
  default?: ReasoningEffort;
  /** Levels the vendor documents as standing for one of `levels`. */
  aliases?: Partial<Record<ReasoningEffort, ReasoningEffort>>;
  /** `false`: an Anthropic model that answers `thinking: {type: "adaptive"}` with an error. */
  adaptiveThinking?: boolean;
  /** Where this was read, or why nothing is sent. */
  source: string;
}

type Row = readonly [models: RegExp, support: EffortSupport];

const CLAUDE_DOC = "https://platform.claude.com/docs/en/build-with-claude/effort";
const CLAUDE_THINKING_DOC =
  "https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration";
const DEEPSEEK_DOC = "https://api-docs.deepseek.com/guides/thinking_mode";
const DASHSCOPE_DOC = "https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions";
const OPENAI_GUIDE = "https://developers.openai.com/api/docs/guides/reasoning";
const OPENAI_MODELS = "https://developers.openai.com/api/docs/models/";
/** The page names the field `thinking_level`; that `thinkingLevel` takes the same values is inferred. */
const GEMINI_DOC = "https://aistudio.google.com/docs/thinking";

/** A Claude model id, with or without its date suffix. */
const claude = (names: string) => new RegExp(`^claude-(?:${names})(?:-\\d{8})?$`);
const FIVE: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh", "max"];
const DEEPSEEK: Partial<Record<ReasoningEffort, ReasoningEffort>> = {
  minimal: "low",
  medium: "high",
  xhigh: "high",
};

const TABLE: Readonly<Record<string, readonly Row[]>> = {
  anthropic: [
    [claude("(?:opus-5-[56]|sonnet-5-6|haiku-5-5)"), { levels: FIVE, default: "medium", source: CLAUDE_DOC }],
    [
      claude("(?:(?:fable|mythos)-5(?:-[12])?|opus-5|opus-4-[78]|sonnet-5(?:-5)?)"),
      { levels: FIVE, default: "high", source: CLAUDE_DOC },
    ],
    [
      claude("(?:opus|sonnet)-4-6"),
      { levels: ["low", "medium", "high", "max"], default: "high", source: CLAUDE_DOC },
    ],
    [
      claude("opus-4-5"),
      {
        levels: ["low", "medium", "high"],
        default: "high",
        adaptiveThinking: false,
        source: CLAUDE_THINKING_DOC,
      },
    ],
    [claude("haiku-4-5"), { levels: [], adaptiveThinking: false, source: CLAUDE_THINKING_DOC }],
    // Older than 4.6 and not above: no adaptive thinking, and effort is an error (only Opus 4.5 takes it).
    [
      claude("(?:sonnet-4-5|opus-4-1|opus-4|sonnet-4)"),
      { levels: [], adaptiveThinking: false, source: CLAUDE_THINKING_DOC },
    ],
  ],
  deepseek: [
    [
      /^deepseek-/,
      {
        levels: ["none", "low", "high", "max"],
        default: "high",
        aliases: DEEPSEEK,
        source: DEEPSEEK_DOC,
      },
    ],
  ],
  // Its Anthropic-format endpoint turns thinking off by another field, so `none` is not offered there.
  "deepseek-anthropic": [
    [
      /^deepseek-/,
      { levels: ["low", "high", "max"], default: "high", aliases: DEEPSEEK, source: DEEPSEEK_DOC },
    ],
  ],
  qwen: [
    [
      /^qwen4-/,
      {
        levels: ["none", "low", "high", "xhigh"],
        default: "high",
        aliases: { minimal: "low", medium: "high", max: "xhigh" },
        source: DASHSCOPE_DOC,
      },
    ],
    [
      /^qwen3\.8-/,
      {
        levels: ["none", "low", "medium", "xhigh"],
        default: "xhigh",
        aliases: { minimal: "low", high: "xhigh", max: "xhigh" },
        source: DASHSCOPE_DOC,
      },
    ],
  ],
  openai: [
    [/^gpt-6\.3-astra$/, { levels: FIVE, default: "medium", source: OPENAI_GUIDE }],
    [
      /^gpt-6\.1-terra$/,
      { levels: ["none", ...FIVE], default: "medium", source: `${OPENAI_MODELS}gpt-6.1-terra` },
    ],
    [/^gpt-6-luna$/, { levels: ["none", ...FIVE], default: "medium", source: `${OPENAI_MODELS}gpt-6-luna` }],
  ],
  gemini: [
    [
      /^(?:gemini-4-carbon|gemini-3\.8-flash)$/,
      { levels: ["low", "medium", "high"], default: "medium", source: GEMINI_DOC },
    ],
    [
      /^gemini-4-(?:neon|hydrogen)$/,
      { levels: ["low", "medium", "high", "xhigh"], default: "high", source: GEMINI_DOC },
    ],
    [
      /^gemini-helium$/,
      { levels: ["minimal", "low", "medium", "high", "xhigh"], default: "high", source: GEMINI_DOC },
    ],
    [
      /^gemini-3\.6-flash$/,
      { levels: ["minimal", "low", "medium", "high"], default: "medium", source: GEMINI_DOC },
    ],
    [
      /^gemini-3\.[15]-flash-lite$/,
      { levels: ["minimal", "low", "medium", "high"], default: "minimal", source: GEMINI_DOC },
    ],
    [
      /^gemini-3-flash-preview$/,
      { levels: ["minimal", "low", "medium", "high"], default: "high", source: GEMINI_DOC },
    ],
    [/^gemini-3\.1-pro-preview$/, { levels: ["low", "medium", "high"], default: "high", source: GEMINI_DOC }],
    [/^gemini-3-pro-preview$/, { levels: ["low", "high"], default: "high", source: GEMINI_DOC }],
  ],
};

/**
 * What the model takes on this connection, or undefined when nothing says. `wireApi` and `compat` are the
 * ones the request will be built with: a connection that carries no effort field takes no level, whatever
 * the model behind it could do.
 */
export function effortSupport(
  provider: string,
  model: string,
  wireApi: WireApi,
  compat: ChatCompletionsCompat = {},
  listed?: EffortSupport,
): EffortSupport | undefined {
  if (wireApi === "ollama-chat") {
    return { levels: [], source: "Ollama's native chat request has no effort field." };
  }
  if (
    wireApi === "openai-chat-completions" &&
    !compat.reasoningEffortModels?.some((prefix) => model.startsWith(prefix))
  ) {
    return { levels: [], source: "No effort field is documented for this endpoint and model." };
  }
  const known = TABLE[provider]?.find(([models]) => models.test(model))?.[1];
  if (!listed) return known;
  // The vendor's listing decides the levels; the table adds what listings leave out (defaults, aliases,
  // and `none`, which DeepSeek accepts but does not list).
  const addsNone =
    listed.levels.length > 0 && known?.levels.includes("none") && !listed.levels.includes("none");
  return {
    ...known,
    ...listed,
    levels: addsNone ? ["none", ...listed.levels] : listed.levels,
  };
}

/** The picked level does not exist for the model and the vendor gives it no meaning. */
export class UnsupportedEffortError extends Error {
  constructor(
    readonly provider: string,
    readonly model: string,
    readonly requested: ReasoningEffort,
    readonly levels: readonly ReasoningEffort[],
  ) {
    super(
      `Model ${model} does not take thinking effort "${requested}". It takes: ${levels.join(", ")}. ` +
        "Pick one of these.",
    );
    this.name = "UnsupportedEffortError";
  }
}

export interface ResolvedEffort {
  /** The level to put in the request; undefined sends none, so the model uses its default. */
  send?: ReasoningEffort;
  /** `send` is not what was asked for: the caller has to say so. */
  changed: boolean;
}

/**
 * The level to send. `inherited` marks a level the model was not given itself (a subagent on another model
 * takes over the lead's): there a missing level falls back to the model's default rather than failing the
 * run.
 */
export function resolveEffort(
  support: EffortSupport | undefined,
  requested: ReasoningEffort | undefined,
  target: { provider: string; model: string; inherited?: boolean },
): ResolvedEffort {
  if (requested === undefined) return { changed: false };
  if (!support || support.levels.includes(requested)) return { send: requested, changed: false };
  const alias = support.aliases?.[requested];
  if (alias) return { send: alias, changed: true };
  if (support.levels.length === 0 || target.inherited) return { changed: true };
  throw new UnsupportedEffortError(target.provider, target.model, requested, support.levels);
}
