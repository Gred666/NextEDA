import type { ModelTransport } from "./client.js";
import type { ProviderRegistry } from "./registry.js";
import type { AssistantMessage, ModelTurnInput, ReasoningEffort, TurnTarget } from "./types.js";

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
  /** Optional long-context override applied to primary turns when input exceeds thresholdChars. */
  longContext?: RouteTarget & { thresholdChars?: number };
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
const EFFORT_VALUES = new Set<ReasoningEffort>(["low", "medium", "high"]);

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

  constructor(options: ModelRouterOptions) {
    this.registry = options.registry;
    this.transport = options.transport;
    this.routing = options.routing;
    this.env = options.env ?? process.env;
    this.onRouteEvent = options.onRouteEvent;
  }

  /**
   * Independent review should ideally use a second vendor to reduce shared blind spots.
   */
  hasSameVendorWarning(primaryRole = "lead", reviewRole = "reviewer"): boolean {
    const primary = this.resolveRoleTarget(primaryRole);
    const reviewer = this.resolveRoleTarget(reviewRole);
    return primary.provider === reviewer.provider;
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
    input: Omit<ModelTurnInput, "target"> & { effort?: ReasoningEffort; explicitModel?: string },
  ): Promise<AssistantMessage> {
    const estimatedChars = estimateHistoryChars(input.system, input.history);
    const primary = this.resolveRoleTarget(role, estimatedChars, input.explicitModel);
    const turnInput: ModelTurnInput = {
      system: input.system,
      tools: input.tools,
      history: input.history,
      target: {
        provider: primary.provider,
        model: primary.model,
        effort: input.effort ?? primary.effort ?? "medium",
      },
    };
    return this.executeWithFailover(role, turnInput, primary);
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

    let lastError: unknown;
    for (let i = 0; i < candidates.length; i++) {
      const candidate = candidates[i] as RouteTarget;
      const providerConfig = this.registry.get(candidate.provider);
      const keys = providerConfig
        ? this.registry.resolveApiKeys(providerConfig, baseInput.target.apiKey, this.env)
        : baseInput.target.apiKey
          ? [baseInput.target.apiKey]
          : [undefined];
      const keyAttempts = keys.length > 0 ? keys : [undefined];

      for (let keyIndex = 0; keyIndex < keyAttempts.length; keyIndex++) {
        const key = keyAttempts[keyIndex];
        const target: TurnTarget = {
          ...baseInput.target,
          provider: candidate.provider,
          model: candidate.model,
          effort: candidate.effort ?? baseInput.target.effort,
          apiKey: key,
          wireApi: providerConfig?.wireApi ?? baseInput.target.wireApi,
          baseUrl: providerConfig?.baseUrl ?? baseInput.target.baseUrl,
          headers: providerConfig?.headers ?? baseInput.target.headers,
          compat: providerConfig?.compat ?? baseInput.target.compat,
        };
        this.onRouteEvent?.({
          type: "route_attempt",
          role,
          provider: target.provider,
          model: target.model,
          keyIndex,
        });

        try {
          return await this.transport.complete({ ...baseInput, target });
        } catch (err) {
          lastError = err;
          if (!isRetryableProviderError(err)) {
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

export function isRetryableProviderError(err: unknown): boolean {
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

function estimateHistoryChars(system: string, history: ModelTurnInput["history"]): number {
  let total = system.length;
  for (const msg of history) {
    total += JSON.stringify(msg).length;
  }
  return total;
}
