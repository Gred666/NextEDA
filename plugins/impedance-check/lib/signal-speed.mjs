// How much a break in the return path matters, by how much of the signal's edge it takes.

/**
 * The fastest edge a transmitter may have at each USB 2.0 speed (USB 2.0 specification, section 7.3.2). At the
 * `graded` ones the size of a break decides its severity; at high speed any break counts in full.
 */
export const SIGNAL_SPEEDS = {
  'usb-low-speed': { label: 'USB low speed, 1.5 Mbit/s', fastestEdgePs: 75_000, table: 'Table 7-10', graded: true },
  'usb-full-speed': { label: 'USB full speed, 12 Mbit/s', fastestEdgePs: 4_000, table: 'Table 7-9', graded: true },
  'usb-high-speed': { label: 'USB high speed, 480 Mbit/s', fastestEdgePs: 500, table: 'Table 7-8' },
};
/** From this share of the edge on, a break under a low- or full-speed signal is P1 instead of P2 (decided 2026-12-25). */
export const EDGE_SHARE_LIMIT = 0.1;
const LIGHT_MM_PER_PS = 0.299792458;

/**
 * The speed a net rule states, as far as it counts: `{ speed, source }`, or `{ reason }` when there is none that does.
 * A speed lowers the severity, so it has to say where it was read.
 */
export function statedSpeed(rule) {
  const stated = rule?.speed;
  if (stated == null) return { reason: 'the constraints give no signal speed' };
  const speed = Object.hasOwn(SIGNAL_SPEEDS, stated.name ?? '') ? SIGNAL_SPEEDS[stated.name] : null;
  if (!speed) return { reason: `the constraints give the speed ${JSON.stringify(stated.name ?? null)}, which is none of ${Object.keys(SIGNAL_SPEEDS).join(', ')}` };
  const document = typeof stated.source?.document === 'string' ? stated.source.document.trim() : '';
  const page = stated.source?.page;
  if (!document || !Number.isInteger(page) || page < 1) {
    return { reason: `the constraints give ${speed.label} without the document and page it was read from` };
  }
  return { speed, source: `${document}, page ${page}` };
}

/** How long a signal takes over `lengthMm` and back, at most: as slow as if the board surrounded the trace. */
export const roundTripPs = (lengthMm, dielectricConstant) => (2 * lengthMm * Math.sqrt(dielectricConstant)) / LIGHT_MM_PER_PS;

/**
 * How severe a break of `lengthMm` in the return path of a net is, by the net rules that name it. `ungraded` is the
 * severity at high speed and without a speed that counts. Every rule counts: one that states no speed is not
 * overruled by one that does.
 */
export function gradeBreak(rules, lengthMm, dielectricConstant, ungraded) {
  const grades = rules.map(rule => {
    const stated = statedSpeed(rule);
    if (!stated.speed) return { ...stated, severity: ungraded };
    const ps = roundTripPs(lengthMm, dielectricConstant);
    const edgeShare = ps / stated.speed.fastestEdgePs;
    return { ...stated, roundTripPs: ps, edgeShare, severity: !stated.speed.graded ? ungraded : edgeShare < EDGE_SHARE_LIMIT ? 'P2' : 'P1' };
  });
  const share = grade => grade.edgeShare ?? Infinity;
  return grades.reduce((worst, grade) =>
    grade.severity < worst.severity || (grade.severity === worst.severity && share(grade) > share(worst)) ? grade : worst);
}

/** The grade in words, for a break described as `way`, and what a finding carries of it. */
export function describeGrade(grade, net, way) {
  if (!grade.speed) return { text: `Judged as high speed for "${net}": ${grade.reason}.`, fields: {} };
  const roundTrip = Math.ceil(grade.roundTripPs);
  const edgeSharePct = Number((grade.edgeShare * 100).toFixed(1));
  return {
    text:
      `${way} and back a signal takes at most ${roundTrip} ps, ${edgeSharePct}% of the fastest edge of ${grade.speed.label} ` +
      `(${grade.speed.fastestEdgePs} ps, USB 2.0 specification ${grade.speed.table}). Speed from ${grade.source}.`,
    fields: { speed: grade.speed.label, speedSource: grade.source, roundTripPs: roundTrip, edgeSharePct },
  };
}
