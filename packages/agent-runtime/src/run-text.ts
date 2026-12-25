// #394: let the model read the text files its tools wrote. A review tool, for example, writes one packet per
// part of the schematic and asks the model to read each; those files sit in the host's run directory,
// which `workspace_read_file` does not reach. `read_run_file` reads one through the host's
// `resources/read`, and only in runs the host itself linked in this conversation.

import type { HostMcpGateway } from "./mcp-client.js";
import type { ToolSpec } from "./models/types.js";
import type { LinkedRunFiles } from "./run-images.js";
import { OPEN_IMAGE_TOOL_NAME } from "./run-images.js";
import { readPart } from "./tool-output.js";

export const READ_RUN_FILE_TOOL_NAME = "read_run_file";

export const READ_RUN_FILE_SPEC: ToolSpec = {
  name: READ_RUN_FILE_TOOL_NAME,
  description:
    "Read a text file a tool wrote in this conversation (JSON, CSV, Markdown, netlist, log, SVG source), for example a review packet. " +
    "`uri` is a nexteda://run/<plugin>/<run>/<path> link from [linked files] in an earlier tool result, or another path inside the same run, such as packets/power.json that the tool named. " +
    "Search with `query` (plain words, any case, all in one passage; returns offsets), or select a JSON subtree with `pointer` (RFC 6901, e.g. /components/0) and/or a character range with `offset` and `limit`; the header says where the next part starts.",
  input_schema: {
    type: "object",
    required: ["uri"],
    properties: {
      uri: { type: "string", description: "A nexteda://run/... link of a run linked earlier." },
      pointer: { type: "string" },
      query: { type: "string" },
      offset: { type: "number" },
      limit: { type: "number", description: "Characters per read: 8000 by default, 32000 at most." },
    },
    additionalProperties: false,
  },
  annotations: { readOnlyHint: true, openWorldHint: false },
};

/** Never throws: problems come back as error results. */
export async function readRunFile(
  args: Record<string, unknown>,
  linked: LinkedRunFiles,
  host: HostMcpGateway | undefined,
  /** Applied to the whole file before a part is cut out, so a part can't hold half a key. */
  clean: (text: string) => string = (text) => text,
): Promise<{ text: string; isError: boolean }> {
  const fail = (text: string) => ({ text, isError: true });
  const uri = typeof args.uri === "string" ? args.uri : "";
  if (!linked.inLinkedRun(uri)) {
    return fail(
      `${READ_RUN_FILE_TOOL_NAME} reads only files of runs a tool linked earlier in this conversation; ${JSON.stringify(uri)} is not in one of them. Give the whole link, nexteda://run/<plugin>/<run>/<path>.`,
    );
  }
  if (!host?.readResourceContents) return fail("This host connection cannot read linked files.");
  let contents: Awaited<ReturnType<NonNullable<HostMcpGateway["readResourceContents"]>>>;
  try {
    contents = await host.readResourceContents(uri);
  } catch (err) {
    return fail(
      `Could not read ${uri}: ${(err as Error).message}. Check the path against the tool's result; the host keeps only the newest runs per plugin, so an old run may have to be done again.`,
    );
  }
  if (contents.text === undefined) {
    const mime = contents.mimeType ?? "an unknown kind of file";
    const how = mime.startsWith("image/") ? ` Look at it with ${OPEN_IMAGE_TOOL_NAME}.` : "";
    return fail(`${uri} is ${mime}, not text.${how}`);
  }
  return readPart(clean(contents.text), args, `run_file ${uri}`, uri);
}
