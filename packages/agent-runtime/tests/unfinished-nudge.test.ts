import { describe, expect, it } from "vitest";
import { saysItWillAct } from "../src/unfinished-nudge.js";
import { ANNOUNCED, FINISHED, MISSED, NEEDLESS } from "./fixtures/reply-endings.js";

describe("what counts as announced", () => {
  it.each(ANNOUNCED)("announced: %s", (text) => expect(saysItWillAct(text)).toBe(true));
  it.each(FINISHED)("not announced: %s", (text) => expect(saysItWillAct(text)).toBe(false));
  // Known gaps. One that is closed is good news: move the sentence up.
  it.each(MISSED)("missed: %s", (text) => expect(saysItWillAct(text)).toBe(false));
  it("is quick on a reply that repeats itself", () => {
    const started = performance.now();
    for (const piece of ["先", "把", " ", "「", "now "]) saysItWillAct(`我先${piece.repeat(50_000)}跑`);
    expect(performance.now() - started).toBeLessThan(500);
  });
  it.each(NEEDLESS)("needless: %s", (text) => expect(saysItWillAct(text)).toBe(true));
});
