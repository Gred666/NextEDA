// #313: let the model look at the pictures its own tools rendered. A plugin tool that
// draws returns the files it wrote as `resource_link` blocks; the runtime lists
// them in the tool result and offers `open_image`, which reads one through the host's
// `resources/read`. Only links the host itself returned in this conversation can be opened, so the
// tool cannot be pointed at any other file. Nothing is attached until the model asks, and a large
// picture is shrunk, or cut down to the region the model names, before it goes into the request.

import { MAX_TOOL_IMAGE_BYTES } from "./images.js";
import type { HostMcpGateway, HostResourceLink } from "./mcp-client.js";
import type { ImageBlock, TextBlock, ToolSpec } from "./models/types.js";
import {
  cropRgba,
  decodePng,
  encodePng,
  isPng,
  type PixelRegion,
  PngError,
  pngSize,
  shrinkRgba,
} from "./png.js";

export const OPEN_IMAGE_TOOL_NAME = "open_image";
/** Longer side of the picture the model gets by default: the largest size vendors take without shrinking it again. */
export const DEFAULT_IMAGE_MAX_SIDE = 1568;
const MIN_IMAGE_MAX_SIDE = 64;
/** At most this many linked files are listed in one tool result. */
const MAX_LISTED_LINKS = 40;

/** `nexteda://run/<plugin slug>/<run id>/<file>`: the files a plugin wrote in one host run directory. */
const RUN_FILE_URI =
  /^nexteda:\/\/run\/[A-Za-z0-9][A-Za-z0-9._-]{0,63}\/[0-9]{13}-[0-9a-f]{8}(?:-page)?\/[^?#\\]+$/;
/** `nexteda://run/<plugin slug>/<run id>/`: one plugin call, which evidence cites as its `run` (#452). */
const RUN_INDEX_URI = /^nexteda:\/\/run\/[A-Za-z0-9][A-Za-z0-9._-]{0,63}\/[0-9]{13}-[0-9a-f]{8}(?:-page)?\/$/;
const IMAGE_TYPES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);

export const OPEN_IMAGE_SPEC: ToolSpec = {
  name: OPEN_IMAGE_TOOL_NAME,
  description:
    "Look at a picture a tool rendered in this conversation (for example a drawing of a schematic page). " +
    "`uri` must be one of the nexteda://run/... links listed under [linked files] in an earlier tool result; no other file can be opened. " +
    `The picture is shrunk so its longer side is at most \`maxSide\` pixels (default ${DEFAULT_IMAGE_MAX_SIDE}). ` +
    "To read small text such as designators, pass `region` (pixels of the original picture, which the result reports) to see that part at full detail. " +
    "Open a picture only when you need to check how it looks; each one costs context.",
  input_schema: {
    type: "object",
    required: ["uri"],
    properties: {
      uri: { type: "string", description: "A nexteda://run/... link from an earlier tool result." },
      region: {
        type: "object",
        description: "Part of the original picture to look at, in its pixels.",
        required: ["x", "y", "width", "height"],
        properties: {
          x: { type: "number", minimum: 0 },
          y: { type: "number", minimum: 0 },
          width: { type: "number", exclusiveMinimum: 0 },
          height: { type: "number", exclusiveMinimum: 0 },
        },
        additionalProperties: false,
      },
      maxSide: { type: "number", minimum: MIN_IMAGE_MAX_SIDE, maximum: DEFAULT_IMAGE_MAX_SIDE },
    },
    additionalProperties: false,
  },
  annotations: { readOnlyHint: true, openWorldHint: false },
};

/** The runs and run files the host linked in this conversation; `open_image` opens nothing else. */
export class LinkedRunFiles {
  private readonly links = new Map<string, HostResourceLink>();
  /** `nexteda://run/<plugin slug>/<run id>` of every run the host linked. */
  private readonly runs = new Set<string>();

