import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { RULE_SETS } from "../../review-schematic/mcp/rules.mjs";

const PACK_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const REPO_ROOT = path.resolve(PACK_DIR, "..", "..");
const EVIDENCE_GRADES = new Set([
  "measurement",
  "tool",
  "datasheet",
  "user",
  "inference",
  "unverified",
]);
const SEVERITIES = new Set(["blocker", "error", "warning"]);
const CITATION_STATUSES = new Set(["verified_locked", "pending_verification"]);
const LOCAL_PATH_RE = /(?:[A-Za-z]:[\\/]|\/Users\/|\/home\/)/;
const EXEC_CODE_FENCE_RE =
  /^[ \t]*(?:```|~~~)[ \t]*(?:sh|shell|bash|zsh|powershell|pwsh|ps1|cmd|bat|js|mjs|cjs|javascript|node|ts|typescript|py|python)\b/im;
const HOST_TOOL_REF_RE = /`((?:workspace|plugins|pack)_[a-z0-9_]+)(?:\(|`)/g;
const PACK_READ_CALL_RE = /pack_read\(\s*"([^"]+)"\s*,\s*"([^"]+)"\s*\)/g;
const RULE_ID_REF_RE = /\bR0\d{2}\b/g;
const ANTIPATTERN_ID_REF_RE = /\bAP-\d{3}\b/g;
const ALLOWED_PACK_ROOT_ENTRIES = new Set(["nexteda-plugin.json", "pitfalls", "skills", "tests"]);

function hasUtf8Bom(buf) {
  return buf.length >= 3 && buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf;
}

function collectPackDataFiles(packDir) {
  for (const entry of fs.readdirSync(packDir, { withFileTypes: true })) {
    assert.ok(
      ALLOWED_PACK_ROOT_ENTRIES.has(entry.name),
      `unexpected entry at pack root (no orphans or temp files): ${entry.name}`,
    );
  }
  const found = [];
  for (const sub of ["skills", "pitfalls"]) {
    const dir = path.join(packDir, sub);
    if (!fs.existsSync(dir)) continue;
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      assert.ok(entry.isFile(), `unexpected non-file entry under ${sub}/: ${entry.name}`);
      found.push(`${sub}/${entry.name}`);
    }
  }
  return found.sort();
}

function loadRepoPacks() {
  const pluginsRoot = path.join(REPO_ROOT, "plugins");
  const packs = new Map();
  for (const entry of fs.readdirSync(pluginsRoot, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const manifestPath = path.join(pluginsRoot, entry.name, "nexteda-plugin.json");
    if (!fs.existsSync(manifestPath)) continue;
    const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    if (manifest.kind === "pack") {
      packs.set(manifest.id, {
        dir: path.join(pluginsRoot, entry.name),
        files: new Set(manifest.files),
      });
    }
  }
  return packs;
}

function loadHostToolNames() {
  const mcpPath = path.join(REPO_ROOT, "crates/host/src/mcp.rs");
  const src = fs.readFileSync(mcpPath, "utf8");
  const tools = new Set();
  for (const m of src.matchAll(/"((?:workspace|plugins|pack)_[a-z0-9_]+)"/g)) {
    tools.add(m[1]);
  }
  assert.ok(tools.has("pack_read") && tools.has("workspace_status"), "failed to parse host MCP tools");
  return tools;
}

function loadReviewSchematicRuleIds() {
  const msgPath = path.join(REPO_ROOT, "plugins/review-schematic/references/messages.zh.json");
  const messages = JSON.parse(fs.readFileSync(msgPath, "utf8"));
  const rules = new Set();
  for (const key of Object.keys(messages)) {
    const m = /^(R0\d{2})\.title$/.exec(key);
    if (m) rules.add(m[1]);
  }
  assert.ok(rules.has("R008") && rules.has("R048"), "failed to parse review-schematic rules");
  return rules;
}

function computeContentSha256(packDir, files) {
  const sorted = [...new Set(files)].sort();
  const hasher = crypto.createHash("sha256");
  for (const rel of sorted) {
    assert.ok(!rel.startsWith("/") && !rel.includes(".."), `unsafe relative path: ${rel}`);
    const full = path.join(packDir, rel);
    const stat = fs.lstatSync(full);
    assert.ok(!stat.isSymbolicLink() && stat.isFile(), `not a regular file: ${rel}`);
    const buf = fs.readFileSync(full);
    const fileDigest = crypto.createHash("sha256").update(buf).digest("hex");
    hasher.update(Buffer.from(rel, "utf8"));
    hasher.update(Buffer.from([0]));
    hasher.update(Buffer.from(fileDigest, "utf8"));
    hasher.update(Buffer.from("\n", "utf8"));
  }
  return hasher.digest("hex");
}

function validateManifest(manifest, packDir) {
  assert.equal(manifest.schemaVersion, 1, "schemaVersion must be 1");
  assert.equal(manifest.id, "nexteda.pack-mcu-hardware-skills");
  assert.equal(manifest.kind, "pack", "kind must be pack");
  assert.equal(manifest.license, "CC-BY-4.0", "license must be CC-BY-4.0");
  assert.equal(manifest.entry, undefined, "pack manifest must not declare entry");
  assert.ok(Array.isArray(manifest.files) && manifest.files.length === 7, "must declare 7 data files");
  const sortedUnique = [...new Set(manifest.files)].sort();
  assert.deepEqual(manifest.files, sortedUnique, "manifest.files must be sorted and duplicate-free");
  assert.deepEqual(
    manifest.files,
    collectPackDataFiles(packDir),
    "manifest.files must match all files under skills/ and pitfalls/ with no orphans",
  );

  const perms = manifest.permissions;
  assert.ok(perms && typeof perms === "object", "permissions missing");
  assert.equal(perms.filesystem, "none", "pack filesystem must be none");
  assert.equal(perms.output ?? "none", "none", "pack output must be none");
  assert.equal(perms.network, "none", "pack network must be none");
  assert.deepEqual(perms.credentials, undefined, "pack credentials must not be declared");
  assert.deepEqual(perms.externalBinary, [], "pack externalBinary must be empty");

  assert.match(manifest.contentSha256, /^[0-9a-f]{64}$/, "contentSha256 must be 64 lowercase hex");
  const actualSha = computeContentSha256(packDir, manifest.files);
  assert.equal(actualSha, manifest.contentSha256, "contentSha256 mismatch");
}

function validateSkillMarkdown(relPath, rawBytes) {
  assert.ok(!hasUtf8Bom(rawBytes), `${relPath} must not have UTF-8 BOM`);
  assert.ok(!rawBytes.includes(0x0d), `${relPath} must use LF line endings`);
  const text = rawBytes.toString("utf8");
  assert.ok(text.startsWith("# "), `${relPath} must start with an H1 heading`);
  assert.match(text, /-\s*\*\*适用场景\*\*：/, `${relPath} missing 适用场景 header`);
  assert.match(text, /-\s*\*\*关联工具\s*\/\s*规则\*\*：/, `${relPath} missing 关联工具 / 规则 header`);
  assert.match(text, /-\s*\*\*证据口径\*\*：/, `${relPath} missing 证据口径 header`);
  assert.match(text, /-\s*\*\*须按.*重核项\*\*：/, `${relPath} missing 须按...重核项 header`);
  assert.ok(!LOCAL_PATH_RE.test(text), `${relPath} must not contain local absolute paths`);
  assert.ok(!EXEC_CODE_FENCE_RE.test(text), `${relPath} must not contain executable code blocks`);
}

function validateAntipatterns(doc) {
  assert.equal(doc.schemaVersion, 1, "antipatterns schemaVersion must be 1");
  assert.equal(doc.packId, "nexteda.pack-mcu-hardware-skills");
  assert.ok(Array.isArray(doc.antipatterns) && doc.antipatterns.length === 12, "must have 12 antipatterns");

  const seenIds = new Set();
  for (let i = 0; i < doc.antipatterns.length; i++) {
    const item = doc.antipatterns[i];
    const expectedId = `AP-${String(i + 1).padStart(3, "0")}`;
    assert.equal(item.id, expectedId, `expected sequential id ${expectedId}`);
    assert.ok(!seenIds.has(item.id), `duplicate id ${item.id}`);
    seenIds.add(item.id);

    assert.ok(typeof item.category === "string" && item.category.trim().length > 0, `${item.id} missing category`);
    assert.ok(SEVERITIES.has(item.severity), `${item.id} invalid severity: ${item.severity}`);
    assert.ok(typeof item.symptom === "string" && item.symptom.trim().length > 0, `${item.id} missing symptom`);
    assert.ok(typeof item.rootCause === "string" && item.rootCause.trim().length > 0, `${item.id} missing rootCause`);
    assert.ok(Array.isArray(item.ruleAnchors) && item.ruleAnchors.length > 0, `${item.id} missing ruleAnchors`);
    assert.ok(EVIDENCE_GRADES.has(item.evidenceGrade), `${item.id} invalid evidenceGrade: ${item.evidenceGrade}`);
    assert.equal(typeof item.pendingVerification, "boolean", `${item.id} pendingVerification must be boolean`);
    assert.ok(Array.isArray(item.citations) && item.citations.length > 0, `${item.id} must have non-empty citations`);

    let hasVerifiedCitation = false;
    let hasLockedSha = false;
    let hasPendingCitation = false;
    for (const c of item.citations) {
      assert.ok(CITATION_STATUSES.has(c.status), `${item.id} invalid citation status: ${c.status}`);
      assert.ok(typeof c.source === "string" && c.source.trim().length > 0, `${item.id} citation missing source`);
      if (c.status === "verified_locked") {
        hasVerifiedCitation = true;
        assert.ok(typeof c.locator === "string" && c.locator.trim().length > 0, `${item.id} verified_locked citation missing locator`);
        if (c.sha256Prefix !== undefined) {
          assert.match(c.sha256Prefix, /^[0-9a-f]{12}$/, `${item.id} sha256Prefix must be 12 lowercase hex chars`);
          hasLockedSha = true;
        }
      } else {
        assert.ok(typeof c.note === "string" && c.note.trim().length > 0, `${item.id} pending_verification citation missing note`);
        hasPendingCitation = true;
      }
    }

    if (item.evidenceGrade === "datasheet") {
      assert.ok(hasLockedSha, `${item.id} datasheet grade requires at least one verified_locked citation with sha256Prefix`);
    }
    if (item.evidenceGrade === "unverified") {
      assert.equal(item.pendingVerification, true, `${item.id} unverified grade requires pendingVerification=true`);
    }
    if (item.pendingVerification) {
      assert.ok(hasPendingCitation, `${item.id} with pendingVerification=true requires a pending_verification citation`);
    } else {
      assert.ok(
        hasVerifiedCitation,
        `${item.id} with pendingVerification=false requires at least one verified_locked citation`,
      );
    }
  }
}

test("manifest matches Layer 1 pack contract and exact contentSha256", () => {
  const raw = fs.readFileSync(path.join(PACK_DIR, "nexteda-plugin.json"));
  assert.ok(!hasUtf8Bom(raw), "nexteda-plugin.json must not have UTF-8 BOM");
  assert.ok(!raw.includes(0x0d), "nexteda-plugin.json must use LF line endings");
  const manifest = JSON.parse(raw.toString("utf8"));
  validateManifest(manifest, PACK_DIR);
});

test("all 6 skill markdown files have required provenance headers and LF line endings", () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(PACK_DIR, "nexteda-plugin.json"), "utf8"));
  const skillFiles = manifest.files.filter((f) => f.startsWith("skills/"));
  assert.equal(skillFiles.length, 6);
  for (const rel of skillFiles) {
    const raw = fs.readFileSync(path.join(PACK_DIR, rel));
    validateSkillMarkdown(rel, raw);
  }
  const powerSkill = fs.readFileSync(path.join(PACK_DIR, "skills/02-power-and-decoupling.md"), "utf8");
  assert.match(powerSkill, /fee0ba1d3868/);
  assert.match(powerSkill, /189a2651878a/);
  assert.match(powerSkill, /10 kΩ \+ 1 µF[\s\S]*unverified|unverified[\s\S]*10 kΩ \+ 1 µF/);

  const usbSkill = fs.readFileSync(path.join(PACK_DIR, "skills/04-usb-c-and-esd.md"), "utf8");
  assert.match(usbSkill, /798ab5d3cf58/);
  assert.match(usbSkill, /5\.1 kΩ/);
  assert.match(usbSkill, /10 µF/);
  assert.match(usbSkill, /unverified/);

  const clockSkill = fs.readFileSync(path.join(PACK_DIR, "skills/05-clock-and-crystal.md"), "utf8");
  assert.match(clockSkill, /15 mm/);
  assert.match(clockSkill, /unverified/);
});

test("mcu-antipatterns.json passes strict schema, 6-grade enum, and citation integrity checks", () => {
  const raw = fs.readFileSync(path.join(PACK_DIR, "pitfalls/mcu-antipatterns.json"));
  assert.ok(!hasUtf8Bom(raw), "mcu-antipatterns.json must not have UTF-8 BOM");
  assert.ok(!raw.includes(0x0d), "mcu-antipatterns.json must use LF line endings");
  const text = raw.toString("utf8");
  assert.ok(!LOCAL_PATH_RE.test(text), "mcu-antipatterns.json must not contain local absolute paths");
  const doc = JSON.parse(text);
  validateAntipatterns(doc);

  const ap001 = doc.antipatterns.find((x) => x.id === "AP-001");
  assert.match(ap001.rootCause, /R061/, "AP-001 must name the rule that reports CC1 and CC2 on one net");
  const ap002 = doc.antipatterns.find((x) => x.id === "AP-002");
  assert.match(ap002.positiveDistinction, /180/);
  const ap005 = doc.antipatterns.find((x) => x.id === "AP-005");
  assert.match(ap005.positiveDistinction, /GPIO2/);
  const ap007 = doc.antipatterns.find((x) => x.id === "AP-007");
  assert.doesNotMatch(
    ap007.citations[0].locator,
    /Table 5\.2\s*\(\s*Abs Max/i,
    "AP-007 must not misattribute Absolute Maximum Ratings to Table 5.2 (ESD ratings)",
  );
  const ap012 = doc.antipatterns.find((x) => x.id === "AP-012");
  assert.match(ap012.rootCause, /in no mode/, "AP-012 must say that no review mode sees the board");
});

test("skills say which review rules run by default and which only in strict, as the engine has them", () => {
  const byDefault = new Set(RULE_SETS.standard);
  const seen = { 默认就查: 0, 只在: 0 };
  for (const file of fs.readdirSync(path.join(PACK_DIR, "skills"))) {
    const text = fs.readFileSync(path.join(PACK_DIR, "skills", file), "utf8");
    assert.doesNotMatch(text, /\d+ 条(?:网表)?规则/, `${file}: a rule count goes stale with the next engine patch`);
    const tools = text.split("\n").find((line) => line.includes("关联工具 / 规则")) ?? "";
    for (const clause of tools.split(/[；。]/)) {
      const rules = clause.match(/R0\d{2}/g) ?? [];
      if (rules.length === 0) continue;
      const strictOnly = clause.includes("只在 `strict` 查");
      assert.ok(strictOnly || clause.includes("默认就查"), `${file}: say when ${rules.join(", ")} run`);
      for (const rule of rules) assert.equal(byDefault.has(rule), !strictOnly, `${file}: ${rule}`);
      seen[strictOnly ? "只在" : "默认就查"] += rules.length;
    }
  }
  assert.ok(seen.默认就查 > 10 && seen.只在 > 1, JSON.stringify(seen));
});

test("cross-references to host tools, pack_read targets, review-schematic rules, antipattern IDs, and repo citation files exist", () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(PACK_DIR, "nexteda-plugin.json"), "utf8"));
  const hostTools = loadHostToolNames();
  const repoPacks = loadRepoPacks();
  const validRules = loadReviewSchematicRuleIds();
  const doc = JSON.parse(fs.readFileSync(path.join(PACK_DIR, "pitfalls/mcu-antipatterns.json"), "utf8"));
  const validAntipatternIds = new Set(doc.antipatterns.map((x) => x.id));

  for (const rel of manifest.files.filter((f) => f.startsWith("skills/"))) {
    const text = fs.readFileSync(path.join(PACK_DIR, rel), "utf8");
    for (const m of text.matchAll(HOST_TOOL_REF_RE)) {
      assert.ok(hostTools.has(m[1]), `${rel} references unknown host MCP tool: ${m[1]}`);
    }
    for (const m of text.matchAll(PACK_READ_CALL_RE)) {
      const [, targetPackId, targetRel] = m;
      const targetPack = repoPacks.get(targetPackId);
      assert.ok(targetPack, `${rel} references unknown pack_read pluginId: ${targetPackId}`);
      assert.ok(
        targetPack.files.has(targetRel),
        `${rel} references undeclared pack_read file ${targetRel} in ${targetPackId}`,
      );
      assert.ok(
        fs.existsSync(path.join(targetPack.dir, targetRel)),
        `${rel} references missing pack_read file on disk: ${targetPackId}/${targetRel}`,
      );
    }
    for (const m of text.matchAll(RULE_ID_REF_RE)) {
      assert.ok(validRules.has(m[0]), `${rel} references unknown review-schematic rule: ${m[0]}`);
    }
    for (const m of text.matchAll(ANTIPATTERN_ID_REF_RE)) {
      assert.ok(validAntipatternIds.has(m[0]), `${rel} references unknown antipattern id: ${m[0]}`);
    }
  }

  for (const item of doc.antipatterns) {
    for (const anchor of item.ruleAnchors) {
      if (/^R0\d{2}$/.test(anchor)) {
        assert.ok(validRules.has(anchor), `${item.id} references unknown review-schematic rule: ${anchor}`);
      }
    }
    for (const c of item.citations) {
      if (c.status === "verified_locked" && /^(?:docs|plugins|testcases)\//.test(c.source)) {
        assert.ok(
          fs.existsSync(path.join(REPO_ROOT, c.source)),
          `${item.id} verified_locked repo citation does not exist: ${c.source}`,
        );
      }
    }
  }
});

test("negative: tampering 1 byte in a skill file or leaving an undeclared orphan file fails validation", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-pack-tamper-"));
  try {
    fs.cpSync(PACK_DIR, tmpDir, { recursive: true });
    const manifest = JSON.parse(fs.readFileSync(path.join(tmpDir, "nexteda-plugin.json"), "utf8"));
    const target = path.join(tmpDir, "skills/01-requirements-intake.md");
    fs.appendFileSync(target, " ");
    assert.throws(() => validateManifest(manifest, tmpDir), /contentSha256 mismatch/);

    // Restore original skill bytes, then plant an undeclared orphan file in skills/ and at pack root.
    fs.copyFileSync(path.join(PACK_DIR, "skills/01-requirements-intake.md"), target);
    const orphanSkill = path.join(tmpDir, "skills/99-orphan.md");
    fs.writeFileSync(orphanSkill, "# orphan\n", "utf8");
    assert.throws(() => validateManifest(manifest, tmpDir), /no orphans/);

    fs.rmSync(orphanSkill);
    fs.writeFileSync(path.join(tmpDir, "scratch-temp.txt"), "junk\n", "utf8");
    assert.throws(() => validateManifest(manifest, tmpDir), /unexpected entry at pack root/);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("negative: over-privileged manifest fields are rejected", () => {
  const base = JSON.parse(fs.readFileSync(path.join(PACK_DIR, "nexteda-plugin.json"), "utf8"));
  const variants = [
    { ...base, permissions: { ...base.permissions, filesystem: "project-readonly" } },
    { ...base, permissions: { ...base.permissions, output: "run-dir" } },
    { ...base, permissions: { ...base.permissions, network: "allowlist:example.com" } },
    { ...base, permissions: { ...base.permissions, externalBinary: ["node"] } },
    { ...base, permissions: { ...base.permissions, credentials: ["API_KEY"] } },
    { ...base, entry: "run.mjs" },
  ];
  for (const variant of variants) {
    assert.throws(() => validateManifest(variant, PACK_DIR));
  }
});

test("negative: antipattern with missing citations, invalid grade, or unbacked datasheet claim is rejected", () => {
  const base = JSON.parse(
    fs.readFileSync(path.join(PACK_DIR, "pitfalls/mcu-antipatterns.json"), "utf8"),
  );

  const noCitations = structuredClone(base);
  noCitations.antipatterns[0].citations = [];
  assert.throws(() => validateAntipatterns(noCitations), /non-empty citations/);

  const badGrade = structuredClone(base);
  badGrade.antipatterns[0].evidenceGrade = "verified";
  assert.throws(() => validateAntipatterns(badGrade), /invalid evidenceGrade/);

  const unbackedDatasheet = structuredClone(base);
  unbackedDatasheet.antipatterns[4].citations = [
    { status: "verified_locked", source: "Some doc without sha", locator: "p1" },
  ];
  assert.throws(() => validateAntipatterns(unbackedDatasheet), /sha256Prefix/);

  const unmarkedUnverified = structuredClone(base);
  unmarkedUnverified.antipatterns[0].pendingVerification = false;
  assert.throws(() => validateAntipatterns(unmarkedUnverified), /pendingVerification=true/);

  const unbackedTool = structuredClone(base);
  unbackedTool.antipatterns[1].citations = [
    { status: "pending_verification", source: "Unverified rumor", note: "not locked" },
  ];
  assert.throws(() => validateAntipatterns(unbackedTool), /at least one verified_locked citation/);

  const pendingWithoutCitation = structuredClone(base);
  pendingWithoutCitation.antipatterns[1].pendingVerification = true;
  assert.throws(() => validateAntipatterns(pendingWithoutCitation), /pending_verification citation/);
});

test("negative: skill file with local absolute path or executable code fence is rejected", () => {
  const good = fs.readFileSync(path.join(PACK_DIR, "skills/01-requirements-intake.md"), "utf8");
  assert.throws(
    () => validateSkillMarkdown("skills/bad-path.md", Buffer.from(`${good}\nD:\\secret\\board.eprj3\n`, "utf8")),
    /local absolute paths/,
  );
  assert.throws(
    () => validateSkillMarkdown("skills/bad-path-fwd.md", Buffer.from(`${good}\nD:/secret/board.eprj3\n`, "utf8")),
    /local absolute paths/,
  );
  assert.throws(
    () => validateSkillMarkdown("skills/bad-code.md", Buffer.from(`${good}\n\`\`\`bash\nrm -rf /\n\`\`\`\n`, "utf8")),
    /executable code blocks/,
  );
  assert.throws(
    () => validateSkillMarkdown("skills/bad-code-upper.md", Buffer.from(`${good}\n~~~PowerShell\nGet-Process\n~~~\n`, "utf8")),
    /executable code blocks/,
  );
});
