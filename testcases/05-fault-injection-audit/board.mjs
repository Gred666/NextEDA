// A small, fully synthetic "good board" in the two forms the checkers read:
//   netlist()      - a JLCEDA .enet netlist object for the schematic review
//   manufacturing()- Gerber directory, BOM/CPL tables and a board snapshot for the manufacturing cross-check
// Both are built from code so the fixture is reproducible and reviewable; no vendor data. It is
// not the real case 1 board: that one replaces it when the EDA lane exports it (see README).

const comp = (uid, designator, props, pins) => ({
  props: { 'Unique ID': uid, Designator: designator, Footprint: `FP-${designator}`, ...props },
  pinInfoMap: Object.fromEntries(pins.map(([number, name, net]) => [number, { number, name, net }])),
});
const resistor = (designator, value, a, b) => comp(designator, designator, { Value: value }, [['1', '1', a], ['2', '2', b]]);
const capacitor = (designator, value, a, b) => comp(designator, designator, { Value: value }, [['1', '1', a], ['2', '2', b]]);

/** Components of the good schematic: USB-C power in, an MCU, an I2C sensor, decoupling and CC resistors. */
export function goodComponents() {
  return {
    usb: comp('usb', 'USB1', {}, [['A5', 'CC1', 'CC1'], ['B5', 'CC2', 'CC2'], ['A9', 'VBUS', '+5V'], ['A1', 'GND', 'GND']]),
    mcu: comp('mcu', 'U1', { 'Manufacturer Part': 'CH32V203C8T6' }, [['1', 'VDD', '3V3'], ['2', 'VSS', 'GND'], ['4', 'PB6/SCL', 'SCL'], ['5', 'PB7/SDA', 'SDA']]),
    sensor: comp('sns', 'U2', { 'Manufacturer Part': 'LSM6DS3TR-C' }, [['1', 'VDD', '3V3'], ['2', 'GND', 'GND'], ['3', 'SCL', 'SCL'], ['4', 'SDA', 'SDA']]),
    ldo: comp('ldo', 'U3', { 'Manufacturer Part': 'AP2112K-3.3' }, [['1', 'VIN', '+5V'], ['2', 'GND', 'GND'], ['3', 'EN', '+5V'], ['5', 'VOUT', '3V3']]),
    cin: capacitor('C1', '1uF', '+5V', 'GND'),
    cout: capacitor('C2', '1uF', '3V3', 'GND'),
    cmcu: capacitor('C3', '100nF', '3V3', 'GND'),
    csns: capacitor('C4', '100nF', '3V3', 'GND'),
    cc1: resistor('R1', '5.1k', 'CC1', 'GND'),
    cc2: resistor('R2', '5.1k', 'CC2', 'GND'),
    scl: resistor('R3', '4.7k', 'SCL', '3V3'),
    sda: resistor('R4', '4.7k', 'SDA', '3V3'),
  };
}

export const netlist = components => ({ version: '2.0.0', components, designRule: { netRule: {} } });

const mm = n => Math.round(n * 1e6);
/** The size of the 0.8 mm pads of U2 and C2, which the capacitor distance is measured between. */
const PAD = { widthMm: 0.8, heightMm: 0.8, rotation: 0 };

function outlineGerber(w, h) {
  return ['%FSLAX36Y36*%', '%MOMM*%', '%ADD10C,0.254000*%', 'G01*', 'D10*', 'X0Y0D02*', `X${mm(w)}Y0D01*`, `X${mm(w)}Y${mm(h)}D01*`, `X0Y${mm(h)}D01*`, 'X0Y0D01*', 'M02*', ''].join('\n');
}
/** Tracks of the 50 x 30 mm board, by which net D1's left pad (18, 15) is on. No two nets cross. */
function tracks(leftNet) {
  const common = [
    [[10, 10], [10, 20]], // VBUS: R1.1, C1.1
    [[11.6, 20], [36.5, 20], [36.5, 15]], // GND: C1.2, U1.2
    [[11.6, 10], [35, 10], [35, 15]], // SDA: R1.2, U1.1
    [[10, 15], [15, 15]], // VBUS to the left via
  ];
  return leftNet === 'VBUS'
    ? { top: [...common, [[15, 15], [18, 15]], [[22, 15], [25, 15], [25, 20]]], bottom: [] }
    : { top: [...common, [[18, 15], [18, 20]], [[22, 15], [25, 15]]], bottom: [[[15, 15], [25, 15]]] };
}
/** The tracks of U2 and its decoupling capacitor C2: 3V3 from the pin up to the capacitor, and ground. */
const supplyTracks = c2y => [[[42, 8], [42, c2y]], [[43.6, 8], [43.6, c2y]], [[36.5, 15], [36.5, 5], [43.6, 5], [43.6, 8]]];

