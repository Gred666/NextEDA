// Read declarations and query static CLI help only. Never open or invoke an editor project.
const ts = require('typescript');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const cli = process.env.NEXTEDA_EDA_CLI || 'lceda-pro';

function query(...args) {
  const run = spawnSync(cli, ['doc', 'api', ...args], {encoding: 'utf8', timeout: 15000});
  if (run.error) throw run.error;
  const response = JSON.parse(run.stdout);
  if (run.status === 0 && response.ok === true) return response.value;
  if (run.status === 1 && response.error?.code === 'DOC_QUERY_FAILED') return response.error;
  throw new Error(`CLI failed (${run.status}): ${run.stderr}`);
}

function walk(node, fn) {
  fn(node);
  ts.forEachChild(node, child => walk(child, fn));
}

const file = require.resolve('@jlceda/pro-api-types/index.d.ts');
const declarations = ts.createSourceFile(file, fs.readFileSync(file, 'utf8'), ts.ScriptTarget.Latest);
const classes = new Map();
walk(declarations, node => {
  if (ts.isClassDeclaration(node) && node.name) classes.set(node.name.text, node);
});
const fields = new Map(classes.get('EDA').members.filter(ts.isPropertyDeclaration)
  .map(n => [n.name.getText(declarations), n.type.getText(declarations)]));
const methods = new Set(['dmt_SourceProject.virtualOpenProject']);
const root = path.join(__dirname, '../../crates/nexteda-eda/templates/v1');
for (const filename of fs.readdirSync(root).filter(f => f.endsWith('.js'))) {
  const source = ts.createSourceFile(filename, fs.readFileSync(path.join(root, filename), 'utf8'), ts.ScriptTarget.Latest);
  walk(source, node => {
    if (!ts.isCallExpression(node) || !ts.isPropertyAccessExpression(node.expression)) return;
    const {expression: obj, name} = node.expression;
    if (ts.isPropertyAccessExpression(obj) && obj.expression.getText(source) === 'eda') {
      methods.add(`${obj.name.text}.${name.text}`);
    }
  });
}

const catalog = query().types;
const types = new Set(catalog.map(t => t.name));
console.log('catalog', catalog.length, 'distinct names', types.size);
const counters = { declared: 0, inCatalog: 0, detailed: 0, sameParameterNames: 0 };
for (const method of [...methods].sort()) {
  const [field, name] = method.split('.');
  const owner = fields.get(field);
  const overloads = classes.get(owner)?.members.filter(m => ts.isMethodDeclaration(m) && m.name.getText(declarations) === name) ?? [];
  if (overloads.length) counters.declared++;
  if (types.has(owner)) counters.inCatalog++;
  if (!owner) { console.log(method, 'missing class'); continue; }
  const detail = query('--class-name', owner, '--method-name', name);
  if (detail.code) { console.log(method, detail.code); continue; }
  counters.detailed++;
  const names = (detail.params ?? []).map(p => p.name).join(',');
  if (overloads.some(m => m.parameters.map(p => p.name.getText(declarations)).join(',') === names)) {
    counters.sameParameterNames++;
  } else console.log(method, 'check parameters:', names);
  const signature = JSON.stringify([detail.params, detail.returns, detail.isAsync]);
  console.log(method, createHash('sha256').update(signature).digest('hex'));
}
console.log('methods including alpha control', methods.size, counters);