  /**
   * Records the run-file links of one tool result and returns the text that lists them for the model,
   * after the link of the run itself, without which the model could not say which call a conclusion
   * came from.
   * The host names a plugin's tools `<plugin slug>__<tool>` and links that plugin's runs under the
   * same slug; a link to any other run came from the plugin's own text, not from the host, and is
   * left out, so one plugin cannot point the model at another plugin's files.
   */
  add(
    links: readonly HostResourceLink[] | undefined,
    can: { openImages: boolean; readFiles: boolean },
    toolName: string,
  ): string {
    const ownLinks = ownRunLinks(links, toolName);
    const run = runIndexLink(links, toolName);
    const runLine = run ? `[run] ${run.uri}` : "";
    const runLinks = ownLinks.filter((l) => isRunFileUri(l.uri));
    if (runLinks.length === 0) return runLine;
    for (const link of runLinks) {
      this.links.set(link.uri, link);
      this.runs.add(runOf(link.uri));
    }
    const lines = runLinks.slice(0, MAX_LISTED_LINKS).map((l) => {
      const mime = l.mimeType ? ` (${l.mimeType})` : "";
      return `- ${l.uri}${mime}`;
    });
    if (runLinks.length > MAX_LISTED_LINKS) lines.push(`- … ${runLinks.length - MAX_LISTED_LINKS} more`);
    const hints = [
      // The host swaps a link that is a whole argument of a plugin tool for the real path.
      " Where a plugin tool wants a path, give it a link from here, or the link of a folder above it.",
      can.openImages && runLinks.some((l) => looksLikeImage(l))
        ? ` Look at a picture with ${OPEN_IMAGE_TOOL_NAME} {"uri": "<one of these>"}.`
        : "",
      can.readFiles && runLinks.some((l) => !looksLikeImage(l))
        ? ` Read a text file with read_run_file {"uri": "<one of these>"}; a path the tool named that is not listed is ${runOf((runLinks[0] as HostResourceLink).uri)}/<path>.`
        : "",
    ];
    return `${runLine}${runLine && "\n"}[linked files] The tool wrote these files.${hints.join("")}\n${lines.join("\n")}`;
  }

  get(uri: string): HostResourceLink | undefined {
    return this.links.get(uri);
  }

  /** Whether the link names a file inside a run the host linked, listed one by one or not. */
  inLinkedRun(uri: string): boolean {
    return isRunFileUri(uri) && this.runs.has(runOf(uri)) && hasPlainPath(uri);
  }

  get size(): number {
    return this.links.size;
  }
}

/** The links in a tool's result that lead to runs of its own plugin. */
export function ownRunLinks(
  links: readonly HostResourceLink[] | undefined,
  toolName: string,
): HostResourceLink[] {
  const slug = pluginSlugOf(toolName);
  return (links ?? []).filter((l) => slug !== undefined && runSlugOf(l.uri) === slug);
}

/** The link by which the host names one call of a plugin's tool, from that call's result. */
export function runIndexLink(
  links: readonly HostResourceLink[] | undefined,
  toolName: string,
): HostResourceLink | undefined {
  // The host adds its link after whatever the plugin returned, so the last one is the host's.
  return ownRunLinks(links, toolName).findLast((l) => RUN_INDEX_URI.test(l.uri));
}

/** `acme_viewer` for `acme_viewer__draw`; undefined for a host tool. */
function pluginSlugOf(toolName: string): string | undefined {
  const at = toolName.indexOf("__");
  return at > 0 ? toolName.slice(0, at) : undefined;
}

function runSlugOf(uri: string): string | undefined {
  if (!uri.startsWith(RUN_URI_PREFIX)) return undefined;
  return uri.slice(RUN_URI_PREFIX.length).split("/", 1)[0] ?? "";
}

const RUN_URI_PREFIX = "nexteda://run/";

/** `nexteda://run/<plugin slug>/<run id>` of a run-file link. */
function runOf(uri: string): string {
  return uri.split("/", 5).join("/");
}

/** No step of the path climbs out or hides a separator behind percent-encoding. */
function hasPlainPath(uri: string): boolean {
  return uri
    .split("/")
    .slice(5)
    .every((segment) => {
      let name: string;
      try {
        name = decodeURIComponent(segment);
      } catch {
        return false;
      }
      return name !== "" && name !== "." && name !== ".." && !/[/\\:\0]/.test(name);
    });
}

export function isRunFileUri(uri: string): boolean {
  return RUN_FILE_URI.test(uri) && !uri.split("/").some((seg) => seg === ".." || seg === ".");
}

function looksLikeImage(link: HostResourceLink): boolean {
  if (link.mimeType) return link.mimeType.startsWith("image/");
  return /\.(png|jpe?g|gif|webp|svg)$/i.test(link.uri);
}

export interface OpenImageResult {
  isError: boolean;
  blocks: (TextBlock | ImageBlock)[];
}

const error = (text: string): OpenImageResult => ({ isError: true, blocks: [{ type: "text", text }] });

