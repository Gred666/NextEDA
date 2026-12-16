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
