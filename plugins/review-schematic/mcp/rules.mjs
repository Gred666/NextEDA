// NextEDA (not an upstream file): which deterministic rules each mode of the MCP entry runs. No side effects,
// so tests can import it (importing server.mjs starts the stdio server).
/**
 * The deterministic rules each engine mode enables, as `scripts/lint.mjs` (`lintModel`) lists them; `rules` is the
 * engine's standard set without the model (upstream `--mode standard --no-ai`). Copied, not imported, so the
 * engine stays as upstream ships it; `server.test.mjs` compares these lists with the engine source.
 */
export const RULE_SETS = {
  quick: ['R001', 'R002', 'R003', 'R004', 'R005', 'R006', 'R014', 'R015', 'R016', 'R017', 'R026', 'R029',
    'R064', 'R065', 'R066'],
  standard: ['R001', 'R002', 'R003', 'R004', 'R005', 'R006', 'R007', 'R008', 'R009', 'R010', 'R011',
    'R012', 'R013', 'R014', 'R015', 'R016', 'R017', 'R018', 'R019', 'R020', 'R023', 'R026', 'R029',
    'R030', 'R031', 'R032', 'R033', 'R034', 'R035', 'R036', 'R037', 'R038', 'R039',
    'R040', 'R041', 'R042', 'R043', 'R046', 'R047', 'R048', 'R049', 'R050', 'R051', 'R052',
    'R054', 'R056', 'R058', 'R061', 'R062', 'R063', 'R064', 'R065', 'R066'],
  strict: ['R001', 'R002', 'R003', 'R004', 'R005', 'R006', 'R007', 'R008', 'R009', 'R010', 'R011',
    'R012', 'R013', 'R014', 'R015', 'R016', 'R017', 'R018', 'R019', 'R020', 'R023', 'R025', 'R026',
    'R027', 'R028', 'R029', 'R030', 'R031', 'R032', 'R033', 'R034', 'R035', 'R036', 'R037', 'R038', 'R039',
    'R040', 'R041', 'R042', 'R043', 'R044', 'R045', 'R046', 'R047', 'R048', 'R049', 'R050', 'R051', 'R052',
    'R053', 'R054', 'R055', 'R056', 'R058', 'R060', 'R061', 'R062', 'R063', 'R064', 'R065', 'R066'],
};
export const engineMode = mode => (mode === 'rules' ? 'standard' : mode);

/** Rules this mode leaves out (compared with strict, the largest set), apart from rules skipped for missing input. */
export function rulesNotRun(mode) {
  const ran = new Set(RULE_SETS[engineMode(mode)]);
  const ruleIds = RULE_SETS.strict.filter(id => !ran.has(id));
  return { ruleIds, reason: ruleIds.length ? `not enabled in ${mode} mode; strict runs them` : 'none' };
}
