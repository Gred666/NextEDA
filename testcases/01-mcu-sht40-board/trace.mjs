// Requirement traceability check (D39: no silent gaps, missing data is never a pass).
const RESULTS = new Set(['pass', 'fail', 'unverified']);
const STRONG_SOURCES = new Set(['tool', 'datasheet', 'measurement', 'standard']);

/** Requirement ids in a design.md table: the first cell of each row that starts with REQ-. */
export function requirementIds(markdown) {
  return [...markdown.matchAll(/^\|\s*(REQ-\d+)\s*\|/gm)].map(m => m[1]);
}

/** Problems with a traceability table against the requirement list; empty means it is sound. */
export function traceProblems(ids, rows) {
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
    if (row.result === 'pass' && !(row.evidence ?? []).some(e => STRONG_SOURCES.has(e.source))) {
      problems.push(`${row.req}: marked pass without tool, datasheet, measurement or standard evidence`);
    }
    if (row.result === 'unverified' && !row.reason) problems.push(`${row.req}: unverified without a reason`);
  }
  return problems;
}