function readRegion(value: unknown): PixelRegion | undefined | string {
  if (value === undefined) return undefined;
  if (!value || typeof value !== "object") return "region must be an object with x, y, width and height";
  const r = value as Record<string, unknown>;
  const nums = ["x", "y", "width", "height"].map((k) => r[k]);
  if (!nums.every((n) => typeof n === "number" && Number.isFinite(n))) {
    return "region needs numeric x, y, width and height";
  }
  const [x, y, width, height] = nums as number[];
  if ((x as number) < 0 || (y as number) < 0 || (width as number) <= 0 || (height as number) <= 0) {
    return "region x and y must be 0 or more, width and height more than 0";
  }
  return { x: x as number, y: y as number, width: width as number, height: height as number };
}

export async function openImage(
  args: Record<string, unknown>,
  linked: LinkedRunFiles,
  host: HostMcpGateway | undefined,
): Promise<OpenImageResult> {
  const uri = typeof args.uri === "string" ? args.uri : "";
  if (!isRunFileUri(uri) || !linked.get(uri)) {
    return error(
      `${OPEN_IMAGE_TOOL_NAME} opens only the nexteda://run/... files a tool linked earlier in this conversation; ${JSON.stringify(uri)} is not one of them.`,
    );
  }
  const region = readRegion(args.region);
  if (typeof region === "string") return error(region);
  const maxSide =
    typeof args.maxSide === "number" && Number.isFinite(args.maxSide)
      ? Math.min(DEFAULT_IMAGE_MAX_SIDE, Math.max(MIN_IMAGE_MAX_SIDE, Math.round(args.maxSide)))
      : DEFAULT_IMAGE_MAX_SIDE;
  if (!host?.readResourceContents) return error("This host connection cannot read linked files.");

  let contents: Awaited<ReturnType<NonNullable<HostMcpGateway["readResourceContents"]>>>;
  try {
    contents = await host.readResourceContents(uri);
  } catch (err) {
    return error(
      `Could not read ${uri}: ${(err as Error).message}. The host keeps only the newest runs per plugin; run the tool again for a fresh picture.`,
    );
  }
  const mime = (contents.mimeType ?? linked.get(uri)?.mimeType ?? "").toLowerCase();
  if (contents.blob === undefined) {
    const kind = mime === "image/svg+xml" || uri.toLowerCase().endsWith(".svg") ? "an SVG drawing" : "text";
    return error(
      `${uri} is ${kind}, not a picture the model can look at. Open the PNG the tool wrote next to it.`,
    );
  }
  const bytes = Buffer.from(contents.blob, "base64");

  if (isPng(bytes)) {
    try {
      const original = pngSize(bytes);
      let image = decodePng(bytes);
      if (region) image = cropRgba(image, region);
      const cut = { width: image.width, height: image.height };
      image = shrinkRgba(image, maxSide);
      const png = encodePng(image);
      if (png.length > MAX_TOOL_IMAGE_BYTES) {
        return error(`The picture is still ${png.length} bytes after shrinking; open a smaller region.`);
      }
      const where = region
        ? `region x=${Math.floor(region.x)} y=${Math.floor(region.y)} ${cut.width}x${cut.height} of the ${original.width}x${original.height} original`
        : `the whole ${original.width}x${original.height} picture`;
      const scaled =
        image.width === cut.width
          ? "at full detail"
          : `shrunk to ${image.width}x${image.height} (1 pixel here is ${(cut.width / image.width).toFixed(2)} original pixels)`;
      return {
        isError: false,
        blocks: [
          { type: "text", text: `${uri}: ${where}, ${scaled}.` },
          { type: "image", media_type: "image/png", data: png.toString("base64") },
        ],
      };
    } catch (err) {
      if (err instanceof PngError) return error(`${uri} could not be read as a PNG: ${err.message}.`);
      throw err;
    }
  }

  if (!IMAGE_TYPES.has(mime)) {
    return error(`${uri} is ${mime || "an unknown kind of file"}, not a picture the model can look at.`);
  }
  if (region || bytes.length > MAX_TOOL_IMAGE_BYTES) {
    return error(
      `Only PNG pictures can be cut or shrunk; ${uri} is ${mime}${region ? "" : ` and ${bytes.length} bytes`}.`,
    );
  }
  return {
    isError: false,
    blocks: [
      { type: "text", text: `${uri}: the whole picture as written (${mime}, not resized).` },
      { type: "image", media_type: mime, data: contents.blob },
    ],
  };
}
