// NextEDA (not an upstream file): names that lead nowhere. A label, port or power symbol joins what carries the
// same name, on this page or another; a name that only one connected piece of the drawing carries joins nothing.
// The netlist cannot show it: a label on a wire that already runs from pin to pin looks like any other net name.
import { boxAround } from './drawing.mjs';

/**
 * Names that only one piece of `readDrawing` carries: `{ names: [{ name, kind, page, pins, bbox }] }`. `{ reason }`
 * instead when the netlist has a pin on such a name that the drawing does not show.
 */
export function danglingNames(pieces, model) {
  const carriers = new Map();
  for (const piece of pieces) {
    for (const name of piece.names.keys()) carriers.set(name, [...(carriers.get(name) ?? []), piece]);
  }
  const names = [];
  for (const [name, [piece, ...more]] of carriers) {
    if (more.length) continue;
    const here = new Set(piece.pins.map(p => `${p.uid}/${p.number}`));
    const elsewhere = model.nets.find(n => n.name === name)?.pins.find(p => !here.has(`${p.uid}/${p.pin}`));
    if (elsewhere) {
      return { reason: `the drawing and the netlist differ: ${elsewhere.designator}.${elsewhere.pin} is on ${name} in the netlist and not in the drawing` };
    }
    const { kind, marks } = piece.names.get(name);
    names.push({ name, kind, page: piece.page, pins: piece.pins, bbox: boxAround(marks) });
  }
  return { names };
}
