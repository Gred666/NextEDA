// The case 1 design as a synthetic stand-in until the EDA lane exports the real one:
//   netlist()       JLCEDA .enet object: USB-C in, TPD/TVS, AMS1117-3.3, ESP32-C3 module, SHT40 on I2C
//   manufacturing() 50 x 30 mm two-layer pack (Gerber, drill, BOM, CPL) and the board snapshot
// loadExport() reads a real export instead when NEXTEDA_CASE1_EXPORT points at one (see README).
import fs from 'node:fs';
import path from 'node:path';

const comp = (uid, designator, props, pins) => ({
  props: { 'Unique ID': uid, Designator: designator, Footprint: `FP-${designator}`, ...props },
  pinInfoMap: Object.fromEntries(pins.map(([number, name, net]) => [number, { number, name, net }])),
});
const two = (d, value, a, b) => comp(d, d, { Value: value }, [['1', '1', a], ['2', '2', b]]);

export function netlist() {
  const components = {
    usb: comp('usb', 'USB1', {}, [['A5', 'CC1', 'CC1'], ['B5', 'CC2', 'CC2'], ['A9', 'VBUS', 'VBUS'], ['A1', 'GND', 'GND']]),
    tvs: comp('tvs', 'D1', { 'Manufacturer Part': 'SMBJ5.0A' }, [['1', 'K', 'VBUS'], ['2', 'A', 'GND']]),
    ldo: comp('ldo', 'U2', { 'Manufacturer Part': 'AMS1117-3.3', 'Supplier Part': 'C6186' }, [['1', 'GND', 'GND'], ['2', 'VOUT', '3V3'], ['3', 'VIN', 'VBUS']]),
    mcu: comp('mcu', 'U1', { 'Manufacturer Part': 'ESP32-C3-WROOM-02-N4', 'Supplier Part': 'C2934560' }, [['1', 'GND', 'GND'], ['2', '3V3', '3V3'], ['3', 'EN', 'EN'], ['4', 'IO8', 'IO8'], ['5', 'IO9', 'IO9'], ['6', 'IO4', 'SCL'], ['7', 'IO5', 'SDA']]),
    sns: comp('sns', 'U3', { 'Manufacturer Part': 'SHT40-AD1B-R2', 'Supplier Part': 'C2909890' }, [['1', 'SDA', 'SDA'], ['2', 'VSS', 'GND'], ['3', 'SCL', 'SCL'], ['4', 'VDD', '3V3']]),
    cc1: two('R1', '5.1k', 'CC1', 'GND'),
    cc2: two('R2', '5.1k', 'CC2', 'GND'),
    scl: two('R3', '4.7k', 'SCL', '3V3'),
    sda: two('R4', '4.7k', 'SDA', '3V3'),
    en: two('R5', '10k', 'EN', '3V3'),
    boot: two('R6', '10k', 'IO9', '3V3'),
    io8: two('R7', '10k', 'IO8', '3V3'),
    cin: two('C1', '10uF', 'VBUS', 'GND'),
    cout: two('C2', '22uF', '3V3', 'GND'),
    cmcu: two('C3', '100nF', '3V3', 'GND'),
    csns: two('C4', '100nF', '3V3', 'GND'),
    cen: two('C5', '1uF', 'EN', 'GND'),
  };
  return { version: '2.0.0', components, designRule: { netRule: {} } };
}

const mm = n => Math.round(n * 1e6);
const outline = (w, h) => ['%FSLAX36Y36*%', '%MOMM*%', '%ADD10C,0.254000*%', 'G01*', 'D10*', 'X0Y0D02*', `X${mm(w)}Y0D01*`, `X${mm(w)}Y${mm(h)}D01*`, `X0Y${mm(h)}D01*`, 'X0Y0D01*', 'M02*', ''].join('\n');
const copper = flashes => ['%FSLAX36Y36*%', '%MOMM*%', '%ADD10C,0.800000*%', 'D10*', ...flashes.map(([x, y]) => `X${mm(x)}Y${mm(y)}D03*`), 'M02*', ''].join('\n');
const drill = vias => ['M48', 'METRIC,TZ,000.000', 'T01C0.300', '%', 'G90', 'T01', ...vias.map(v => `X${Math.round(v.xMm * 1000)}Y${Math.round(v.yMm * 1000)}`), 'M30', ''].join('\n');
const tsv = rows => Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(`${rows.map(r => r.join('\t')).join('\n')}\n`, 'utf16le')]);

