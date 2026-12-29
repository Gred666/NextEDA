import { describe, expect, it } from "vitest";
import { BUILTIN_AGENT_PROFILES } from "../src/profiles.js";

// #588: zero-IR Merkle DAG evidence workflow — the lead relies on host-recorded signed Activities
// and Observations, binds 100% of checked project-relative files, links req/decision/datasheet/unit
// dependencies without inventing circuit-object pseudo-IR keys, uses `supersedes` when fixing
// earlier failures, and checks `workspace_requirements_matrix` / `workspace_recheck_plan`.
describe("the lead follows the zero-IR DAG evidence workflow", () => {
  it("guides file coverage, DAG argumentation edges, RTM, and forbids pseudo-IR keys", () => {
    const lead = BUILTIN_AGENT_PROFILES.find((p) => p.name === "lead");
    expect(lead?.systemPrompt).toContain("workspace_record_evidence");
    expect(lead?.systemPrompt).toContain("100% file coverage");
    expect(lead?.systemPrompt).toContain("Do not invent circuit-object pseudo-IR keys");
    expect(lead?.systemPrompt).toContain("supersedes");
    expect(lead?.systemPrompt).toContain("workspace_requirements_matrix");
    expect(lead?.systemPrompt).toContain("workspace_recheck_plan");
  });

  it("is told to cite the run and to call its own scripts inference (#452)", () => {
    const lead = BUILTIN_AGENT_PROFILES.find((p) => p.name === "lead");
    expect(lead?.systemPrompt).toContain("A `pass` with source `tool` needs `run`");
    expect(lead?.systemPrompt).toContain(
      "What you computed yourself, with a script or a command, is `inference`",
    );
  });
});
