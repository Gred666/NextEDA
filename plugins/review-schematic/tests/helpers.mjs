// NextEDA: small in-memory netlist builders shared by the NextEDA regression tests.
import { buildModel } from '../scripts/parse-netlist.mjs';
import { lintModel } from '../scripts/lint.mjs';

export const netlist = components => ({ version: '2.0.0', components, designRule: { netRule: {} } });

/** One netlist component. `pins` is a list of [number, name, net]. */
export const comp = (uid, designator, props, pins) => ({
  props: { 'Unique ID': uid, Designator: designator, ...props },
  pinInfoMap: Object.fromEntries(pins.map(([number, name, net]) => [number, { number, name, net }])),
});

/** LED pins as [anodeNet, cathodeNet]. */
export const ledPins = (anode, cathode) => [['1', 'K', cathode], ['2', 'A', anode]];

export const lintOf = (components, options = {}) =>
  lintModel(buildModel(netlist(components)), { mode: 'standard', ...options });

export const findingsOf = (lint, ruleId) => lint.findings.filter(f => f.ruleId === ruleId);

/**
 * A drawn schematic in the shape of jlceda_export_schematic's wiring.json. `pages` maps a page name to rows:
 * ['wire', net, x1, y1, x2, y2, ...], ['flag' | 'port', net, x, y], ['link', x1, y1, x2, y2],
 * ['pin', 'R1.2', x, y] (the uid is the designator) and ['symbol', kind].
 */
export function drawn(pages) {
  const pairs = xs => xs.flatMap((_, i) => (i % 2 ? [] : [[xs[i], xs[i + 1]]]));
  return {
    schemaVersion: 1,
    pages: Object.entries(pages).map(([name, rows]) => {
      const of = kind => rows.filter(r => r[0] === kind).map((r, i) => [`${name}-${kind}-${i}`, ...r.slice(1)]);
      const symbols = (kind, as) => of(kind).map(([id, net, ...at]) => ({ id, kind: as, net, points: pairs(at) }));
      return {
        name,
        wires: of('wire').map(([id, net, ...line]) => ({ id, net, line })),
        names: [...symbols('flag', 'netflag'), ...symbols('port', 'netport')],
        links: of('link').map(([id, ...at]) => ({ id, points: pairs(at) })),
        pins: of('pin').map(([, ref, ...point]) => {
          const [designator, number] = ref.split('.');
          return { uid: designator, designator, number, point };
        }),
        other: of('symbol').map(([id, kind]) => ({ id, kind })),
      };
    }),
  };
}
