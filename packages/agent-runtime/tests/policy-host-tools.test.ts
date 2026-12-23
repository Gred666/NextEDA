import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { PolicyEngine } from "../src/policy.js";

// The host's own tool surface, as committed (tool-surface/host.json, regenerated with the host).
const surface = JSON.parse(
  readFileSync(fileURLToPath(new URL("../../../tool-surface/host.json", import.meta.url)), "utf8"),
) as {
  tools: { name: string; annotations?: { readOnlyHint?: boolean } }[];
};

describe("readonly fallback list", () => {
  // When a client sees no annotations, the fallback list decides what readonly mode lets through:
  // it must name exactly the host tools the host marks read-only.
  it("matches the host tools marked readOnlyHint", () => {
    const policy = new PolicyEngine({ untrustedReadonlyMode: true });
    expect(surface.tools.length).toBeGreaterThan(10);
    for (const tool of surface.tools) {
      const allowed = policy.evaluateToolCall(tool.name).allowed;
      expect([tool.name, allowed]).toEqual([tool.name, tool.annotations?.readOnlyHint === true]);
    }
  });
});
