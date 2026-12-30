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

  it("names a stale review until a later one covers what it was about", () => {
    const stale = entry(1, { stale: true, dependsOn: ["part:R5"] });
    expect(reviewGap([stale], [])).toEqual({ reason: "changed_since_review", records: [stale] });
    // Another file, same file without the object, same subject alone, or empty scope answers nothing.
    for (const other of [
      entry(2, { boundFiles: { "b.sch": "h" }, dependsOn: ["part:R5"] }),
      entry(2),
      entry(2, { subject: "review 1", boundFiles: { "b.sch": "h" } }),
      entry(2, { boundFiles: {}, dependsOn: [] }),
    ]) {
      expect(reviewGap([stale, other], [])).toEqual({ reason: "changed_since_review", records: [stale] });
    }
    expect(reviewGap([stale, entry(2, { dependsOn: ["part:R5"] })], [])).toBeUndefined();
    // The objects alone, without the file, do not answer it either.
    const objectsOnly = entry(2, { boundFiles: {}, dependsOn: ["part:R5"] });
    expect(reviewGap([stale, objectsOnly], [])?.reason).toBe("changed_since_review");
  });

  it("leaves out what the host set aside: a replaced review, or one of a discarded copy", () => {
    const archived = "work copy r1 was discarded";
    const old = entry(1, { stale: true, archived, review: found });
    expect(reviewGap([old, entry(2, { boundFiles: { "b.sch": "h" } })], [])).toBeUndefined();
    // It is no review of the project either.
    expect(reviewGap([entry(1, { stale: true, archived })], [])).toEqual({ reason: "no_review" });
  });

  it("only lets a post-change review covering the same files and objects clear found issues", () => {
    const whole = entry(1, { stale: true, boundFiles: {} });
    expect(reviewGap([whole, entry(2)], [])?.reason).toBe("changed_since_review");
    expect(reviewGap([whole, entry(2, { boundFiles: {} })], [])?.reason).toBe("changed_since_review");

    // Unchanged issues_found: no "no_issues" review can clear it before a change happens,
    // even with identical files, objects, and subject.
    const problem = entry(2, {
      stale: false,
      boundFiles: { "a.pcb": "h1" },
      dependsOn: ["part:R5"],
      review: found,
    });
    expect(reviewGap([entry(1), problem], [])).toEqual({ reason: "review_found_issues", records: [problem] });
    for (const noChange of [
      entry(3, { boundFiles: { "a.pcb": "h1" }, dependsOn: ["part:R5"], subject: "review 2" }),
      entry(3, { boundFiles: {}, dependsOn: [] }),
      entry(3, { subject: "review 2", boundFiles: { "b.sch": "h1" } }),
    ]) {
      expect(reviewGap([problem, noChange], [])).toEqual({
        reason: "review_found_issues",
        records: [problem],
      });
    }

    // After a change makes the issues_found review stale, only a later fresh no_issues review
    // covering all its files and objects clears it; matching subject or empty scope does not.
    const fixedProblem = entry(2, {
      stale: true,
      boundFiles: { "a.pcb": "h1" },
      dependsOn: ["part:R5"],
      review: found,
    });
    for (const insufficient of [
      entry(3, { subject: "review 2", boundFiles: { "b.sch": "h2" } }),
      entry(3, { boundFiles: {}, dependsOn: [] }),
      entry(3, { boundFiles: { "a.pcb": "h2" } }),
      entry(3, { boundFiles: {}, dependsOn: ["part:R5"] }),
    ]) {
      expect(reviewGap([fixedProblem, insufficient], [])).toEqual({
        reason: "changed_since_review",
        records: [fixedProblem],
      });
    }
    expect(
      reviewGap(
        [fixedProblem, entry(3, { boundFiles: { "a.pcb": "h2", "b.sch": "h2" }, dependsOn: ["part:R5"] })],
        [],
      ),
    ).toBeUndefined();
  });

  it("does not let a review of objects alone answer one about files", () => {
    const problem = entry(1, { review: found });
    const objectsOnly = entry(2, { boundFiles: {}, dependsOn: ["req:R-2"] });
    expect(reviewGap([problem, objectsOnly], [])?.reason).toBe("review_found_issues");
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