function copperGerber(flashes, paths = []) {
  const draws = paths.flatMap(path => path.map(([x, y], i) => `X${mm(x)}Y${mm(y)}D0${i ? 1 : 2}*`));
  return ['%FSLAX36Y36*%', '%MOMM*%', '%ADD10C,0.800000*%', '%ADD11C,0.250000*%', 'D10*', ...flashes.map(([x, y]) => `X${mm(x)}Y${mm(y)}D03*`), 'G01*', 'D11*', ...draws, 'M02*', ''].join('\n');
}
/** The copper layers of a snapshot's board, routed for the nets D1 has now. */
export function copperLayers({ placements, vias }) {
  const left = placements.D1.pads.find(p => p.xMm < 20);
  const { top, bottom } = tracks(left.net);
  const at = points => points.map(p => [p.xMm, p.yMm]);
  const c2y = placements.C2.pads[0].yMm;
  return {
    'Gerber_TopLayer.GTL': copperGerber(at(Object.values(placements).flatMap(p => p.pads)), [...top, ...supplyTracks(c2y)]),
    'Gerber_BottomLayer.GBL': copperGerber(at(vias), bottom),
  };
}
function drillFile(vias) {
  return ['M48', 'METRIC,TZ,000.000', 'T01C0.300', '%', 'G90', 'T01', ...vias.map(v => `X${Math.round(v.xMm * 1000)}Y${Math.round(v.yMm * 1000)}`), 'M30', ''].join('\n');
}
const utf16Tsv = rows => Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(`${rows.map(r => r.join('\t')).join('\n')}\n`, 'utf16le')]);

/**
 * 50 x 30 mm two-layer board with R1, C1, a polarized TVS D1 (pad 1 cathode on VBUS, pad 2 anode on GND), U1, and a
 * microcontroller U2 (PIC32MX170F256B, only its supply pins) with its decoupling capacitor C2 3 mm away.
 * Options inject manufacturing-side faults: `d1CplRot` (placement angle in the pick-and-place file),
 * `d1SwappedNets` (cathode/anode nets exchanged), `d1Footprint` (BOM footprint of D1), `d1Rot` (legal rotation of pads and CPL together),
 * `c2FarMm` (C2 that many mm above U2's VDD pin instead of 3).
 */
