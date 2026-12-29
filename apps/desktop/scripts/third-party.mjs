// Third-party code that ends up inside the Windows installer, for THIRD-PARTY-NOTICES.txt.
// Zero third-party dependencies (Node built-ins only), like stage-resources.mjs.
//
// - npm: electron-vite bundles everything the app imports into `out/` (electron-builder ships only `out/**`),
//   so the packages to credit are the ones `apps/desktop/src` imports at run time, the dependencies of the
//   workspace packages it imports (`@nexteda/agent-runtime`), and their dependencies, as pnpm installed them.
// - Rust: the crates compiled into the staged executables (`nexteda-host`, `nexteda-cred`, `nexteda-pkg` and the
//   bare-name plugin executables), taken from `cargo metadata` for the installer's target, normal dependencies only
//   (build- and dev-dependencies are not shipped). Proc-macro crates are normal dependencies and stay
//   listed with what they depend on: the code they generate is compiled into the executables.
// A package with neither a license expression nor a license file fails the collection: the notices
// must never silently leave something out.
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

export const INSTALLER_TARGET = "x86_64-pc-windows-msvc";
const LICENSE_FILE_RE = /^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)([-._].*)?$/i;
const MAX_LICENSE_FILE_BYTES = 256 * 1024;
const SOURCE_EXTS = [".ts", ".tsx", ".mts", ".cts", ".js", ".mjs", ".jsx"];
const TEST_FILE_RE = /\.(test|spec)\.[cm]?[jt]sx?$/;

/** Bare package name of an import specifier, or null for relative, `node:` and URL-like specifiers. */
export function packageNameOf(specifier) {
  if (!specifier || specifier.startsWith(".") || specifier.startsWith("/") || /^[a-z]+:/i.test(specifier)) {
    return null;
  }
  const clean = specifier.split("?")[0];
  const parts = clean.split("/");
  if (clean.startsWith("@")) return parts.length >= 2 ? `${parts[0]}/${parts[1]}` : null;
  return parts[0];
}

/**
 * Packages a source tree imports at run time: `import … from`, `export … from`, side-effect imports and
 * dynamic `import()`. Type-only imports and test files are skipped (they are not in the bundle).
 */
export function runtimeImports(srcDir) {
  const names = new Set();
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name !== "node_modules") walk(full);
      } else if (SOURCE_EXTS.some((ext) => entry.name.endsWith(ext)) && !TEST_FILE_RE.test(entry.name)) {
        for (const spec of importSpecifiers(fs.readFileSync(full, "utf8"))) {
          const name = packageNameOf(spec);
          if (name) names.add(name);
        }
      }
    }
  };
  walk(srcDir);
  return [...names].sort();
}

export function importSpecifiers(source) {
  const specs = [];
  const statement = /(?:^|[\n;])\s*(import|export)\s+(type\s+)?([^;'"`]*?)\s*from\s*["']([^"']+)["']/g;
  for (const m of source.matchAll(statement)) {
    // `import type { X } from` and `import { type X, type Y } from` (every name a type) are erased.
    const clause = m[3] ?? "";
    const allTypes =
      /^\{([^}]*)\}$/.test(clause.trim()) &&
      clause
        .replace(/[{}]/g, "")
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean)
        .every((s) => s.startsWith("type "));
    if (!m[2] && !allTypes) specs.push(m[4]);
  }
  for (const m of source.matchAll(/(?:^|[\n;])\s*import\s*["']([^"']+)["']/g)) specs.push(m[1]);
  for (const m of source.matchAll(/\bimport\(\s*["']([^"']+)["']\s*\)/g)) specs.push(m[1]);
  return specs;
}

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

/** Where `name` resolves from `fromDir` the way Node does (walking up `node_modules`), as a real path. */
function resolvePackageDir(fromDir, name) {
  let dir = fromDir;
  for (;;) {
    const candidate = path.join(dir, "node_modules", ...name.split("/"));
    if (fs.existsSync(path.join(candidate, "package.json"))) return fs.realpathSync(candidate);
    const parent = path.dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
}

/** License files at the top of a package directory: name and text. */
export function licenseFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isFile() || !LICENSE_FILE_RE.test(entry.name)) continue;
    const file = path.join(dir, entry.name);
    if (fs.statSync(file).size > MAX_LICENSE_FILE_BYTES) continue;
    out.push({ name: entry.name, text: fs.readFileSync(file, "utf8") });
  }
  return out.sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * License files in a crate's subdirectories: the code it vendors (libgit2 inside libgit2-sys, zlib inside
 * libz-sys, Unicode tables inside regex-syntax) keeps its license next to itself. Named by relative path.
 */
