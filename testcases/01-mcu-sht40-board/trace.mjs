// Requirement traceability check (D39: no silent gaps, missing data is never a pass).
const RESULTS = new Set(['pass', 'fail', 'unverified']);
const STRONG_SOURCES = new Set(['tool', 'datasheet', 'measurement', 'standard']);

/** Requirement ids in a design.md table: the first cell of each row that starts with REQ-. */
export function requirementIds(markdown) {
  return [...markdown.matchAll(/^\|\s*(REQ-\d+)\s*\|/gm)].map(m => m[1]);
}

/**
 * Problems with a traceability table against the requirement list; empty means it is sound.
 * A `pass` needs tool, datasheet, measurement or standard evidence, and each such evidence names the
 * check of this run that backs it (`check`), so a pass in the table can never outlive its check.
 * `checkIds`, when given, are the checks of this run: evidence naming any other check is a problem.
 */
export function traceProblems(ids, rows, checkIds = null) {
  const problems = [];
  const seen = new Map();
  for (const row of rows) seen.set(row.req, (seen.get(row.req) ?? 0) + 1);
  for (const id of ids) {
    if (!seen.has(id)) problems.push(`${id}: no trace row (silent gap)`);
    else if (seen.get(id) > 1) problems.push(`${id}: ${seen.get(id)} trace rows`);
  }
  for (const req of seen.keys()) if (!ids.includes(req)) problems.push(`${req}: trace row for an unknown requirement`);
  for (const row of rows) {
    if (!RESULTS.has(row.result)) problems.push(`${row.req}: result ${JSON.stringify(row.result)} is not pass/fail/unverified`);
    const strong = (row.evidence ?? []).filter(e => STRONG_SOURCES.has(e.source));
    if (row.result === 'pass' && strong.length === 0) {
      problems.push(`${row.req}: marked pass without tool, datasheet, measurement or standard evidence`);
    }
    for (const e of strong) {
      if (typeof e.check !== 'string') problems.push(`${row.req}: ${e.source} evidence names no check of this run`);
      else if (checkIds && !checkIds.includes(e.check)) problems.push(`${row.req}: evidence names unknown check ${e.check}`);
    }
    if (row.result === 'unverified' && !row.reason) problems.push(`${row.req}: unverified without a reason`);
  }
  return problems;
}

/**
 * What each requirement comes to in this run: a `pass` row stays a pass only while every check its
 * evidence names passed; a failed check makes it a fail, anything else (unverified, not run) unverified.
 */
export function traceResults(rows, statusById) {
  return rows.map(row => {
    if (row.result !== 'pass') return { req: row.req, result: row.result, reason: row.reason };
    const named = (row.evidence ?? []).filter(e => typeof e.check === 'string');
    const failed = named.filter(e => statusById[e.check] === 'fail');
    if (failed.length) return { req: row.req, result: 'fail', reason: `${failed.map(e => e.check).join('、')} 失败` };
    const open = named.filter(e => statusById[e.check] !== 'pass');
    if (open.length) return { req: row.req, result: 'unverified', reason: `${open.map(e => `${e.check} ${statusById[e.check] ?? '没有运行'}`).join('、')}` };
    return { req: row.req, result: 'pass' };
  });
}
