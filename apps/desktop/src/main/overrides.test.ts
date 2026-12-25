import { describe, expect, it } from "vitest";
import { dropOverrides } from "./overrides";

describe("dropOverrides", () => {
  const given = () => ({ NEXTEDA_HOST_BIN: "x.exe", nexteda_data_dir: "d", PATH: "p" });

  it("removes every override from a packaged app", () => {
    const env = given();
    dropOverrides(env, true);
    expect(env).toEqual({ PATH: "p" });
  });

  it("leaves development and tests as they are", () => {
    const env = given();
    dropOverrides(env, false);
    expect(env).toEqual(given());
  });
});
