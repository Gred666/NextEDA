// What a case receives as `ctx`: fixtures, an evidence folder, temp projects and a real host.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { buildPlugins } from '../../scripts/build-plugins.mjs';
import { HostSession, hostEnv, pluginSlug } from './host.mjs';

export const STATUSES = ['pass', 'fail', 'unverified'];

const built = new Map();

/** Our plugins as they are shipped; put together once per run, or taken from NEXTEDA_PLUGINS_DIR. */
export function pluginsRoot(repoRoot) {
  if (process.env.NEXTEDA_PLUGINS_DIR) return path.resolve(process.env.NEXTEDA_PLUGINS_DIR);
  if (!built.has(repoRoot)) built.set(repoRoot, buildPlugins({ repoRoot }));
  return built.get(repoRoot);
}

/** The manifests of our plugins, keyed by id: version and the content hash the host verifies. */
export function readPluginManifests(repoRoot) {
  const root = pluginsRoot(repoRoot);
  const out = new Map();
  for (const name of fs.readdirSync(root)) {
    const file = path.join(root, name, 'nexteda-plugin.json');
    if (!fs.existsSync(file)) continue;
    const manifest = JSON.parse(fs.readFileSync(file, 'utf8'));
    out.set(manifest.id, {
      id: manifest.id,
      version: manifest.version,
      kind: manifest.kind,
      contentSha256: manifest.contentSha256 ?? null,
      files: Array.isArray(manifest.files) ? manifest.files : [],
      dir: path.join(root, name),
    });
  }
  return out;
}

/** SHA-256 over the sorted relative paths and bytes of every file, ignoring `skip` prefixes. */
export function treeHash(dir, skip = ['.nexteda']) {
  const hash = createHash('sha256');
  const walk = rel => {
    for (const name of fs.readdirSync(path.join(dir, rel)).sort()) {
      const sub = rel ? `${rel}/${name}` : name;
      if (skip.some(prefix => sub === prefix || sub.startsWith(`${prefix}/`))) continue;
      const full = path.join(dir, sub);
      if (fs.statSync(full).isDirectory()) walk(sub);
      else hash.update(`${sub}\0`).update(fs.readFileSync(full)).update('\0');
    }
  };
  walk('');
  return hash.digest('hex');
}

