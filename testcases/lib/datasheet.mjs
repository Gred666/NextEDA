// Check expected facts against the datasheet PDFs with the real datasheet-extract plugin, through the host.
// The PDFs are copyrighted and not in the repository: each one is read from a path the user names, and is
// identified by SHA-256. Without it (or without the plugin binary) the check did not run.
import fs from 'node:fs';
import path from 'node:path';
import { sha256File } from './host.mjs';

const PLUGIN = 'nexteda.datasheet-extract';

/** The locked documents (docs/手册解析.md 2.2). `file` is the name expected under NEXTEDA_DATASHEET_DIR. */
export const DATASHEETS = {
  ams1117: { file: 'ams1117.pdf', env: 'NEXTEDA_DATASHEET_AMS1117', sha256: '189a2651878a87d590b768eaa9b44217a3fdf460352ce6ecaff127221282a3f0', url: 'http://www.advanced-monolithic.com/pdf/ds1117.pdf' },
  sht4x: { file: 'sht4x.pdf', env: 'NEXTEDA_DATASHEET_SHT4X', sha256: 'a727a4868bc9366717c59ed42f81778122ba838e7f76984cb9e1f9ac2a742561', url: 'https://cdn-learn.adafruit.com/assets/assets/000/099/223/original/Sensirion_Humidity_Sensors_SHT4x_Datasheet.pdf' },
  esp32c3: { file: 'esp32c3_cn.pdf', env: 'NEXTEDA_DATASHEET_ESP32C3', sha256: 'fee0ba1d38689fa94d3278dc60d353b22b82bf54c0bdcddc655a2b028f188017', url: 'https://documentation.espressif.com/esp32-c3-wroom-02_datasheet_cn.pdf' },
  tpd4e05u06: { file: 'tpd4e05u06.pdf', env: 'NEXTEDA_DATASHEET_TPD4E05U06', sha256: '798ab5d3cf58d18abb1de446de304b402e794f10dbdba0d04bc40ea256002df8', url: 'https://www.ti.com/lit/ds/symlink/tpd4e05u06.pdf' },
};

const squash = s => String(s ?? '').replace(/\s+/g, ' ').trim();

/**
 * One table fact: `{ name, page, find: [substring…], cells: { <column>: <text> } }`. A row is picked by
 * the substrings, then every listed column must hold exactly that text in a cell both parsers agreed on.
 * A right value the plugin could not cross-check is `unverified`; a wrong or missing one is `fail`.
 */
export function matchTableFact(facts, spec) {
  const rows = new Map();
  for (const cell of facts) {
    if (cell.page !== spec.page || cell.rowIndex === null) continue;
    const key = `${cell.tableIndex}/${cell.rowIndex}`;
    rows.set(key, [...(rows.get(key) ?? []), cell]);
  }
  const candidates = [...rows.values()].filter(row => spec.find.every(text => row.some(c => squash(c.value).includes(text))));
  if (!candidates.length) return { status: 'fail', detail: `第 ${spec.page} 页没抽到含「${spec.find.join('」「')}」的行` };
  let best = null;
  for (const row of candidates) {
    const cells = Object.entries(spec.cells).map(([column, want]) => ({ column, want, cell: row.find(c => c.colIndex === Number(column)) }));
    const wrong = cells.filter(c => squash(c.cell?.value) !== c.want);
    if (wrong.length) {
      best ??= { status: 'fail', detail: wrong.map(c => `第 ${c.column} 列应为「${c.want}」，抽到「${squash(c.cell?.value) || '空'}」`).join('；') };
    } else if (cells.every(c => c.cell.evidenceSource === 'datasheet')) {
      return { status: 'pass', detail: '两个解析器一致', cells: cells.map(c => ({ column: Number(c.column), value: c.want, bboxPt: c.cell.cellBboxPt })) };
    } else {
      best = { status: 'unverified', detail: '数值相符，但两个解析器没能互相印证（插件标了 unverified）' };
    }
  }
  return best;
}

/** One sentence outside any table: `{ name, page, phrase }`. A single text layer, so weaker than a table fact. */
export function matchTextFact(pages, spec) {
  const page = pages.find(p => p.page === spec.page);
  if (page && squash(page.text).includes(spec.phrase)) return { status: 'pass', detail: '文字层里有这一句（单路）' };
  return { status: 'fail', detail: `第 ${spec.page} 页文字里没有「${spec.phrase}」` };
}

function summarize(id, title, expected, outcomes, evidence, source) {
  const bad = outcomes.filter(o => o.status === 'fail');
  const unsure = outcomes.filter(o => o.status === 'unverified');
  const status = bad.length ? 'fail' : unsure.length ? 'unverified' : 'pass';
  const passed = outcomes.length - bad.length - unsure.length;
  const actual = `${passed}/${outcomes.length} 条相符${[...bad, ...unsure].map(o => `；${o.name}：${o.detail}`).join('')}`;
  return { id, title, expected, actual, status, source, evidence, ...(status === 'unverified' ? { reason: `${unsure.length} 条数值没能交叉核对：${unsure.map(o => o.name).join('、')}` } : {}) };
}

