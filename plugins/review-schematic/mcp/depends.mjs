// The circuit objects a review finding rests on (#357 step 4). No side effects, so tests can
// import it (server.mjs starts serving when it is loaded).

/** The most objects a suggested piece of evidence may name (the host's limit). */
const MAX_DEPENDS_ON = 256;

/**
 * The parts and nets a model finding cites as its evidence (`kind: component | pin | net`), which
 * is what the model actually read, however far it followed a power domain or a divider. Null when
 * it cites anything else (a DRC primitive) or a part the netlist lacks, so nothing is left out.
 */
function citedObjects(finding, model) {
  const evidence = finding.evidence ?? [];
  if (!evidence.length) return null;
  const byUid = new Map((model.components ?? []).map(c => [c.uid, c.designator]));
  const parts = new Set();
  const nets = new Set();
  for (const e of evidence) {
    if (e.kind === 'net' && e.net) nets.add(e.net);
    else if ((e.kind === 'component' || e.kind === 'pin') && byUid.get(e.uid)) {
      parts.add(byUid.get(e.uid));
      if (e.kind === 'pin' && e.net) nets.add(e.net);
    } else return null;
  }
  return { parts, nets };
}

/**
 * The circuit objects a finding rests on (#357 step 4): its parts and nets (for a rule, its
 * location; for a model, the evidence it cites), and every part on those nets, since a rule about a net reads the parts hanging on it (the pull-down on CC1 for a
 * finding located at J1 and CC1). Null when that is nothing, more than the host takes, or the
 * netlist was not read: the evidence is then judged by whole files, which never misses a change.
 */
export function findingDependsOn(finding, model) {
  if (!model) return null;
  // A rule's location names what the rule read; a model's location is only where it points.
  const cited = finding.source === 'ai' ? citedObjects(finding, model) : null;
  if (finding.source === 'ai' && !cited) return null;
  const parts = cited ? cited.parts : new Set(finding.location?.designators ?? []);
  const nets = cited ? cited.nets : new Set(finding.location?.nets ?? []);
  const byName = new Map((model.nets ?? []).map(n => [n.name, n]));
  for (const name of nets) {
    const net = byName.get(name);
    if (!net) return null;
    for (const pin of net.pins ?? []) if (pin.designator) parts.add(pin.designator);
  }
  const keys = [...[...parts].sort().map(p => `part:${p}`), ...[...nets].sort().map(n => `net:${n}`)];
  return keys.length > 0 && keys.length <= MAX_DEPENDS_ON ? keys : null;
}
