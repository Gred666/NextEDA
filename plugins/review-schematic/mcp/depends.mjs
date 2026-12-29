// What a review suggests to record as evidence and structured DAG observations (#588). No side
// effects, so tests can import it (server.mjs starts serving when it is loaded).

export const isSevere = f => f.severity === 'P0' || f.severity === 'P1';

/**
 * Evidence to record from a run: one `fail` per listed P0/P1 finding, and the review as a whole
 * with no circuit-object pseudo-IR `dependsOn` (the host verifies exported artifacts and slices
 * via the Content-Addressed Evidence DAG). The host takes no "pass" from this run that an entry
 * here speaks against (#452): findings and unlisted severe findings speak against everything, while
 * what was not looked at (`awaitingModel` / `skippedRules`) speaks only against the whole
 * (`dependsOn: []`).
 */
export function suggestedEvidence(top, mode, { findings, skippedRules = [], awaitingModel = false }) {
  const whole = { reference: `schreview_run mode=${mode}` };
  const entries = top.map(f => ({
    subject: f.title,
    verdict: 'fail',
    reference: `schreview ${f.ruleId} ${f.findingKey}`,
  }));
  const unlisted = findings.filter(isSevere).length - top.length;
  if (unlisted > 0) entries.push({ subject: `另有 ${unlisted} 条 P0/P1 发现没列在这里`, verdict: 'fail', ...whole });
  const open = [
    ...(awaitingModel ? ['模型部分还没合并'] : []),
    ...(skippedRules.length > 0 ? [`没查的规则：${skippedRules.map(r => `${r.ruleId}（${r.reason}）`).join('、')}`] : []),
  ];
  if (open.length > 0) entries.push({ subject: open.join('；'), verdict: 'unverified', ...whole, dependsOn: [] });
  return awaitingModel ? entries : [...entries, whole];
}

/**
 * Structured zero-IR `ToolObservation` records ingested directly into the host Evidence DAG
 * (`structuredContent.observations`) without LLM transcription (#588).
 */
export function suggestedObservations(top, mode, { findings, skippedRules = [], awaitingModel = false }) {
  const observations = top.map(f => ({
    subject: f.title,
    verdict: 'fail',
    summary: `schreview ${f.ruleId} (${f.severity}) ${f.findingKey}`,
    detail: {
      ruleId: f.ruleId,
      findingKey: f.findingKey,
      severity: f.severity,
      designators: f.designators ?? [],
      nets: f.nets ?? [],
    },
  }));
  const unlisted = findings.filter(isSevere).length - top.length;
  if (unlisted > 0) {
    observations.push({
      subject: `另有 ${unlisted} 条 P0/P1 发现没列在这里`,
      verdict: 'fail',
      summary: `schreview_run mode=${mode} reported ${unlisted} additional severe finding(s)`,
    });
  }
  if (awaitingModel || skippedRules.length > 0) {
    const parts = [
      ...(awaitingModel ? ['模型部分还没合并'] : []),
      ...(skippedRules.length > 0 ? [`没查的规则：${skippedRules.map(r => `${r.ruleId}（${r.reason}）`).join('、')}`] : []),
    ];
    observations.push({
      subject: parts.join('；'),
      verdict: 'unverified',
      summary: `schreview_run mode=${mode} has incomplete coverage`,
    });
  }
  if (observations.length === 0) {
    observations.push({
      subject: `原理图规则复核（mode=${mode}）无 P0/P1 严重问题`,
      verdict: 'pass',
      summary: `schreview_run mode=${mode} completed with 0 severe findings and 0 skipped rules`,
    });
  }
  return observations;
}
