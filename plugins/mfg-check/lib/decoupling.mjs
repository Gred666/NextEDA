// MFG-029: how far the nearest decoupling capacitor is from each power pin of an IC.
//
// Measured in a straight line between pad centres. A trace cannot be shorter than that, so a pin over
// its limit is over it on the board too; a pin within it is not shown to comply.
import fs from 'node:fs';

const LIMITS = JSON.parse(fs.readFileSync(new URL('./decoupling-limits.json', import.meta.url), 'utf8'));

const IC = /^(U|IC)\d+$/i;
const CAPACITOR = /^(C|CE|EC)\d+$/i;
const SUPPLY_NAME = /^((A|D|IO|P)?V(DD|CC)[A-Z0-9_/]*|VBAT[A-Z0-9_]*|V(IN|OUT)\d*|3V3|5V|V\+|VS)$/i;
/** Names that are supply pins only when the net is a supply net: an op amp has IN and OUT too. */
const MAYBE_SUPPLY_NAME = /^(IN|OUT)\d*$/i;
const SUPPLY_NET = /^(\+|V(BUS|CC|DD|IN|BAT|SYS|OUT)|\d+V)/i;
const GROUND_NET = /gnd|^vss\d*$|^0v$/i;
/** A regulator's output pins of one name and net (a pin and its tab) are one output, decoupled once. */
const OUTPUT_NAME = /^V?OUT\d*$/i;

const round = mm => Math.round(mm * 100) / 100;
const refOf = pad => pad.slice(0, pad.lastIndexOf('.'));

/** The limit in force for one pin: the tightest one that was read somewhere, else the fallback. */
function limitFor(pad, partName, given) {
  const sourced = given.filter(l => l.pin === pad.name || l.part === pad.ref)
    .map(l => ({ maxMm: l.maxMm, basis: 'caller', source: l.source }));
  for (const { match, maxMm, source } of LIMITS.parts) {
    if (!new RegExp(match, 'i').test(partName)) continue;
    sourced.push({ maxMm, basis: 'datasheet', source: `${source.document}, section ${source.section}, page ${source.page}` });
  }
  if (sourced.length === 0) return { maxMm: LIMITS.fallback.maxMm, basis: 'provisional', source: LIMITS.fallback.reason };
  return sourced.sort((a, b) => a.maxMm - b.maxMm)[0];
}

/** The caller's limits, refused whole when one of them cannot be read. */
export function readLimits(raw) {
  if (raw === undefined || raw === null) return [];
  if (!Array.isArray(raw)) throw new Error('decouplingLimits must be an array');
  return raw.map((l, i) => {
    const at = `decouplingLimits[${i}]`;
    if (!l || typeof l !== 'object' || Array.isArray(l)) throw new Error(`${at} must be an object`);
    const unknown = Object.keys(l).filter(k => !['pin', 'part', 'maxMm', 'source'].includes(k));
    if (unknown.length) throw new Error(`${at}: unknown field ${unknown.join(', ')}`);
    if ((typeof l.pin === 'string') === (typeof l.part === 'string')) throw new Error(`${at}: give either pin (like "U1.3") or part (like "U1")`);
    if (typeof l.maxMm !== 'number' || !Number.isFinite(l.maxMm) || !(l.maxMm > 0)) throw new Error(`${at}: maxMm must be a number above 0`);
    if (typeof l.source !== 'string' || !l.source.trim()) throw new Error(`${at}: source must say where the limit comes from (document and page)`);
    return { pin: l.pin, part: l.part, maxMm: l.maxMm, source: l.source.trim() };
  });
}

/**
 * `pads` are the board's pads with `name`, `ref`, `net`, `layer`, `xMm`, `yMm`; `parts` is the snapshot's
 * parts table, which carries the pin names and part numbers. Returns the measurements, one finding for
 * each pin over its limit, and what could not be checked.
 */
