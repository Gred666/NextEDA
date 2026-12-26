import { messagesOutputLimit } from "./catalog.js";
import type { ModelTransport } from "./client.js";
import { REASONING_EFFORTS } from "./effort.js";
import type { ProviderRegistry } from "./registry.js";
import type { AssistantMessage, ModelTurnInput, ReasoningEffort, TurnTarget } from "./types.js";
import { type VendorFamily, vendorFamily } from "./vendors.js";

/** Open role identifier (e.g. "lead", "reviewer", "datasheet-auditor", "power-thermal"). */
export type AgentRole = string;

export interface RouteTarget {
  provider: string;
  model: string;
  effort?: ReasoningEffort;
}

export interface RoutingConfig {
  /** Default route used for the primary agent and any role without an explicit override. */
  default: RouteTarget;
  /** Optional per-role or per-scenario overrides keyed by arbitrary agent/role name. */
  overrides?: Record<string, RouteTarget>;
  /**
   * Optional long-context override applied to primary turns when input exceeds thresholdChars. Once a
   * primary turn has gone to it, later primary turns stay on it (`sticky`, default true) until
   * `resetLongContextRoute()`, so folding the history back under the threshold does not switch models
   * and lose both prompt caches. `sticky: false` decides every turn afresh, as before.
   */
  longContext?: RouteTarget & { thresholdChars?: number; sticky?: boolean };
  /** Ordered failover targets tried only on retryable errors (429, 5xx, 408, network/timeout). */
  fallbacks?: RouteTarget[];
}

export type RouteEvent =
  | { type: "route_attempt"; role: AgentRole; provider: string; model: string; keyIndex: number }
  | {
      type: "route_fallback";
      fromProvider: string;
      fromModel: string;
      toProvider: string;
      toModel: string;
      reason: string;
    };

export interface ModelRouterOptions {
  registry: ProviderRegistry;
  transport: ModelTransport;
  routing: RoutingConfig;
  env?: Record<string, string | undefined>;
  onRouteEvent?: (event: RouteEvent) => void;
}

const DEFAULT_LONG_CONTEXT_THRESHOLD_CHARS = 180_000;
const EFFORT_VALUES = new Set<ReasoningEffort>(REASONING_EFFORTS);

/**
 * Parse an inline OpenCode-style model spec ("provider/model" or "provider/model#effort").
 * Returns null if the spec is a route-key alias or "inherit".
 */
export function parseModelSpec(spec: string): RouteTarget | null {
  const trimmed = spec.trim();
  const slashIdx = trimmed.indexOf("/");
  if (slashIdx <= 0 || slashIdx === trimmed.length - 1) {
    return null;
  }
  const provider = trimmed.slice(0, slashIdx).trim();
  const rest = trimmed.slice(slashIdx + 1).trim();
  const hashIdx = rest.lastIndexOf("#");
  if (hashIdx > 0) {
    const model = rest.slice(0, hashIdx).trim();
    const rawEffort = rest.slice(hashIdx + 1).trim() as ReasoningEffort;
    if (model.length > 0 && EFFORT_VALUES.has(rawEffort)) {
      return { provider, model, effort: rawEffort };
    }
  }
  return { provider, model: rest };
}

/**
 * Open role-based router with two-stage fault tolerance:
 *   Stage 1: Rotate across configured API keys within the same provider on retryable errors.
 *   Stage 2: Advance down ordered `fallbacks` on retryable errors (429 / 5xx / timeout / network),
 *            while stopping immediately on 400/401/403/422 terminal errors so bad payloads never
 *            burn through the fallback chain.
 */
export class ModelRouter implements ModelTransport {
  private readonly registry: ProviderRegistry;
  private readonly transport: ModelTransport;
  private readonly routing: RoutingConfig;
  private readonly env: Record<string, string | undefined>;
  private readonly onRouteEvent?: (event: RouteEvent) => void;
  /** A primary turn went to the long-context model and `sticky` keeps the next ones there. */
  private longContextLatched = false;

  constructor(options: ModelRouterOptions) {
    this.registry = options.registry;
    this.transport = options.transport;
    this.routing = options.routing;
    this.env = options.env ?? process.env;
    this.onRouteEvent = options.onRouteEvent;
  }