function vendoredLicenseFiles(dir, prefix = "") {
  const out = [];
  for (const entry of fs.readdirSync(path.join(dir, prefix), { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const at = prefix ? `${prefix}/${entry.name}` : entry.name;
    for (const f of licenseFiles(path.join(dir, at))) out.push({ name: `${at}/${f.name}`, text: f.text });
    out.push(...vendoredLicenseFiles(dir, at));
  }
  return out.sort((a, b) => a.name.localeCompare(b.name));
}

function npmLicense(pkg) {
  if (typeof pkg.license === "string") return pkg.license;
  if (pkg.license && typeof pkg.license.type === "string") return pkg.license.type;
  if (Array.isArray(pkg.licenses)) return pkg.licenses.map((l) => l.type ?? l).join(" OR ");
  return null;
}

/**
 * npm packages bundled into the app: `roots` are package names imported from `fromDir`. Workspace packages
 * (resolved outside any `node_modules`) are ours: they are walked for their dependencies but not listed.
 */
export function collectNpmPackages({ fromDir, roots, workspace = {} }) {
  const found = new Map();
  const visited = new Set();
  const visit = (name, from, via) => {
    const dir = workspace[name] ?? resolvePackageDir(from, name);
    if (!dir)
      throw new Error(`npm package ${name} (imported by ${via}) is not installed; run pnpm install first`);
    if (visited.has(dir)) return;
    visited.add(dir);
    const pkg = readJson(path.join(dir, "package.json"));
    const ours = name in workspace || !dir.split(path.sep).includes("node_modules");
    if (!ours) {
      const key = `${pkg.name}@${pkg.version}`;
      const files = licenseFiles(dir);
      const license = npmLicense(pkg);
      if (!license && files.length === 0)
        throw new Error(`npm package ${key} states no license and ships no license file`);
      found.set(key, { name: pkg.name, version: pkg.version, license: license ?? "see license file", files });
    }
    const deps = { ...(pkg.dependencies ?? {}), ...(pkg.optionalDependencies ?? {}) };
    for (const dep of Object.keys(deps).sort()) {
      if (dep in (pkg.optionalDependencies ?? {}) && !resolvePackageDir(dir, dep)) continue; // not installed here
      visit(dep, dir, pkg.name);
    }
  };
  for (const name of roots) visit(name, fromDir, "the app");
  return [...found.values()].sort(
    (a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version),
  );
}

/** Workspace packages by name (`packages/*`): the desktop build aliases them to their sources. */
export function workspacePackages(repoRoot) {
  const out = {};
  const dir = path.join(repoRoot, "packages");
  for (const entry of fs.existsSync(dir) ? fs.readdirSync(dir, { withFileTypes: true }) : []) {
    const manifest = path.join(dir, entry.name, "package.json");
    if (entry.isDirectory() && fs.existsSync(manifest))
      out[readJson(manifest).name] = path.join(dir, entry.name);
  }
  return out;
}

/** What the desktop app bundles: run-time imports of `apps/desktop/src` (minus `electron`, which is the shell). */
export function desktopNpmPackages(repoRoot) {
  const desktopDir = path.join(repoRoot, "apps", "desktop");
  const roots = runtimeImports(path.join(desktopDir, "src")).filter((n) => n !== "electron");
  return collectNpmPackages({ fromDir: desktopDir, roots, workspace: workspacePackages(repoRoot) });
}

/**
 * Crates compiled into the executables `bins` (bin target names), from `cargo metadata` output for the
 * installer target. Normal dependencies only, proc-macro crates included; workspace members are ours and
 * not listed.
 */
export function cratesFromMetadata(metadata, bins) {
  const byId = new Map(metadata.packages.map((p) => [p.id, p]));
  const nodes = new Map(metadata.resolve.nodes.map((n) => [n.id, n]));
  const members = new Set(metadata.workspace_members);
  const starts = [];
  for (const bin of bins) {
    const pkg = metadata.packages.find(
      (p) => members.has(p.id) && p.targets.some((t) => t.kind.includes("bin") && t.name === bin),
    );
    if (!pkg) throw new Error(`no workspace package builds the executable ${bin}`);
    starts.push(pkg.id);
  }
  const seen = new Set();
  const crates = [];
  const stack = [...starts];
  while (stack.length) {
    const id = stack.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    const pkg = byId.get(id);
    if (!members.has(id)) {
      const dir = path.dirname(pkg.manifest_path);
      const files = fs.existsSync(dir) ? licenseFiles(dir) : [];
      if (
        pkg.license_file &&
        fs.existsSync(path.join(dir, pkg.license_file)) &&
        !files.some((f) => f.name === path.basename(pkg.license_file))
      ) {
        files.push({
          name: path.basename(pkg.license_file),
          text: fs.readFileSync(path.join(dir, pkg.license_file), "utf8"),
        });
      }
      if (!pkg.license && files.length === 0)
        throw new Error(`crate ${pkg.name} ${pkg.version} states no license and ships no license file`);
      if (fs.existsSync(dir))
        files.push(...vendoredLicenseFiles(dir).filter((v) => !files.some((f) => f.name === v.name)));
      crates.push({
        name: pkg.name,
        version: pkg.version,
        license: pkg.license ?? "see license file",
        files,
      });
    }
    for (const dep of nodes.get(id)?.deps ?? []) {
      if (dep.dep_kinds.some((k) => k.kind === null)) stack.push(dep.pkg);
    }
  }
  return crates.sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
}

export function cargoMetadata(repoRoot, target = INSTALLER_TARGET) {
  const run = spawnSync(
    "cargo",
    ["metadata", "--format-version", "1", "--locked", "--filter-platform", target],
    {
      cwd: repoRoot,
      encoding: "utf8",
      maxBuffer: 256 * 1024 * 1024,
    },
  );
  if (run.error || run.status !== 0) {
    throw new Error(`cargo metadata failed: ${run.error?.message ?? run.stderr?.trim() ?? run.status}`);
  }
  return JSON.parse(run.stdout);
}

/** Everything third-party for the notices: npm packages bundled into `out/`, crates in the staged executables. */
export function collectThirdParty({ repoRoot, bins, target = INSTALLER_TARGET, metadata }) {
  return {
    npm: desktopNpmPackages(repoRoot),
    rust: cratesFromMetadata(metadata ?? cargoMetadata(repoRoot, target), bins),
    target,
  };
}

/**
 * The notices text for a list of packages: one line per package (name, version, license), then each
 * distinct license file text once with the packages that ship it, so 300 copies of the MIT text become one.
 */
export function renderPackages(title, packages) {
  const lines = [title, "-".repeat(title.length)];
  const texts = new Map();
  for (const p of packages) {
    lines.push(`- ${p.name} ${p.version} — License: ${p.license}`);
    for (const f of p.files) {
      const norm = f.text.replace(/\r/g, "").trim();
      const key = crypto.createHash("sha256").update(norm).digest("hex");
      if (!texts.has(key)) texts.set(key, { text: norm, users: [] });
      texts.get(key).users.push(`${p.name} ${p.version} (${f.name})`);
    }
  }
  lines.push("");
  let n = 0;
  for (const { text, users } of texts.values()) {
    n += 1;
    lines.push(`[${title} license text ${n}] used by: ${users.join(", ")}`, "", text, "");
  }
  return lines;
}