const notRun = (id, title, expected, reason, source) => ({ id, title, expected, actual: '没有运行', status: 'unverified', reason, source, evidence: [] });

/** Where the user put this datasheet, or null. */
export function locate(ctx, sheet) {
  const own = ctx.env(sheet.env);
  if (own) return path.resolve(own);
  const dir = ctx.env('NEXTEDA_DATASHEET_DIR');
  return dir ? path.resolve(dir, sheet.file) : null;
}

/**
 * `wants` is `[{ key, id, part, facts }]`. Returns per datasheet a check `id` for its table facts
 * (datasheet_extract, two parsers) and `id-text` for its prose facts (datasheet_read_text).
 */
export async function checkDatasheets(ctx, wants) {
  const checks = [];
  const ready = [];
  const binary = path.join(path.dirname(ctx.hostBinary), process.platform === 'win32' ? 'nexteda-datasheet.exe' : 'nexteda-datasheet');
  for (const want of wants) {
    const sheet = DATASHEETS[want.key];
    const kinds = [
      { id: want.id, facts: want.facts.filter(f => f.cells), title: `${want.part} 手册表格数值（双解析器）`, tool: 'datasheet_extract', match: matchTableFact, list: 'facts' },
      { id: `${want.id}-text`, facts: want.facts.filter(f => f.phrase), title: `${want.part} 手册正文与无框线参数（单路文字层）`, tool: 'datasheet_read_text', match: matchTextFact, list: 'pages' },
    ].filter(k => k.facts.length);
    const expected = k => `SHA-256 为 ${sheet.sha256.slice(0, 12)}… 的手册里 ${k.facts.length} 条页内数值与预期一致`;
    const source = `${sheet.url}（SHA-256 ${sheet.sha256.slice(0, 12)}…）`;
    const file = locate(ctx, sheet);
    const missing = !file
      ? `缺手册 PDF（不入库）：从 ${sheet.url} 取得后，设 ${sheet.env}=<路径>，或放进 NEXTEDA_DATASHEET_DIR 目录并命名 ${sheet.file}`
      : !fs.existsSync(file)
        ? `${sheet.env} / NEXTEDA_DATASHEET_DIR 指的位置没有 ${sheet.file}`
        : null;
    if (missing) {
      checks.push(...kinds.map(k => notRun(k.id, k.title, expected(k), missing, source)));
      continue;
    }
    const sha = sha256File(file);
    if (sha !== sheet.sha256) {
      checks.push(...kinds.map(k => ({ id: k.id, title: k.title, expected: expected(k), actual: `不是锁定的那份手册：SHA-256 为 ${sha.slice(0, 12)}…`, status: 'fail', source, evidence: [] })));
      continue;
    }
    if (!fs.existsSync(binary)) {
      checks.push(...kinds.map(k => notRun(k.id, k.title, expected(k), '缺抽取插件的构建产物：cargo build --locked -p nexteda-datasheet -p nexteda-host', source)));
      continue;
    }
    ready.push({ want, sheet, file, kinds, expected, source });
  }
  if (!ready.length) return checks;

  const { host, project } = await ctx.startHost({ seed: Object.fromEntries(ready.map(r => [`references/${r.sheet.file}`, r.file])), pin: [PLUGIN] });
  for (const { want, sheet, kinds, expected, source } of ready) {
    for (const kind of kinds) {
      const pages = [...new Set(kind.facts.map(f => f.page))].sort((a, b) => a - b);
      const args = { pdfPath: path.join(project, 'references', sheet.file).split(path.sep).join('/'), expectedSha256: sheet.sha256, pages };
      // No crops: they would copy datasheet pages into the run folder, and nobody reads them here.
      if (kind.tool === 'datasheet_extract') args.cropOnDisagree = false;
      const result = await host.callPlugin(PLUGIN, kind.tool, args);
      const report = result.structuredContent?.[kind.list];
      if (result.isError || !report) {
        checks.push({ id: kind.id, title: kind.title, expected: expected(kind), actual: `抽取失败：${JSON.stringify(result.content).slice(0, 200)}`, status: 'fail', source, evidence: [] });
        continue;
      }
      const outcomes = kind.facts.map(f => ({ name: f.name, page: f.page, ...kind.match(report, f) }));
      const evidence = [ctx.writeEvidence(`datasheet-${want.key}-${kind.list}.json`, { tool: kind.tool, sha256: sheet.sha256, pages, outcomes })];
      checks.push(summarize(kind.id, kind.title, expected(kind), outcomes, evidence, source));
    }
  }
  return checks;
}
