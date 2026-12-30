import { describe, expect, it } from "vitest";
import { BUILTIN_AGENT_PROFILES } from "../src/profiles.js";

// #357 step 4: a check plugin says what its conclusion rests on; the lead copies it rather than
// guessing, binds the design file so the host can fingerprint the objects, and binds the exports a
// check lists when the conclusion is about those exports.
describe("the lead records the dependencies a tool gave", () => {
  it("is told to copy dependsOn and reference and to invent none", () => {
    const lead = BUILTIN_AGENT_PROFILES.find((p) => p.name === "lead");
    expect(lead?.systemPrompt).toContain("workspace_record_evidence");
    expect(lead?.systemPrompt).toContain("copy each suggestion's `dependsOn` and `reference` exactly");
    expect(lead?.systemPrompt).toContain("the design file it was exported from");
    // A check of the exports themselves (the manufacturing cross-check) lists them; they are bound too.
    expect(lead?.systemPrompt).toContain("every file a suggestion lists in its own `files`");
    expect(lead?.systemPrompt).toContain("written relative to the project root");
    expect(lead?.systemPrompt).toContain("Write no other `dependsOn` that no tool gave you");
    // The host works out from these which requirements nobody has looked at (#588).
    expect(lead?.systemPrompt).toContain("Add `req:R-3` for every numbered requirement");
  });

  it("is told to cite the run and to call its own scripts inference (#452)", () => {
    const lead = BUILTIN_AGENT_PROFILES.find((p) => p.name === "lead");
    expect(lead?.systemPrompt).toContain("A `pass` with source `tool` needs `run`");
    expect(lead?.systemPrompt).toContain(
      "What you computed yourself, with a script or a command, is `inference`",
    );
  });
});
