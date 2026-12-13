// Emit the pinned, dual-source method declarations exercised by the pair probe.
const ts = require('typescript');
const fs = require('node:fs');
const { execFileSync } = require('node:child_process');
const { deepStrictEqual, ok } = require('node:assert/strict');
const path = require('node:path');
const types = require('@jlceda/pro-api-types/package.json').version;
const file = require.resolve('@jlceda/pro-api-types/index.d.ts');
const src = ts.createSourceFile(file, fs.readFileSync(file, 'utf8'), ts.ScriptTarget.Latest);
const classes = src.statements.find(s => ts.isModuleDeclaration(s) && s.name.text === 'global')
  .body.statements.filter(ts.isClassDeclaration);
const cli = (...args) => execFileSync(process.env.NEXTEDA_EDA_CLI || 'lceda-pro', args,
  { encoding: 'utf8', timeout: 15000 });
const client = cli('--help').trimStart().split(/\r?\n/)[0];
const methods = {
  'read.nets': ['SCH_ManufactureData.getNetlistFile', 'PCB_ManufactureData.getNetlistFile'],
  'write.place': ['SCH_SourcePrimitiveComponent.add'],
  'write.connect': ['SCH_SourcePrimitiveWire.add'],
};
const declarations = {};
for (const [key, names] of Object.entries(methods)) {
  declarations[key] = names.map(full => {
    const [owner, name] = full.split('.');
    const cls = classes.find(c => c.name.text === owner);
    const matches = cls.members.filter(m => ts.isMethodDeclaration(m) && m.name.text === name);
    ok(matches.length === 1, `review overloads: ${full}`);
    const { value, ok: success } = JSON.parse(cli('doc', 'api', '--class-name', owner, '--method-name', name));
    ok(success && value.returns.type);
    deepStrictEqual(value.params.map(p => p.name), matches[0].parameters.map(p => p.name.text));
    return { method: full, typescript: matches[0].getText(src),
      params: value.params.map(({name, type, required}) => ({name, type, required})),
      returns: value.returns.type, async: value.isAsync };
  });
}
const snapshot = JSON.stringify({ client, types, declarations }, null, 2) + '\n';
const target = path.join(__dirname, '../../crates/nexteda-eda/templates/v1/capabilities.json');
if (process.argv[2] === '--update') fs.writeFileSync(target, snapshot);
else deepStrictEqual(JSON.parse(fs.readFileSync(target, 'utf8')), JSON.parse(snapshot));
