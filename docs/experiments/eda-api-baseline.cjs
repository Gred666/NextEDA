// Regenerate the reviewed CLI help surface in a separate file, not at application startup.
const ts = require('typescript');
const fs = require('node:fs');
const path = require('node:path');
const {execFileSync} = require('node:child_process');
const assert = require('node:assert/strict');
const root = path.join(__dirname, '../../crates/nexteda-eda');
const templates = path.join(root, 'templates/v1');
const read = file => ts.createSourceFile(file, fs.readFileSync(file, 'utf8'), ts.ScriptTarget.Latest);
const types = read(require.resolve('@jlceda/pro-api-types/index.d.ts'));
const eda = types.statements.find(n => ts.isModuleDeclaration(n) && n.name.text === 'global')
  .body.statements.find(n => ts.isClassDeclaration(n) && n.name.text === 'EDA');
const fields = new Map(eda.members.filter(ts.isPropertyDeclaration)
  .map(m => [m.name.text, m.type.getText(types)]));
// session.rs also asks for roots outside *.js.
const calls = new Set(['SYS_FileSystem.getProjectsPaths']);
for (const file of fs.readdirSync(templates).filter(f => f.endsWith('.js'))) {
  const src = read(path.join(templates, file));
  function visit(node) {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
      const obj = node.expression.expression;
      if (ts.isPropertyAccessExpression(obj) && obj.expression.getText(src) === 'eda') {
        assert(fields.has(obj.name.text));
        calls.add(`${fields.get(obj.name.text)}.${node.expression.name.text}`);
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(src);
}
const run = (...args) => execFileSync(process.env.NEXTEDA_EDA_CLI || 'lceda-pro', args,
  {encoding: 'utf8', timeout: 15000});
const header = () => run('--help').trimStart().split(/\r?\n/)[0];
const client = header();
function help(...args) {
  const data = JSON.parse(run('doc', 'api', ...args));
  assert.equal(data.ok, true);
  return data.value;
}
function names(entries) {
  const result = entries.map(e => e.name).sort();
  assert(result.length && result.every(Boolean) && new Set(result).size === result.length);
  return result;
}
const catalog = names(help().types);
const classes = {}, signatures = {};
for (const method of [...calls].sort()) {
  const [owner, name] = method.split('.');
  assert(catalog.includes(owner));
  classes[owner] ??= names(help('--class-name', owner).methods);
  assert(classes[owner].includes(name));
  const detail = help('--class-name', owner, '--method-name', name);
  signatures[method] = {isAsync:detail.isAsync, returns:{type:detail.returns.type},
    params:detail.params.map(({name, type, required, enumValues}) => ({name, type, required, enumValues}))};
}
assert.equal(header(), client);
const baseline = {client, catalog, classes, signatures};
if (process.argv[2]) fs.writeFileSync(process.argv[2], JSON.stringify(baseline, null, 2) + '\n', {flag:'wx'});
else assert.deepEqual(JSON.parse(JSON.stringify(baseline)), JSON.parse(fs.readFileSync(path.join(templates, 'api.json'), 'utf8')));