export function manufacturing({ d1Rot = 0, d1CplRot = d1Rot, d1SwappedNets = false, d1Footprint = 'SMB', c2FarMm = 3 } = {}) {
  const rad = (d1Rot * Math.PI) / 180;
  const rot = (dx, dy) => ({ xMm: Number((20 + dx * Math.cos(rad) - dy * Math.sin(rad)).toFixed(4)), yMm: Number((15 + dx * Math.sin(rad) + dy * Math.cos(rad)).toFixed(4)) });
  const pad1 = rot(-2, 0);
  const pad2 = rot(2, 0);
  const c2y = 8 + c2FarMm;
  const top = [[10, 10], [11.6, 10], [10, 20], [11.6, 20], [pad1.xMm, pad1.yMm], [pad2.xMm, pad2.yMm], [35, 15], [36.5, 15], [42, 8], [43.6, 8], [42, c2y], [43.6, c2y]];
  const bottom = [[15, 15], [25, 15]];
  const vias = [{ xMm: 15, yMm: 15, holeMm: 0.3 }, { xMm: 25, yMm: 15, holeMm: 0.3 }];
  const files = {
    'Gerber_TopSolderMaskLayer.GTS': copperGerber(top),
    'Gerber_BottomSolderMaskLayer.GBS': copperGerber(bottom),
    'Gerber_BoardOutlineLayer.GKO': outlineGerber(50, 30),
    'Drill_PTH_Through_Via.DRL': drillFile(vias),
    'bom.csv': utf16Tsv([
      ['Designator', 'Quantity', 'Supplier Part', 'Footprint'],
      ['R1', '1', 'C25804', 'R0603'],
      ['C1', '1', 'C14663', 'C0603'],
      ['D1', '1', 'C83333', d1Footprint],
      ['U1', '1', 'C2909890', 'DFN-4'],
      ['U2', '1', 'C000002', 'SOIC-28'],
      ['C2', '1', 'C14663', 'C0603'],
    ]),
    'positions.csv': utf16Tsv([
      ['Designator', 'Ref X', 'Ref Y', 'Layer', 'Rotation'],
      ['R1', '10.80mm', '10.00mm', 'T', '0'],
      ['C1', '10.80mm', '20.00mm', 'T', '0'],
      ['D1', '20.00mm', '15.00mm', 'T', String(d1CplRot)],
      ['U1', '35.75mm', '15.00mm', 'T', '0'],
      ['U2', '42.80mm', '8.00mm', 'T', '0'],
      ['C2', '42.80mm', `${c2y.toFixed(2)}mm`, 'T', '0'],
    ]),
  };
  const n1 = d1SwappedNets ? 'GND' : 'VBUS';
  const n2 = d1SwappedNets ? 'VBUS' : 'GND';
  const snapshot = {
    coordUnit: 'mm',
    layerCount: 2,
    boardOutline: { widthMm: 50, heightMm: 30 },
    vias,
    parts: {
      R1: { supplier_part: 'C25804', footprint: 'R0603' },
      C1: { supplier_part: 'C14663', footprint: 'C0603' },
      D1: { supplier_part: 'C83333', footprint: 'SMB' },
      U1: { supplier_part: 'C2909890', footprint: 'DFN-4' },
      U2: { supplier_part: 'C000002', footprint: 'SOIC-28', subPart: 'PIC32MX170F256B.1', pins: [{ pinNumber: '13', pinName: 'VDD' }, { pinNumber: '8', pinName: 'VSS' }] },
      C2: { supplier_part: 'C14663', footprint: 'C0603' },
    },
    placements: {
      R1: { xMm: 10.8, yMm: 10, layer: 1, rotation: 0, footprint: 'R0603', pads: [{ padNumber: '1', xMm: 10, yMm: 10, net: 'VBUS' }, { padNumber: '2', xMm: 11.6, yMm: 10, net: 'SDA' }] },
      C1: { xMm: 10.8, yMm: 20, layer: 1, rotation: 0, footprint: 'C0603', pads: [{ padNumber: '1', xMm: 10, yMm: 20, net: 'VBUS' }, { padNumber: '2', xMm: 11.6, yMm: 20, net: 'GND' }] },
      D1: { xMm: 20, yMm: 15, layer: 1, rotation: d1Rot, footprint: 'SMB', pads: [{ padNumber: '1', xMm: pad1.xMm, yMm: pad1.yMm, net: n1 }, { padNumber: '2', xMm: pad2.xMm, yMm: pad2.yMm, net: n2 }] },
      U1: { xMm: 35.75, yMm: 15, layer: 1, rotation: 0, footprint: 'DFN-4', pads: [{ padNumber: '1', xMm: 35, yMm: 15, net: 'SDA' }, { padNumber: '2', xMm: 36.5, yMm: 15, net: 'GND' }] },
      U2: { xMm: 42.8, yMm: 8, layer: 1, rotation: 0, lcscZeroOffsetDeg: 0, footprint: 'SOIC-28', pads: [{ padNumber: '13', xMm: 42, yMm: 8, net: '3V3', ...PAD }, { padNumber: '8', xMm: 43.6, yMm: 8, net: 'GND', ...PAD }] },
      C2: { xMm: 42.8, yMm: c2y, layer: 1, rotation: 0, footprint: 'C0603', pads: [{ padNumber: '1', xMm: 42, yMm: c2y, net: '3V3', ...PAD }, { padNumber: '2', xMm: 43.6, yMm: c2y, net: 'GND', ...PAD }] },
    },
    nets: {
      VBUS: ['R1.1', 'C1.1', d1SwappedNets ? 'D1.2' : 'D1.1'],
      GND: ['C1.2', 'U1.2', d1SwappedNets ? 'D1.1' : 'D1.2', 'C2.2', 'U2.8'],
      '3V3': ['U2.13', 'C2.1'],
      SDA: ['R1.2', 'U1.1'],
    },
  };
  return { files: { ...copperLayers(snapshot), ...files }, snapshot };
}