export function createContext({ caseId, mode, caseDir, repoRoot, outDir, hostBin, plugins, env, cleanup, live = null, onUsage = () => {} }) {
  const sessions = [];
  const usedPlugins = new Set();
  const caseOut = path.join(outDir, caseId);

  const within = (base, rel, what) => {
    const full = path.resolve(base, rel);
    if (full !== base && !full.startsWith(base + path.sep)) throw new Error(`${what} ${rel} leaves ${base}`);
    return full;
  };

  const ctx = {
    caseId,
    mode,
    repoRoot,
    caseDir,
    hostBinary: hostBin,
    outDir: caseOut,
    plugins,

    /** Absolute path of a file shipped with the case (fixtures live in the case directory). */
    fixturePath: rel => within(caseDir, rel, 'fixture'),
    readFixture: rel => fs.readFileSync(within(caseDir, rel, 'fixture'), 'utf8'),
    readFixtureJson: rel => JSON.parse(fs.readFileSync(within(caseDir, rel, 'fixture'), 'utf8')),

    /**
     * The model a `live()` part should run: `{ vendor, model, fake }` from `--vendor/--model/--fake-transport`
     * (or NEXTEDA_LIVE_VENDOR / NEXTEDA_LIVE_MODEL), or null when none was chosen. `fake` means a scripted
     * transport: the whole chain runs, but it is not a model run and the record says so.
     */
    live,
    /** Report token usage of a model run (summed into the run record). */
    recordUsage: usage => {
      if (mode === 'live') onUsage(usage); // the offline part's scripted runs are not the vendor's usage
    },

    /** Value of an environment variable, or undefined. Never write the value into evidence. */
    env: name => (env[name] ? env[name] : undefined),

    /** A fresh temp directory, removed when the runner finishes. */
    tempDir(prefix = 'nexteda-case-') {
      // The host grants plugins the canonical project path and Node matches grants as strings, so
      // an alias of it (an 8.3 short name such as C:\Users\RUNNER~1 on Windows CI, a symlinked
      // TMPDIR elsewhere) is "outside what this plugin may read". Hand cases the real path.
      const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), prefix)));
      cleanup.push(() => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));
      return dir;
    },

    /** Write evidence under the output directory; returns the path relative to it. */
    writeEvidence(name, data) {
      const file = within(caseOut, name, 'evidence');
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, typeof data === 'string' || Buffer.isBuffer(data) ? data : `${JSON.stringify(data, null, 2)}\n`);
      return path.relative(outDir, file).split(path.sep).join('/');
    },

    treeHash,

    /** Command line that starts the host on `project`, for clients that spawn it themselves (the agent runtime). */
    hostCommand: project => ({
      command: hostBin,
      args: ['mcp', '--project', project, '--plugins', pluginsRoot(repoRoot)],
      env: hostEnv(env),
    }),

    /** A temp project directory holding the seeded files; no host runs on it (a host locks its project). */
    seedProject(seed = {}) {
      const project = ctx.tempDir('nexteda-project-');
      for (const [rel, source] of Object.entries(seed)) {
        const dest = within(project, rel, 'seed path');
        fs.mkdirSync(path.dirname(dest), { recursive: true });
        if (typeof source === 'string') fs.copyFileSync(source, dest);
        else fs.writeFileSync(dest, source.content);
      }
      return project;
    },

    /**
     * Start the real `nexteda-host mcp` on a temp project. `seed` maps project-relative paths to
     * absolute source files, or `{ content }` for generated files; `pin` lists plugin ids whose tools get pinned through the host's own
     * confirmation. Returns `{ host, project }`; the session is closed by the runner.
     */
    async startHost({ seed = {}, pin = [], pluginsDir = pluginsRoot(repoRoot) } = {}) {
      const project = ctx.seedProject(seed);
      const host = await HostSession.start({
        hostBin,
        project,
        pluginsDir,
        env,
      });
      sessions.push(host);
      for (const id of pin) {
        if (pluginsDir === pluginsRoot(repoRoot) && !plugins.has(id)) throw new Error(`unknown plugin ${id}`);
        const pinned = await host.pin(id);
        if (!['pinned', 'verified'].includes(pinned?.status)) {
          throw new Error(`plugin ${id} was not pinned: ${JSON.stringify(pinned)}`);
        }
        if (plugins.has(id)) usedPlugins.add(id);
      }
      return { host, project };
    },
  };

  return {
    ctx,
    /** Plugins the case pinned, for result.json. */
    usedPlugins: () => [...usedPlugins],
    sessions: () => sessions,
    async closeSessions() {
      await Promise.allSettled(sessions.map(s => s.close()));
    },
  };
}

/** Shape-check one check item a case returned; a malformed item is itself a failure. */
export function normalizeCheck(raw, caseId, mode) {
  const problems = [];
  const text = key => (typeof raw?.[key] === 'string' && raw[key] ? raw[key] : (problems.push(`${key} missing`), ''));
  const check = {
    id: text('id'),
    title: text('title'),
    expected: text('expected'),
    actual: text('actual'),
    status: raw?.status,
    source: text('source'),
    evidence: raw?.evidence ?? [],
    mode,
    // A reference check is run and recorded but not scored: it does not count as passed or failed (#356).
    ...(raw?.scored === false ? { scored: false } : {}),
  };
  if (!STATUSES.includes(check.status)) problems.push(`status ${JSON.stringify(check.status)} is not pass/fail/unverified`);
  if (check.status === 'unverified') {
    if (typeof raw.reason === 'string' && raw.reason) check.reason = raw.reason;
    else problems.push('unverified needs a reason (what is missing)');
  }
  if (problems.length) {
    return {
      ...check,
      id: check.id || `${caseId}-malformed`,
      status: 'fail',
      actual: `case returned a malformed check: ${problems.join('; ')}`,
    };
  }
  return check;
}

export { pluginSlug };
