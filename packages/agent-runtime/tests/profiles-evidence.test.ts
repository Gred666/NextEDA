import { describe, expect, it } from "vitest";
import { BUILTIN_AGENT_PROFILES } from "../src/profiles.js";

// #357 step 4: a check plugin says what its conclusion rests on; the lead copies it rather than
// guessing, and binds the design file, not an export, so the host can fingerprint the objects.
describe("the lead records the dependencies a tool gave", () => {
  it("is told to copy dependsOn and reference and to invent none", () => {
    const lead = BUILTIN_AGENT_PROFILES.find((p) => p.name === "lead");
    expect(lead?.systemPrompt).toContain("workspace_record_evidence");
    expect(lead?.systemPrompt).toContain("copy each suggestion's `dependsOn` and `reference` exactly");
    expect(lead?.systemPrompt).toContain("the design file it was exported from");
    expect(lead?.systemPrompt).toContain("Never write a `dependsOn` that no tool gave you");
  });
});