  /** Every configured provider's key values, so they can be hidden from the conversation. */
  knownKeys(): string[] {
    return this.registry
      .list()
      .flatMap((p) => this.registry.resolveApiKeys({ ...p, allowEmptyKey: false }, undefined, this.env));
  }

  /**
   * Independent review should ideally use a second vendor to reduce shared blind spots.
   */
  hasSameVendorWarning(primaryRole = "lead", reviewRole = "reviewer"): boolean {
    const primary = this.resolveRoleTarget(primaryRole);
    const reviewer = this.resolveRoleTarget(reviewRole);
    const a = vendorFamily(primary.provider, primary.model);
    const b = vendorFamily(reviewer.provider, reviewer.model);
    return a !== undefined && b !== undefined ? a === b : primary.provider === reviewer.provider;
  }

  /**
   * The models this router may send to: every route it is configured with (role overrides first, then the
   * fallbacks, the default and the long-context route), once each, keeping only providers that have a key or
   * take none. The only models `delegate_subagent` may pick by name or by family (#238).
   */
  availableTargets(): RouteTarget[] {
    const routes = [
      ...Object.values(this.routing.overrides ?? {}),
      ...(this.routing.fallbacks ?? []),
      this.routing.default,
      ...(this.routing.longContext ? [this.routing.longContext] : []),
    ];
    const seen = new Set<string>();
    const out: RouteTarget[] = [];
    for (const r of routes) {
      const key = `${r.provider}/${r.model}`;
      if (seen.has(key)) continue;
      seen.add(key);
      if (!this.canReach(r.provider)) continue;
      out.push({ provider: r.provider, model: r.model, ...(r.effort ? { effort: r.effort } : {}) });
    }
    return out;
  }

  /** Whether requests to this provider can be sent: it is registered and has a key, or takes none. */
  canReach(provider: string): boolean {
    const preset = this.registry.get(provider);
    return preset !== undefined && this.registry.resolveApiKeys(preset, undefined, this.env).length > 0;
  }

  /** The families among `availableTargets()`, each with its first model, in the same order. */
  availableFamilies(): Array<{ family: VendorFamily; target: RouteTarget }> {
    const out: Array<{ family: VendorFamily; target: RouteTarget }> = [];
    for (const target of this.availableTargets()) {
      const family = vendorFamily(target.provider, target.model);
      if (family && !out.some((f) => f.family === family)) out.push({ family, target });
    }
    return out;
  }

  resolveRoleTarget(role: AgentRole, estimatedChars = 0, explicitModel?: string): RouteTarget {
    if (explicitModel && explicitModel !== "inherit") {
      const parsed = parseModelSpec(explicitModel);
      if (parsed) {
        return parsed;
      }
      const byAlias = this.routing.overrides?.[explicitModel];
      if (byAlias) {
        return byAlias;
      }
    }

    if ((role === "lead" || role === "default") && this.routing.longContext) {
      if (this.longContextLatched) return this.routing.longContext;
      const threshold = this.routing.longContext.thresholdChars ?? DEFAULT_LONG_CONTEXT_THRESHOLD_CHARS;
      if (estimatedChars >= threshold) {
        return this.routing.longContext;
      }
    }

    return this.routing.overrides?.[role] ?? this.routing.default;
  }

  async complete(input: ModelTurnInput): Promise<AssistantMessage> {
    return this.executeWithFailover("default", input, {
      provider: input.target.provider,
      model: input.target.model,
      effort: input.target.effort,
    });
  }

