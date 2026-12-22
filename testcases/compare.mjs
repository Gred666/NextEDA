#!/usr/bin/env node
// Compare per-vendor run records of one work version:  node testcases/compare.mjs <records dir>
// Exit code 1 when records do not describe the same work version, commit and check set, or when a
// vendor has a failing check; scripted (not model) records are listed but never counted as a vendor result.
import fs from 'node:fs';
import path from 'node:path';
import { runKind } from './lib/records.mjs';

const dir = process.argv[2];
if (!dir) {
  console.error('usage: node testcases/compare.mjs <records dir>');
  process.exit(2);
}
const records = fs.readdirSync(dir).filter(f => f.endsWith('.json')).sort().map(f => ({ file: f, ...JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8')) })).filter(r => r.run);
if (!records.length) {
  console.error(`no run records (files with a "run" section) in ${dir}`);
  process.exit(2);
}
const problems = [];
const first = records[0];
const key = r => `${r.work.version}@${r.work.commit}`;
for (const r of records) {
  if (key(r) !== key(first)) problems.push(`${r.file}: work ${key(r)} differs from ${first.file} (${key(first)})`);
  if (r.work.dirty) problems.push(`${r.file}: recorded on a dirty working tree`);
}
const checkIds = r => r.cases.flatMap(c => c.checks.filter(k => k.mode === 'live').map(k => `${c.id}/${k.id}`)).sort();
const ids = checkIds(first);
for (const r of records) if (JSON.stringify(checkIds(r)) !== JSON.stringify(ids)) problems.push(`${r.file}: live check set differs from ${first.file}`);

const KIND = { model: ['', '是'], scripted: [' (scripted)', '否（脚本化假传输）'], 'not-run': [' (not run)', '否（模型没有运行）'] };
const name = r => `${r.run.vendor}/${r.run.requestedModel}${KIND[runKind(r.run)][0]}`;
console.log(`作品 ${first.work.name} ${first.work.version} @ ${first.work.commit?.slice(0, 12)}\n`);
console.log(['检查项', ...records.map(name)].join(' | '));
for (const id of ids) {
  const cells = records.map(r => r.cases.flatMap(c => c.checks.map(k => ({ ...k, key: `${c.id}/${k.id}` }))).find(k => k.key === id)?.status ?? '-');
  console.log([id, ...cells].join(' | '));
}
console.log('\n厂商 | 模型实测 | 通过/失败/未验证 | 输入 token | 输出 token | 费用 USD');
for (const r of records) {
  const s = r.summary;
  console.log([name(r), KIND[runKind(r.run)][1], `${s.pass}/${s.fail}/${s.unverified}`, r.run.usage.inputTokens, r.run.usage.outputTokens, r.run.costUsd ?? '未计算'].join(' | '));
}
// Offline checks pass without any model, so a vendor passes only on its live checks: all of them.
const livePassed = r => {
  const live = r.cases.flatMap(c => c.checks.filter(k => k.mode === 'live'));
  return live.length > 0 && live.every(k => k.status === 'pass');
};
const passing = new Set(records.filter(r => r.run.modelRun && r.summary.fail === 0 && livePassed(r)).map(r => r.run.vendor));
console.log(`\n实测通过的厂商：${passing.size ? [...passing].sort().join('、') : '无'}`);
for (const r of records) if (r.summary.fail > 0) problems.push(`${r.file}: ${r.summary.fail} failing checks`);
if (problems.length) {
  console.log(`\n问题：\n${problems.map(p => `- ${p}`).join('\n')}`);
  process.exit(1);
}
