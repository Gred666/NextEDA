import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { buildThirdPartyNotices } from "./stage-resources.mjs";
import {
  cargoMetadata,
  collectNpmPackages,
  cratesFromMetadata,
  desktopNpmPackages,
  importSpecifiers,
  packageNameOf,
  renderPackages,
  runtimeImports,
  workspacePackages,
} from "./third-party.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..", "..", "..");
const NODE_META = JSON.parse(fs.readFileSync(path.join(HERE, "node-runtime.json"), "utf8"));
const NGSPICE_META = JSON.parse(fs.readFileSync(path.join(HERE, "ngspice-runtime.json"), "utf8"));

function writeFile(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content, "utf8");
}

function tempDir() {
  return fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-third-party-")));
}

test("only run-time imports count: type-only imports, relative paths, node: and tests do not", () => {
  const source = [
    'import { a } from "pkg-a";',
    'import type { T } from "pkg-type";',
    'import { type U, type V } from "pkg-types-only";',
    'import { type W, x } from "pkg-mixed";',
    'import {\n  multi,\n  line,\n} from "@scope/pkg-b/sub/path";',
    'import "pkg-side-effect";',
    'export { y } from "pkg-reexport";',
    'const lazy = await import("pkg-dynamic");',
    'import icon from "@material-symbols/svg-400/outlined/x.svg?raw";',
    'import fs from "node:fs";',
    'import { rel } from "./local";',
  ].join("\n");
  const names = importSpecifiers(source).map(packageNameOf).filter(Boolean).sort();
  assert.deepEqual(names, [
    "@material-symbols/svg-400",
    "@scope/pkg-b",
    "pkg-a",
    "pkg-dynamic",
    "pkg-mixed",
    "pkg-reexport",
    "pkg-side-effect",
  ]);

  const dir = tempDir();
  try {
    writeFile(path.join(dir, "src/a.tsx"), 'import x from "kept";\n');
    writeFile(path.join(dir, "src/a.test.tsx"), 'import v from "vitest";\n');
    assert.deepEqual(runtimeImports(path.join(dir, "src")), ["kept"]);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("npm: dependencies are followed through pnpm's layout; workspace packages are walked, not listed; a package with no license fails", () => {
  const dir = tempDir();
  try {
    const app = path.join(dir, "app");
    const store = path.join(dir, "store");
    const pkg = (at, json, license = "MIT License text") => {
      writeFile(path.join(at, "package.json"), JSON.stringify(json));
      if (license) writeFile(path.join(at, "LICENSE"), license);
    };
    // pnpm-like: app/node_modules/top -> store/top@1/node_modules/top, whose dependency sits beside it
    pkg(path.join(store, "top@1/node_modules/top"), {
      name: "top",
      version: "1.0.0",
      license: "MIT",
      dependencies: { leaf: "^2" },
    });
    pkg(
      path.join(store, "top@1/node_modules/leaf"),
      { name: "leaf", version: "2.0.0", license: { type: "ISC" } },
      "ISC text",
    );
    fs.mkdirSync(path.join(app, "node_modules"), { recursive: true });
    fs.symlinkSync(
      path.join(store, "top@1/node_modules/top"),
      path.join(app, "node_modules/top"),
      "junction",
    );
    // A workspace package, aliased by name (like @nexteda/agent-runtime), with its own node_modules
    const ws = path.join(dir, "packages/runtime");
    pkg(ws, { name: "@ours/runtime", version: "0.0.0", dependencies: { sdk: "^3" } }, null);
    pkg(
      path.join(ws, "node_modules/sdk"),
      { name: "sdk", version: "3.1.0", license: "Apache-2.0" },
      "Apache text",
    );

    const found = collectNpmPackages({
      fromDir: app,
      roots: ["top", "@ours/runtime"],
      workspace: { "@ours/runtime": ws },
    });
    assert.deepEqual(
      found.map((p) => `${p.name}@${p.version} ${p.license}`),
      ["leaf@2.0.0 ISC", "sdk@3.1.0 Apache-2.0", "top@1.0.0 MIT"],
    );
    assert.equal(found[0].files[0].text, "ISC text");

    // No license field and no license file: the collection fails instead of leaving it out
    pkg(path.join(store, "top@1/node_modules/leaf"), { name: "leaf", version: "2.0.0" }, null);
    fs.rmSync(path.join(store, "top@1/node_modules/leaf/LICENSE"), { force: true });
    assert.throws(
      () => collectNpmPackages({ fromDir: app, roots: ["top"] }),
      /leaf@2\.0\.0 states no license/,
    );
    // Not installed: fails and says what to do
    assert.throws(
      () => collectNpmPackages({ fromDir: app, roots: ["missing"] }),
      /not installed; run pnpm install/,
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("Rust: crates reached by normal dependencies of the staged executables (proc macros included), not build or dev dependencies, not our own", () => {
  const dir = tempDir();
  try {
    const crate = (name, license, text = `${name} license`) => {
      const at = path.join(dir, `${name}-1.0.0`);
      writeFile(path.join(at, "Cargo.toml"), "");
      if (text) writeFile(path.join(at, "LICENSE-MIT"), text);
      return {
        id: `${name} 1.0.0`,
        name,
        version: "1.0.0",
        license,
        manifest_path: path.join(at, "Cargo.toml"),
        targets: [],
      };
    };
    const host = { ...crate("nexteda-host", null, null), targets: [{ kind: ["bin"], name: "nexteda-host" }] };
    const other = {
      ...crate("nexteda-other", null, null),
      targets: [{ kind: ["bin"], name: "nexteda-other" }],
    };
    const packages = [
      host,
      other,
      crate("serde", "MIT OR Apache-2.0"),
      {
        ...crate("serde_derive", "MIT OR Apache-2.0"),
        targets: [{ kind: ["proc-macro"], name: "serde_derive" }],
      },
      crate("syn", "MIT OR Apache-2.0"),
      crate("cc", "MIT"),
      crate("tempfile", "MIT"),
      crate("only-other", "MIT"),
    ];
    const normal = [{ kind: null, target: null }];
    const metadata = {
      packages,
      workspace_members: [host.id, other.id],
      resolve: {
        nodes: [
          {
            id: host.id,
            deps: [
              { pkg: "serde 1.0.0", dep_kinds: normal },
              { pkg: "cc 1.0.0", dep_kinds: [{ kind: "build", target: null }] },
              { pkg: "tempfile 1.0.0", dep_kinds: [{ kind: "dev", target: null }] },
            ],
          },
          { id: "serde 1.0.0", deps: [{ pkg: "serde_derive 1.0.0", dep_kinds: normal }] },
          // A proc macro runs at build time, but the code it generates is compiled in: list it and its deps.
          { id: "serde_derive 1.0.0", deps: [{ pkg: "syn 1.0.0", dep_kinds: normal }] },
          { id: other.id, deps: [{ pkg: "only-other 1.0.0", dep_kinds: normal }] },
        ],
      },
    };
    writeFile(path.join(dir, "serde-1.0.0", "libfoo", "deps", "zed", "COPYING"), "vendored license");
    const crates = cratesFromMetadata(metadata, ["nexteda-host"]);
    assert.deepEqual(
      crates[0].files.map((f) => [f.name, f.text]),
      [
        ["LICENSE-MIT", "serde license"],
        ["libfoo/deps/zed/COPYING", "vendored license"],
      ],
    );
    assert.deepEqual(
      crates.map((c) => c.name),
      ["serde", "serde_derive", "syn"],
    );
    assert.equal(crates[0].files[0].text, "serde license");
    assert.deepEqual(
      cratesFromMetadata(metadata, ["nexteda-host", "nexteda-other"]).map((c) => c.name),
      ["only-other", "serde", "serde_derive", "syn"],
    );
    assert.throws(
      () => cratesFromMetadata(metadata, ["nexteda-nope"]),
      /no workspace package builds the executable nexteda-nope/,
    );

    const bare = crate("bare", null, null);
    metadata.packages.push(bare);
    metadata.resolve.nodes[1].deps.push({ pkg: bare.id, dep_kinds: normal });
    assert.throws(
      () => cratesFromMetadata(metadata, ["nexteda-host"]),
      /crate bare 1\.0\.0 states no license/,
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("the notices list every package and print each distinct license text once", () => {
  const mit = "MIT License\r\n\r\nPermission is hereby granted";
  const notices = buildThirdPartyNotices({
    stagedPlugins: [],
    nodeMeta: NODE_META,
    ngspiceMeta: NGSPICE_META,
    withNgspice: false,
    thirdParty: {
      target: "x86_64-pc-windows-msvc",
      npm: [
        { name: "react", version: "19.0.0", license: "MIT", files: [{ name: "LICENSE", text: mit }] },
        {
          name: "marked",
          version: "18.0.0",
          license: "MIT",
          files: [{ name: "LICENSE.md", text: `${mit}\n` }],
        },
      ],
      rust: [{ name: "serde", version: "1.0.0", license: "MIT OR Apache-2.0", files: [] }],
    },
  });
  assert.match(notices, /- react 19\.0\.0 — License: MIT/);
  assert.match(notices, /- marked 18\.0\.0 — License: MIT/);
  assert.match(
    notices,
    /Rust crates compiled into the executables \(x86_64-pc-windows-msvc\)\n-+\n- serde 1\.0\.0 — License: MIT OR Apache-2\.0/,
  );
  assert.equal(
    notices.split("Permission is hereby granted").length - 1,
    1,
    "the same MIT text is printed once",
  );
  assert.match(notices, /used by: react 19\.0\.0 \(LICENSE\), marked 18\.0\.0 \(LICENSE\.md\)/);
  assert.match(notices, /nodejs\/node\/blob\/v26\.\d+\.\d+\/LICENSE/);

  const unlisted = buildThirdPartyNotices({
    stagedPlugins: [],
    nodeMeta: NODE_META,
    ngspiceMeta: NGSPICE_META,
    withNgspice: false,
  });
  assert.match(unlisted, /NOT LISTED \(staged with --skip-third-party; never ship this build\)/);
  assert.equal(renderPackages("x", []).length, 3);
});

const installed = fs.existsSync(path.join(REPO_ROOT, "node_modules", ".pnpm"));

test("this repository: every package the desktop source imports at run time is in the notices, with what it pulls in", {
  skip: !installed && "pnpm install has not run",
}, () => {
  const roots = runtimeImports(path.join(REPO_ROOT, "apps", "desktop", "src")).filter(
    (n) => n !== "electron",
  );
  const workspace = workspacePackages(REPO_ROOT);
  const listed = new Set(desktopNpmPackages(REPO_ROOT).map((p) => p.name));
  for (const name of roots) {
    if (name in workspace) {
      const deps =
        JSON.parse(fs.readFileSync(path.join(workspace[name], "package.json"), "utf8")).dependencies ?? {};
      for (const dep of Object.keys(deps))
        assert.ok(listed.has(dep), `${dep} (a dependency of ${name}) is bundled but not in the notices`);
    } else {
      assert.ok(listed.has(name), `${name} is imported by apps/desktop/src but not in the notices`);
    }
  }
  // The renderer's own run-time packages and the model SDKs the worker bundles
  for (const name of [
    "react",
    "react-dom",
    "marked",
    "@anthropic-ai/sdk",
    "openai",
    "@modelcontextprotocol/sdk",
  ]) {
    assert.ok(listed.has(name), `${name} missing`);
  }
  // Build tools are not shipped
  for (const name of ["vite", "electron", "typescript", "vitest"])
    assert.ok(!listed.has(name), `${name} is a build tool`);
});

const hasCargo = spawnSync("cargo", ["--version"], { encoding: "utf8" }).status === 0;

test("this repository: the crates of every executable the installer stages have a license", {
  skip: !hasCargo && "cargo is not installed",
}, () => {
  const metadata = cargoMetadata(REPO_ROOT);
  const pluginBins = fs
    .readdirSync(path.join(REPO_ROOT, "plugins"))
    .map((d) => path.join(REPO_ROOT, "plugins", d, "nexteda-plugin.json"))
    .filter((f) => fs.existsSync(f))
    .map((f) => JSON.parse(fs.readFileSync(f, "utf8")))
    .filter((m) => m.kind === "process" && /^[A-Za-z0-9_-]+$/.test(m.entry))
    .map((m) => m.entry);
  assert.ok(pluginBins.length >= 3, `bare-name plugin executables: ${pluginBins}`);
  const crates = cratesFromMetadata(metadata, [
    "nexteda-host",
    "nexteda-cred",
    "nexteda-pkg",
    "nexteda-wasm",
    ...pluginBins,
  ]);
  const hostOnly = cratesFromMetadata(metadata, ["nexteda-host"]);
  for (const excluded of [
    "git2",
    "libgit2-sys",
    "keyring-core",
    "rpassword",
    "reqwest",
    "reqwest-ssrf-guard",
    "rustls",
    "hyper",
    "wasmi",
  ])
    assert.ok(!hostOnly.some((c) => c.name === excluded), `${excluded} must not be linked into nexteda-host`);
  assert.ok(crates.length > 50, `${crates.length} crates`);
  for (const name of ["rmcp", "tokio", "serde_json"])
    assert.ok(
      crates.some((c) => c.name === name),
      `${name} missing`,
    );
  for (const c of crates) assert.ok(c.license || c.files.length, `${c.name} ${c.version}`);
  // libgit2 is GPLv2 with a linking exception; only the file inside the crate says so.
  const git = crates.find((c) => c.name === "libgit2-sys")?.files.find((f) => f.name === "libgit2/COPYING");
  assert.match(git?.text ?? "", /LINKING EXCEPTION/);
});