  async completeForRole(
    role: AgentRole,
    input: Omit<ModelTurnInput, "target"> & {
      effort?: ReasoningEffort;
      explicitModel?: string;
      baseTarget?: Partial<TurnTarget>;
    },
  ): Promise<AssistantMessage> {
    const estimatedChars = estimateHistoryChars(input.system, input.history);
    const primary = this.resolveRoleTarget(role, estimatedChars, input.explicitModel);
    if (primary === this.routing.longContext && this.routing.longContext.sticky !== false) {
      this.longContextLatched = true;
    }
    const base = input.baseTarget;
    const sameProviderAsBase = base?.provider === primary.provider;
    // A route without its own level takes over the caller's; on another model that level was never picked
    // for it, so a missing one falls back to that model's default instead of failing the turn.
    const effortInherited =
      primary.effort === undefined &&
      (base?.effortInherited === true ||
        (base?.model !== undefined && (base.model !== primary.model || !sameProviderAsBase)));
    const turnInput: ModelTurnInput = {
      system: input.system,
      tools: input.tools,
      history: input.history,
      ...(input.signal ? { signal: input.signal } : {}),
      ...(input.onDelta ? { onDelta: input.onDelta } : {}),
      ...(input.onImagesWithheld ? { onImagesWithheld: input.onImagesWithheld } : {}),
      ...(input.onOptionalFieldsDropped ? { onOptionalFieldsDropped: input.onOptionalFieldsDropped } : {}),
      ...(input.onEffortAdjusted ? { onEffortAdjusted: input.onEffortAdjusted } : {}),
      target: {
        provider: primary.provider,
        model: primary.model,
        effort: primary.effort ?? input.effort ?? input.baseTarget?.effort ?? "medium",
        ...(effortInherited ? { effortInherited } : {}),
        ...(sameProviderAsBase && input.baseTarget?.apiKey ? { apiKey: input.baseTarget.apiKey } : {}),
        ...(sameProviderAsBase && input.baseTarget?.wireApi ? { wireApi: input.baseTarget.wireApi } : {}),
        ...(sameProviderAsBase && input.baseTarget?.baseUrl ? { baseUrl: input.baseTarget.baseUrl } : {}),
        ...(sameProviderAsBase && input.baseTarget?.headers
          ? { headers: { ...input.baseTarget.headers } }
          : {}),
        ...(sameProviderAsBase && input.baseTarget?.compat ? { compat: { ...input.baseTarget.compat } } : {}),
        ...(input.baseTarget?.maxTokens !== undefined ? { maxTokens: input.baseTarget.maxTokens } : {}),
        ...(input.baseTarget?.promptCache !== undefined ? { promptCache: input.baseTarget.promptCache } : {}),
        ...(input.baseTarget?.promptCacheTtl !== undefined
          ? { promptCacheTtl: input.baseTarget.promptCacheTtl }
          : {}),
        ...(sameProviderAsBase && input.baseTarget?.promptCacheKey
          ? { promptCacheKey: input.baseTarget.promptCacheKey }
          : {}),
        ...(sameProviderAsBase && input.baseTarget?.openaiCacheParams
          ? { openaiCacheParams: input.baseTarget.openaiCacheParams }
          : {}),
      },
    };
    return this.executeWithFailover(role, turnInput, primary);
  }

  /**
   * The context window to fold a role's history by: the smallest registered window among the role's
   * model and the fallbacks it may fail over to, so a turn fits whichever answers. Undefined when none
   * of them has a window registered.
   */
  contextWindowFor(role: AgentRole, explicitModel?: string): number | undefined {
    const primary = this.resolveRoleTarget(role, 0, explicitModel);
    let smallest: number | undefined;
    for (const target of [primary, ...(this.routing.fallbacks ?? [])]) {
      const window = this.registry.contextWindow(target.provider, target.model);
      if (window !== undefined && (smallest === undefined || window < smallest)) smallest = window;
    }
    return smallest;
  }

  /**
   * The most one reply may take among the role's model and fallbacks, where the request states it (the
   * Messages API), so that much is kept free of history.
   */
  replyReserveFor(role: AgentRole, explicitModel?: string): number | undefined {
    const primary = this.resolveRoleTarget(role, 0, explicitModel);
    const limits = [primary, ...(this.routing.fallbacks ?? [])]
      .filter((t) => this.registry.get(t.provider)?.wireApi === "anthropic-messages")
      .map((t) => messagesOutputLimit(this.registry, t.provider, t.model));
    return limits.length > 0 ? Math.max(...limits) : undefined;
  }

  /** The smallest limit the user set among the same models as `contextWindowFor`, if any. */
  contextLimitFor(role: AgentRole, explicitModel?: string): number | undefined {
    const primary = this.resolveRoleTarget(role, 0, explicitModel);
    const limits = [primary, ...(this.routing.fallbacks ?? [])]
      .map((t) => this.registry.contextLimit(t.provider, t.model))
      .filter((n): n is number => n !== undefined);
    return limits.length > 0 ? Math.min(...limits) : undefined;
  }

