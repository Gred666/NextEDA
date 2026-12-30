import { describe, expect, it } from "vitest";
import { parseAgentProfileMarkdown } from "../src/profiles.js";
import { type ListedEvidence, parseSubmission, reviewGap, reviewRecordArgs } from "../src/review.js";

// #437: which recorded reviews still cover an irreversible step. The path through a real host is in
// testcases/lib/review.test.mjs.

const entry = (id: number, over: Partial<ListedEvidence> = {}): ListedEvidence => ({
  id,
  subject: `review ${id}`,
  stale: false,
  boundFiles: { "a.pcb": "h" },
  review: { independent: true, outcome: "no_issues" },
  ...over,
});
const found = { independent: true, outcome: "issues_found" } as const;

describe("reviewGap", () => {
  it("counts only independent reviews that reached a verdict", () => {
    expect(reviewGap([], [])).toEqual({ reason: "no_review" });
    expect(reviewGap([entry(1, { review: undefined })], [])).toEqual({ reason: "no_review" });
    expect(reviewGap([entry(1, { review: { independent: false, outcome: "no_issues" } })], [])).toEqual({
      reason: "no_review",
    });
    expect(reviewGap([entry(1, { review: { independent: true, outcome: "incomplete" } })], [])).toEqual({
      reason: "no_review",
    });
    expect(reviewGap([entry(1)], [])).toBeUndefined();
    // An unfinished review that has since gone stale is not one to redo by name.
    const unfinished = entry(2, { stale: true, review: { independent: true, outcome: "incomplete" } });
    expect(reviewGap([entry(1), unfinished], [])).toBeUndefined();
  });

  it("names a stale review, and found issues, until the host says a later one answers them", () => {
    const stale = entry(1, { stale: true });
    expect(reviewGap([stale, entry(2)], [])).toEqual({ reason: "changed_since_review", records: [stale] });
    const problem = entry(1, { review: found });
    expect(reviewGap([problem, entry(2)], [])).toEqual({ reason: "review_found_issues", records: [problem] });
    const answered = { archived: "#2 is the same check made later", stale: true };
    expect(reviewGap([entry(1, { review: found, ...answered }), entry(2)], [])).toBeUndefined();
  });

  it("leaves out what the host set aside: a replaced review, or one of a discarded copy", () => {
    const archived = "work copy r1 was discarded";
    const old = entry(1, { stale: true, archived, review: found });
    expect(reviewGap([old, entry(2, { boundFiles: { "b.sch": "h" } })], [])).toBeUndefined();
    // It is no review of the project either.
    expect(reviewGap([entry(1, { stale: true, archived })], [])).toEqual({ reason: "no_review" });
  });

  it("does not take a review of objects alone for one of files", () => {
    const objectsOnly = entry(2, { boundFiles: {}, dependsOn: ["req:R-2"] });
    expect(reviewGap([objectsOnly], ["b.sch"])).toEqual({ reason: "not_covered", files: ["b.sch"] });
  });

  it("asks for the files a promotion overwrites to be among the reviewed ones", () => {
    expect(reviewGap([entry(1)], ["a.pcb"])).toBeUndefined();
    expect(reviewGap([entry(1)], ["a.pcb", "b.sch"])).toEqual({ reason: "not_covered", files: ["b.sch"] });
    expect(reviewGap([entry(1, { boundFiles: {} })], ["b.sch"])).toBeUndefined();
  });
});

describe("a submitted verdict", () => {
  it("is never a pass, and binds the files the brief and the reviewer named", () => {
    const parsed = parseSubmission({ subject: "s", summary: "r", outcome: "no_issues", files: ["x\\y"] });
    if ("error" in parsed) throw new Error(parsed.error);
    expect(reviewRecordArgs(parsed, ["a.pcb", "x/y"])).toEqual({
      subject: "s",
      verdict: "unverified",
      source: "inference",
      reference: "r",
      files: ["a.pcb", "x/y"],
    });
    expect(reviewRecordArgs({ ...parsed, outcome: "issues_found", files: [] }, [])).toEqual({
      subject: "s",
      verdict: "fail",
      source: "inference",
      reference: "r",
    });
    expect(parseSubmission({ subject: "s", summary: "r", outcome: "pass" })).toHaveProperty("error");
    expect(parseSubmission({ subject: " ", summary: "r", outcome: "no_issues" })).toHaveProperty("error");
  });

  it("binds the work copy when a named path is inside one", () => {
    const parsed = parseSubmission({ subject: "s", summary: "r", outcome: "no_issues" });
    if ("error" in parsed) throw new Error(parsed.error);
    expect(reviewRecordArgs(parsed, [".nexteda\\workcopy\\w1\\hardware\\a.pcb"])).toMatchObject({
      files: ["hardware/a.pcb"],
      runId: "w1",
    });
    expect(reviewRecordArgs({ ...parsed, runId: "w2" }, [".nexteda/workcopy/w2"])).toEqual({
      subject: "s",
      verdict: "unverified",
      source: "inference",
      reference: "r",
      runId: "w2",
    });
  });

  it("needs a read-only profile", () => {
    const profile = (lines: string) =>
      parseAgentProfileMarkdown(`---\n${lines}\n---\nbody`, "checker", "project");
    expect(profile("review: true").review).toBe(true);
    expect(profile("description: reads a datasheet").review).toBeUndefined();
    expect(() => profile("review: true\nreadOnly: false")).toThrow(/readOnly/);
    expect(() => profile("review: yes")).toThrow(/true 或 false/);
  });
});
