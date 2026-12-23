// The circuit objects a review finding rests on (#357 step 4). No side effects, so tests can
// import it (server.mjs starts serving when it is loaded).

/** The most objects a suggested piece of evidence may name (the host's limit). */
const MAX_DEPENDS_ON = 256;

/**
 * The circuit objects a finding rests on (#357 step 4): its parts and nets, and every part on
 * those nets, since a rule about a net reads the parts hanging on it (the pull-down on CC1 for a
 * finding located at J1 and CC1). Null when that is nothing, more than the host takes, or the
 * netlist was not read: the evidence is then judged by whole files, which never misses a change.
 */
export function findingDependsOn(finding, model) {
  if (!model) return null;
  const parts = new Set(finding.location?.designators ?? []);
  const nets = new Set(finding.location?.nets ?? []);
  const byName = new Map((model.nets ?? []).map(n => [n.name, n]));
  for (const name of nets) {
    const net = byName.get(name);
    if (!net) return null;
    for (const pin of net.pins ?? []) if (pin.designator) parts.add(pin.designator);
  }
  const keys = [...[...parts].sort().map(p => `part:${p}`), ...[...nets].sort().map(n => `net:${n}`)];
  return keys.length > 0 && keys.length <= MAX_DEPENDS_ON ? keys : null;
}