  /**
   * Send primary turns by size again: call at a phase handoff or when a new conversation starts on this
   * router, after which the long-context model is used only once the history is over the threshold.
   */
  resetLongContextRoute(): void {
    this.longContextLatched = false;
  }

  /** Whether primary turns are held on the long-context model (see `longContext.sticky`). */
  isLongContextLatched(): boolean {
    return this.longContextLatched;
  }

  /**
   * Lower a model's window after the server refused a request as too long, so the next request folds
   * to fit (#238). Returns the window in effect afterwards.
   */
  capContextWindow(provider: string, model: string, tokens: number): number | undefined {
    return this.registry.capContextWindow(provider, model, tokens);
  }

  /** The window the registry holds for one model (stated, read, default or capped), if any. */
  contextWindowOf(provider: string, model: string): number | undefined {
    return this.registry.contextWindow(provider, model);
  }

  /** Look up configured fallback model id for a provider after failover attribution. */
  resolveFallbackModel(provider: string): string | undefined {
    return this.routing.fallbacks?.find((fb) => fb.provider === provider)?.model;
  }

  private async executeWithFailover(
    role: AgentRole,
    baseInput: ModelTurnInput,
    primary: RouteTarget,
  ): Promise<AssistantMessage> {
    const candidates: RouteTarget[] = [primary];
    for (const fb of this.routing.fallbacks ?? []) {
      if (fb.provider !== primary.provider || fb.model !== primary.model) {
        candidates.push(fb);
      }
    }

    // Deltas already shown to the user cannot be taken back, so a later attempt would print a second answer after them.
    let streamed = false;
    const userOnDelta = baseInput.onDelta;
    const attemptInput: ModelTurnInput = userOnDelta
      ? {
          ...baseInput,
          onDelta: (delta) => {
            streamed = true;
            userOnDelta(delta);
          },
        }
      : baseInput;

    let lastError: unknown;
    for (let i = 0; i < candidates.length; i++) {
      const candidate = candidates[i] as RouteTarget;
      const providerConfig = this.registry.get(candidate.provider);
      // Never leak explicit apiKey, baseUrl, headers, or compat across distinct providers.
      const sameProviderAsBase = candidate.provider === baseInput.target.provider;
      const explicitKey = sameProviderAsBase ? baseInput.target.apiKey : undefined;
      const keys = providerConfig
        ? this.registry.resolveApiKeys(providerConfig, explicitKey, this.env)
        : explicitKey
          ? [explicitKey]
          : [undefined];
      const keyAttempts = keys.length > 0 ? keys : [undefined];

      for (let keyIndex = 0; keyIndex < keyAttempts.length; keyIndex++) {
        const key = keyAttempts[keyIndex];
        const wireApi =
          (sameProviderAsBase ? baseInput.target.wireApi : undefined) ?? providerConfig?.wireApi;
        const baseUrl =
          (sameProviderAsBase ? baseInput.target.baseUrl : undefined) ?? providerConfig?.baseUrl;
        const mergedHeaders =
          providerConfig?.headers || (sameProviderAsBase && baseInput.target.headers)
            ? {
                ...providerConfig?.headers,
                ...(sameProviderAsBase ? baseInput.target.headers : undefined),
              }
            : undefined;
        const mergedCompat =
          providerConfig?.compat || (sameProviderAsBase && baseInput.target.compat)
            ? {
                ...providerConfig?.compat,
                ...(sameProviderAsBase ? baseInput.target.compat : undefined),
              }
            : undefined;

        const target: TurnTarget = {
          provider: candidate.provider,
          model: candidate.model,
          effort: candidate.effort ?? baseInput.target.effort,
          ...(candidate.effort === undefined && (i > 0 || baseInput.target.effortInherited)
            ? { effortInherited: true }
            : {}),
          ...(key !== undefined ? { apiKey: key } : {}),
          ...(wireApi !== undefined ? { wireApi } : {}),
          ...(baseUrl !== undefined ? { baseUrl } : {}),
          ...(mergedHeaders !== undefined ? { headers: mergedHeaders } : {}),
          ...(mergedCompat !== undefined ? { compat: mergedCompat } : {}),
          ...(baseInput.target.maxTokens !== undefined ? { maxTokens: baseInput.target.maxTokens } : {}),
          ...(baseInput.target.promptCache !== undefined
            ? { promptCache: baseInput.target.promptCache }
            : {}),
          ...(baseInput.target.promptCacheTtl !== undefined
            ? { promptCacheTtl: baseInput.target.promptCacheTtl }
            : {}),
          ...(sameProviderAsBase && baseInput.target.promptCacheKey
            ? { promptCacheKey: baseInput.target.promptCacheKey }
            : {}),
          ...(sameProviderAsBase && baseInput.target.openaiCacheParams
            ? { openaiCacheParams: baseInput.target.openaiCacheParams }
            : {}),
        };
        throwIfRouterAborted(baseInput.signal);
        this.onRouteEvent?.({
          type: "route_attempt",
          role,
          provider: target.provider,
          model: target.model,
          keyIndex,
        });

        try {
          return await this.transport.complete({ ...attemptInput, target });
        } catch (err) {
          lastError = err;
          if (streamed || baseInput.signal?.aborted || isAbortError(err) || !isRetryableProviderError(err)) {
            throw err;
          }
        }
      }

      const next = candidates[i + 1];
      if (next) {
        this.onRouteEvent?.({
          type: "route_fallback",
          fromProvider: candidate.provider,
          fromModel: candidate.model,
          toProvider: next.provider,
          toModel: next.model,
          reason: lastError instanceof Error ? lastError.message : String(lastError),
        });
      }
    }

    throw lastError ?? new Error("All routed model candidates failed.");
  }
}