export function manufacturing() {
  const top = [[10, 10], [11.6, 10], [10, 20], [11.6, 20], [18, 15], [22, 15], [35, 15], [36.5, 15]];
  const bottom = [[15, 15], [25, 15]];
  const vias = [{ xMm: 15, yMm: 15, holeMm: 0.3 }, { xMm: 25, yMm: 15, holeMm: 0.3 }];
  const files = {
    'Gerber_TopLayer.GTL': copper(top),
    'Gerber_BottomLayer.GBL': copper(bottom),
    'Gerber_TopSolderMaskLayer.GTS': copper(top),
    'Gerber_BottomSolderMaskLayer.GBS': copper(bottom),
    'Gerber_BoardOutlineLayer.GKO': outline(50, 30),
    'Drill_PTH_Through_Via.DRL': drill(vias),
    'bom.csv': tsv([['Designator', 'Quantity', 'Supplier Part', 'Footprint'], ['R1', '1', 'C25804', 'R0603'], ['C1', '1', 'C14663', 'C0603'], ['D1', '1', 'C83333', 'SMB'], ['U3', '1', 'C2909890', 'DFN-4']]),
    'positions.csv': tsv([['Designator', 'Ref X', 'Ref Y', 'Layer', 'Rotation'], ['R1', '10.80mm', '10.00mm', 'T', '0'], ['C1', '10.80mm', '20.00mm', 'T', '0'], ['D1', '20.00mm', '15.00mm', 'T', '0'], ['U3', '35.75mm', '15.00mm', 'T', '0']]),
  };
  const snapshot = {
    coordUnit: 'mm',
    layerCount: 2,
    boardOutline: { widthMm: 50, heightMm: 30 },
    vias,
    parts: { R1: { supplier_part: 'C25804', footprint: 'R0603' }, C1: { supplier_part: 'C14663', footprint: 'C0603' }, D1: { supplier_part: 'C83333', footprint: 'SMB' }, U3: { supplier_part: 'C2909890', footprint: 'DFN-4' } },
    placements: {
      R1: { xMm: 10.8, yMm: 10, layer: 1, rotation: 0, footprint: 'R0603', pads: [{ padNumber: '1', xMm: 10, yMm: 10, net: '3V3' }, { padNumber: '2', xMm: 11.6, yMm: 10, net: 'SDA' }] },
      C1: { xMm: 10.8, yMm: 20, layer: 1, rotation: 0, footprint: 'C0603', pads: [{ padNumber: '1', xMm: 10, yMm: 20, net: 'VBUS' }, { padNumber: '2', xMm: 11.6, yMm: 20, net: 'GND' }] },
      D1: { xMm: 20, yMm: 15, layer: 1, rotation: 0, footprint: 'SMB', pads: [{ padNumber: '1', xMm: 18, yMm: 15, net: 'VBUS' }, { padNumber: '2', xMm: 22, yMm: 15, net: 'GND' }] },
      U3: { xMm: 35.75, yMm: 15, layer: 1, rotation: 0, footprint: 'DFN-4', pads: [{ padNumber: '1', xMm: 35, yMm: 15, net: 'SDA' }, { padNumber: '2', xMm: 36.5, yMm: 15, net: 'GND' }] },
    },
    nets: { '3V3': ['R1.1'], VBUS: ['C1.1', 'D1.1'], GND: ['C1.2', 'D1.2', 'U3.2'], SDA: ['R1.2', 'U3.1'] },
  };
  return { files, snapshot };
}

/**
 * A real export laid out as `<dir>/board.enet` and `<dir>/mfg/{<gerber files>, bom.csv, positions.csv, snapshot.json}`.
 * Returns the same shapes as the synthetic builders, or null when `dir` is not set.
 */
export function loadExport(dir) {
  if (!dir) return null;
  const read = rel => fs.readFileSync(path.join(dir, rel));
  const mfgDir = path.join(dir, 'mfg');
  const files = {};
  for (const name of fs.readdirSync(mfgDir)) if (name !== 'snapshot.json') files[name] = read(path.join('mfg', name));
  return {
    netlist: JSON.parse(read('board.enet').toString('utf8')),
    manufacturing: { files, snapshot: JSON.parse(read('mfg/snapshot.json').toString('utf8')) },
  };
}
