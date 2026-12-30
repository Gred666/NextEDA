import { describe, expect, it } from "vitest";
import type { ExportStatus } from "../shared/agent-protocol";
import { EXPORT_TIMEOUT_MS, EXPORT_TOOL, exportBundle } from "./export-bundle";

async function run(
  result: () => Promise<{ isError: boolean; text: string; structuredContent?: Record<string, unknown> }>,
) {
  const seen: ExportStatus[] = [];
  const calls: unknown[] = [];
  await exportBundle(
    {
      callTool: async (name, args, options) => {
        calls.push([name, args, options?.timeoutMs]);
        return result();
      },
    },
    "D:/out/p.zip",
    (s) => seen.push(s),
  );
  return { seen, calls };
}

describe("导出交付包", () => {
  it("先报进行中，成功后报文件数和大小；只带用户选的路径", async () => {
    const { seen, calls } = await run(async () => ({
      isError: false,
      text: "{}",
      structuredContent: { outputPath: "D:/out/p.zip", fileCount: 7, totalBytes: 1234 },
    }));
    expect(seen).toEqual([
      { state: "running", path: "D:/out/p.zip" },
      { state: "done", path: "D:/out/p.zip", fileCount: 7, totalBytes: 1234 },
    ]);
    expect(calls).toEqual([[EXPORT_TOOL, { outputPath: "D:/out/p.zip" }, EXPORT_TIMEOUT_MS]]);
  });

  it("签名的密钥编号、提到本机文件夹的文件、没放进包的一起报", async () => {
    const structuredContent = {
      fileCount: 1,
      totalBytes: 1,
      keyId: "ab12-cd34",
      namesLocalFolders: ["docs/a.md", 5],
      leftOut: [{ path: "references/", files: 2, why: "manuals" }, null, { files: 1 }],
    };
    const { seen } = await run(async () => ({ isError: false, text: "{}", structuredContent }));
    expect(seen.at(-1)).toMatchObject({
      keyId: "ab12-cd34",
      namesLocalFolders: ["docs/a.md"],
      leftOut: ["references/"],
    });
  });

  it("宿主回错误：报失败并带原话；调用抛错也报失败，不抛出去", async () => {
    expect(
      (await run(async () => ({ isError: true, text: "refused in readonly mode" }))).seen.at(-1),
    ).toEqual({
      state: "failed",
      path: "D:/out/p.zip",
      message: "refused in readonly mode",
    });
    expect(
      (
        await run(async () => {
          throw new Error("Request timed out");
        })
      ).seen.at(-1),
    ).toMatchObject({ state: "failed", message: "Request timed out" });
    expect((await run(async () => ({ isError: true, text: " " }))).seen.at(-1)).toMatchObject({
      message: "没有说明原因",
    });
  });
});