export function isAbortError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const rec = err as { name?: unknown; code?: unknown; cause?: unknown };
  if (rec.name === "AbortError" || rec.name === "APIUserAbortError" || rec.code === "ABORT_ERR") {
    return true;
  }
  if (rec.cause && typeof rec.cause === "object" && rec.cause !== err) {
    const cause = rec.cause as { name?: unknown; code?: unknown };
    return cause.name === "AbortError" || cause.name === "APIUserAbortError" || cause.code === "ABORT_ERR";
  }
  return false;
}

function throwIfRouterAborted(signal?: AbortSignal): void {
  if (!signal?.aborted) return;
  const reason = signal.reason;
  if (reason instanceof Error && (reason.name === "AbortError" || reason.name === "APIUserAbortError")) {
    throw reason;
  }
  const err = new Error(
    reason instanceof Error ? reason.message : typeof reason === "string" ? reason : "Operation aborted.",
  );
  err.name = "AbortError";
  throw err;
}

export function isRetryableProviderError(err: unknown): boolean {
  if (isAbortError(err)) {
    return false;
  }
  if (!err || typeof err !== "object") {
    return false;
  }
  const rec = err as { status?: unknown; statusCode?: unknown; code?: unknown; message?: unknown };
  const status =
    typeof rec.status === "number"
      ? rec.status
      : typeof rec.statusCode === "number"
        ? rec.statusCode
        : undefined;
  if (status !== undefined) {
    return status === 408 || status === 429 || status >= 500;
  }
  const code = typeof rec.code === "string" ? rec.code.toUpperCase() : "";
  if (["ETIMEDOUT", "ECONNRESET", "ECONNREFUSED", "EAI_AGAIN", "UND_ERR_CONNECT_TIMEOUT"].includes(code)) {
    return true;
  }
  const msg = typeof rec.message === "string" ? rec.message.toLowerCase() : "";
  return msg.includes("rate limit") || msg.includes("timeout") || msg.includes("overloaded");
}

export function estimateHistoryChars(system: string, history: ModelTurnInput["history"]): number {
  let total = system.length;
  for (const msg of history) {
    for (const block of msg.blocks) {
      if (block.type === "text") {
        total += block.text.length;
      } else if (block.type === "image") {
        // Count images by approximate token-equivalent footprint rather than raw base64 megabytes.
        total += 1_000;
      } else if (block.type === "tool_call") {
        total += block.name.length + JSON.stringify(block.arguments).length;
      } else if (block.type === "tool_result") {
        total += block.name.length;
        for (const child of block.blocks) {
          total += child.type === "text" ? child.text.length : 1_000;
        }
      } else if (block.type === "thinking") {
        const text = block.payload.thinking ?? block.payload.text;
        if (typeof text === "string") {
          total += text.length;
        }
      }
    }
  }
  return total;
}