export function checkDecoupling({ pads, parts = {}, limits = [] }) {
  const given = readLimits(limits);
  const skipped = [];
  const pins = [];
  const unnamed = new Set();

  const capacitors = new Map(); // ref -> its pads
  for (const p of pads) if (CAPACITOR.test(p.ref)) capacitors.set(p.ref, [...(capacitors.get(p.ref) ?? []), p]);
  const toGround = [...capacitors.values()].filter(own => own.some(p => p.net && GROUND_NET.test(p.net))).flat();

  for (const pad of pads) {
    const declared = given.some(l => l.pin === pad.name);
    if (!declared && !IC.test(pad.ref)) continue;
    if (!pad.net || GROUND_NET.test(pad.net)) continue;
    const part = parts[pad.ref] ?? {};
    const pinNumber = pad.name.slice(pad.name.lastIndexOf('.') + 1);
    const pinName = String((part.pins ?? []).find(p => String(p.pinNumber) === pinNumber)?.pinName ?? '').trim();
    if (!declared) {
      // An unnamed pin matters only where it could be a supply: a net named like one, or one with a capacitor to ground.
      if (!pinName && (SUPPLY_NET.test(pad.net) || toGround.some(c => c.net === pad.net))) unnamed.add(pad.ref);
      if (!(SUPPLY_NAME.test(pinName) || (MAYBE_SUPPLY_NAME.test(pinName) && SUPPLY_NET.test(pad.net)))) continue;
    }

    const partName = String(part.manufacturerPart ?? part.subPart ?? '').replace(/\.\d+$/, '');
    const limit = limitFor(pad, partName, given);
    const nearest = toGround
      .filter(c => c.net === pad.net)
      .map(c => ({ c, mm: Math.hypot(c.xMm - pad.xMm, c.yMm - pad.yMm) }))
      .sort((a, b) => a.mm - b.mm)[0];
    pins.push({
      pin: pad.name,
      pinName: pinName || null,
      net: pad.net,
      atMm: [round(pad.xMm), round(pad.yMm)],
      capacitor: nearest ? nearest.c.name : null,
      capacitorAtMm: nearest ? [round(nearest.c.xMm), round(nearest.c.yMm)] : null,
      distanceMm: nearest ? round(nearest.mm) : null,
      sameLayer: nearest ? nearest.c.layer === pad.layer : null,
      limitMm: limit.maxMm,
      basis: limit.basis,
      source: limit.source,
      over: !nearest || nearest.mm > limit.maxMm,
    });
  }

  // Of one output, only the pin nearest its capacitor is judged.
  const distance = m => m.distanceMm ?? Infinity;
  const output = m => (OUTPUT_NAME.test(m.pinName ?? '') ? `${refOf(m.pin)} ${m.pinName} ${m.net}` : m.pin);
  const judged = pins.filter(m => !pins.some(o => output(o) === output(m) && (distance(o) < distance(m) || (distance(o) === distance(m) && o.pin < m.pin))));

  const findings = judged.filter(m => m.over).map(m => {
    const provisional = m.basis === 'provisional';
    const where = `${m.pin}${m.pinName ? ` (${m.pinName})` : ''} on ${m.net} at (${m.atMm.join(', ')}) mm`;
    const what = m.capacitor
      ? `the nearest capacitor to ground, pad ${m.capacitor} at (${m.capacitorAtMm.join(', ')}) mm, is ${m.distanceMm} mm away in a straight line${m.sameLayer ? '' : ', on another layer'}`
      : `no capacitor joins ${m.net} to ground`;
    return {
      severity: provisional ? 'P2' : 'P1',
      title: provisional ? 'Decoupling capacitor may be too far (provisional limit)' : 'Decoupling capacitor too far from the power pin',
      observation: `${where}: ${what}; the limit is ${m.limitMm} mm (${m.source}).`,
      suggestion: provisional
        ? 'Read the layout section of this part\'s datasheet, then pass its limit in decouplingLimits with the document and page.'
        : 'Move a decoupling capacitor next to the pin, on the same side of the board, and export again.',
      designators: [...new Set([refOf(m.pin), ...(m.capacitor ? [refOf(m.capacitor)] : [])])],
      provisional,
    };
  });

  if (unnamed.size) skipped.push({ checkId: 'MFG-029:pins', reason: `the snapshot does not name the pins of ${[...unnamed].sort().join(', ')} on supply nets, so their power pins were not measured; name them in decouplingLimits` });
  for (const l of given) {
    const hit = pins.some(m => (l.pin ? m.pin === l.pin : refOf(m.pin) === l.part));
    if (!hit) skipped.push({ checkId: `MFG-029:${l.pin ?? l.part}`, reason: `decouplingLimits names ${l.pin ?? l.part}, which has no power pin on the board; nothing was measured for it` });
  }
  return { pins: judged, findings, skipped };
}
