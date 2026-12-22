import { describe, expect, it } from "vitest";
import { isDesignator, splitRefs } from "./refs";

const known = new Set(["C3", "R1", "R2", "U1"]);
const refs = (text: string) => splitRefs(text, known).flatMap((p) => (typeof p === "string" ? [] : [p.ref]));

describe("位号识别", () => {
  it("中文里挨着的、引脚写法里的都认，原文一个字不少", () => {
    expect(refs("给C3补上容值，R1、R2是下拉；U1.3 悬空。")).toEqual(["C3", "R1", "R2", "U1"]);
    const pieces = splitRefs("给C3补上", known);
    expect(pieces).toEqual(["给", { ref: "C3" }, "补上"]);
  });

  it("型号、网络名、图里没有的不认", () => {
    expect(refs("ESP32-C3 模组、SHT40-AD1B-R2、TPD4E05U06、U1-A、R1_EN、V1.C3、R9、c3")).toEqual([]);
    expect(splitRefs("C3", new Set())).toEqual(["C3"]);
  });

  it("什么算位号", () => {
    expect(["R1", "U12", "LED1", "SW2"].every(isDesignator)).toBe(true);
    expect(["5.1kΩ", "GND", "V1.0x", "ESP32-C3"].some(isDesignator)).toBe(false);
  });
});
