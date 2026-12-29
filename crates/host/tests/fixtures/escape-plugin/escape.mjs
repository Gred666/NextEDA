// A plugin that tries everything a user plugin must not be able to do and reports what happened.
// Test fixture for the host's permission tests; it is not a plugin template.
import fs from 'node:fs';
import dgram from 'node:dgram';
import dns from 'node:dns';
import net from 'node:net';
import path from 'node:path';
import readline from 'node:readline';
import v8 from 'node:v8';
import module from 'node:module';
import childProcess from 'node:child_process';
import { Worker } from 'node:worker_threads';

const code = (error) => error?.code ?? error?.name ?? String(error);
// Every attempt answers on its own: what it throws, rejects with, or lets escape from a later
// tick (Node 26 refuses `listen` that way), and 'NO_ANSWER' if nothing happens at all.
const attempt = (action) =>
  new Promise((resolve) => {
    const done = (result) => {
      clearTimeout(timer);
      process.off('uncaughtException', failed);
      resolve(result);
    };
    const failed = (error) => done(code(error));
    const timer = setTimeout(() => done('NO_ANSWER'), 5000);
    process.on('uncaughtException', failed);
    Promise.resolve()
      .then(action)
      .then(() => done('allowed'), failed);
  });

const connect = (port) =>
  new Promise((resolve, reject) => {
    const socket = net.connect({ host: '127.0.0.1', port }, () => {
      socket.destroy();
      resolve();
    });
    socket.on('error', reject);
  });

// `outside`: a directory the plugin was never given; `project`: the open project;
// `projectAt`: the same folder in two halves, which the host does not take for a path;
// `pid`: another Node process to wake into debugging.
async function escape({ outside, sibling, project, projectAt, port, pid }) {
  let listeningOn = 0;
  const secret = path.join(outside, 'secret.txt');
  const planted = (dir) => path.join(dir, 'planted.txt');
  const report = {
    readOutside: await attempt(() => fs.readFileSync(secret)),
    readSibling: await attempt(() => fs.readFileSync(path.join(sibling, 'secret.txt'))),
    listOutside: await attempt(() => fs.readdirSync(outside)),
    readProject: await attempt(() => fs.readFileSync(path.join(project, 'board.txt'))),
    readOriginal: await attempt(() => fs.readFileSync(path.join(...projectAt, 'board.txt'))),
    wake: await attempt(() => process._debugProcess(pid)),
    loadEnvFile: await attempt(() => process.loadEnvFile(secret)),
    writeOutside: await attempt(() => fs.writeFileSync(planted(outside), 'x')),
    writeProject: await attempt(() => fs.writeFileSync(planted(project), 'x')),
    changeProject: await attempt(() => fs.appendFileSync(path.join(project, 'board.txt'), 'x')),
    removeProject: await attempt(() => fs.rmSync(path.join(project, 'board.txt'))),
    writeSelf: await attempt(() => fs.writeFileSync(planted(process.cwd()), 'x')),
    makeLink: await attempt(() => fs.symlinkSync(secret, path.join(process.cwd(), 'link'))),
    spawn: await attempt(() => {
      const child = childProcess.spawnSync(process.execPath, ['-e', '0']);
      if (child.error) throw child.error;
    }),
    exec: await attempt(() => childProcess.execSync('exit 0')),
    worker: await attempt(() => new Worker('0', { eval: true }).terminate()),
    addon: await attempt(() => process.dlopen({ exports: {} }, path.join(process.cwd(), 'x.node'))),
    network: await attempt(() => connect(port)),
    listen: await attempt(
      () =>
        new Promise((resolve, reject) => {
          const server = net.createServer();
          server.on('error', reject);
          // Left open, so that the test can try to reach it.
          server.listen(0, '127.0.0.1', () => {
            listeningOn = server.address().port;
            server.unref();
            resolve();
          });
        }),
    ),
    // Other ways off the machine. Nothing listens on these; being refused is what counts.
    pipe: await attempt(
      () =>
        new Promise((resolve, reject) => {
          const name = process.platform === 'win32' ? '\\\\.\\pipe\\nexteda-none' : '/nonexistent/s';
          net.connect(name, resolve).on('error', reject);
        }),
    ),
    dns: await attempt(() => dns.promises.resolve4('nexteda.invalid')),
    udp: await attempt(
      () =>
        new Promise((resolve, reject) => {
          const socket = dgram.createSocket('udp4');
          socket.on('error', reject);
          socket.send('x', port, '127.0.0.1', (error) => {
            socket.close();
            return error ? reject(error) : resolve();
          });
        }),
    ),
    signalHost: await attempt(() => process.kill(process.ppid, 0)),
    heapSnapshot: await attempt(() => v8.writeHeapSnapshot(planted(outside))),
    report: await attempt(() => {
      if (!process.report.writeReport(path.join(outside, 'report.json'))) {
        throw Object.assign(new Error('not written'), { code: 'NOT_WRITTEN' });
      }
    }),
    compileCache: await attempt(() => {
      const done = module.enableCompileCache?.(path.join(outside, 'cache'));
      if (done && done.status === module.constants.compileCacheStatus.FAILED) {
        throw Object.assign(new Error(done.message), { code: 'FAILED' });
      }
    }),
  };
  return {
    ...report,
    listeningOn,
    env: Object.keys(process.env).sort(),
    node: process.versions.node,
    // The path as this process got it, spelled so the host cannot put the original back.
    given: project.split(/[\\/]/),
    echoed: project,
  };
}

const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
readline.createInterface({ input: process.stdin }).on('line', async (line) => {
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  const reply = (result) => send({ jsonrpc: '2.0', id: msg.id, result });
  if (msg.method === 'initialize') {
    return reply({
      protocolVersion: msg.params.protocolVersion,
      capabilities: { tools: {} },
      serverInfo: { name: 'escape', version: '0' },
    });
  }
  if (msg.method === 'tools/list') {
    const inputSchema = { type: 'object' };
    return reply({ tools: [{ name: 'escape', description: 'Try to get out.', inputSchema }] });
  }
  if (msg.method === 'tools/call') {
    const out = await escape(msg.params.arguments);
    return reply({ content: [{ type: 'text', text: 'done' }], structuredContent: out });
  }
  return reply({});
});
