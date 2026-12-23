// The case 1 board the checks read.
//   drawnNetlist() - the schematic the drawing tool made on the real JLCEDA client: connections and LCSC
//                    numbers from schematic.json (whose netlist the live test reads back from the page),
//                    device names and pins from the captured library data the drawing tool is tested
//                    with, resistor and capacitor values from fixtures/drawn-values.json. It is not an
//                    exported .enet: it has no footprints.
//   loadExport()   - a real export (NEXTEDA_CASE1_EXPORT), which replaces it; one is kept in fixtures/export.
import fs from 'node:fs';
import path from 'node:path';

/**
 * A JLCEDA `.enet` object of the drawn schematic. Throws when the sources disagree: a part the library
 * data lacks, a pin on two nets or on none without a no-connect mark, a mark on a connected pin, or a
 * net or mark naming a pin no part has.
 */
export function drawnNetlist(schematic, library, values) {
  const netOf = new Map();
  for (const [net, pins] of Object.entries(schematic.netlist)) {
    for (const ref of pins) {
      if (netOf.has(ref)) throw new Error(`${ref} is on two nets`);
      netOf.set(ref, net);
    }
  }
  const marks = new Set(schematic.request.noConnect);
  const usedMarks = new Set();
  const used = new Set();
  const components = {};
  for (const { designator, lcsc } of schematic.request.parts) {
    const device = library[lcsc];
    if (!device) throw new Error(`no library data for ${designator} (${lcsc})`);
    const pinInfoMap = {};
    for (const { pinNumber: number, pinName: name } of device.pins) {
      const ref = `${designator}.${number}`;
      const net = netOf.get(ref) ?? '';
      // A mark names a pin by number or by name (`D1.NC` covers every pin called NC).
      const hits = [ref, `${designator}.${name}`].filter(m => marks.has(m));
      hits.forEach(m => usedMarks.add(m));
      const noConnect = hits.length > 0;
      if (noConnect === Boolean(net)) throw new Error(noConnect ? `${ref} is marked not connected but is on ${net}` : `${ref} is on no net`);
      used.add(ref);
      pinInfoMap[number] = { number, name, net, ...(noConnect ? { noConnect } : {}) };
    }
    const props = { 'Unique ID': designator, Designator: designator, 'Supplier Part': lcsc, 'Manufacturer Part': device.name };
    if (values[lcsc]) props.Value = values[lcsc];
    components[designator] = { props, pinInfoMap };
  }
  const unknown = [...netOf.keys()].filter(ref => !used.has(ref));
  if (unknown.length) throw new Error(`net pins no part has: ${unknown.join()}`);
  const loose = [...marks].filter(m => !usedMarks.has(m));
  if (loose.length) throw new Error(`no-connect marks no pin has: ${loose.join()}`);
  return { version: '2.0.0', components, designRule: { netRule: {} } };
}

/**
 * Problems with the USB-C CC resistors (REQ-01): each CC pin needs its own 5.1 kΩ resistor to GND.
 * The review rule R048 only asks for some resistor on the net, so this states the requirement itself.
 */
export function ccResistorProblems(netlist) {
  const parts = Object.values(netlist.components);
  const pins = c => Object.values(c.pinInfoMap);
  const problems = [];
  const taken = new Set();
  for (const usb of parts.filter(c => pins(c).some(p => p.name === 'CC1'))) {
    for (const name of ['CC1', 'CC2']) {
      const at = `${usb.props.Designator}.${name}`;
      const net = pins(usb).find(p => p.name === name)?.net;
      const found = parts.filter(c => /^R\d/.test(c.props.Designator) && net && pins(c).some(p => p.net === net) && pins(c).some(p => p.net === 'GND'));
      if (found.length !== 1) problems.push(`${at}：到 GND 的电阻有 ${found.length} 颗`);
      else if (!/^5\.1\s*k(Ω|ohm)?$/i.test(found[0].props.Value ?? '')) problems.push(`${at}：${found[0].props.Designator} 阻值是 ${found[0].props.Value ?? '空'}，应为 5.1kΩ`);
      else if (taken.has(found[0].props.Designator)) problems.push(`${at}：和另一个 CC 脚共用 ${found[0].props.Designator}`);
      else taken.add(found[0].props.Designator);
    }
  }
  if (!problems.length && !taken.size) problems.push('没找到带 CC1 引脚的连接器');
  return problems;
}

const FILES = { 顶层铜: /\.GTL$/, 底层铜: /\.GBL$/, 板框: /\.GKO$/, 钻孔: /\.DRL$/, BOM: /^bom\.csv$/, 贴片坐标: /^positions\.csv$/ };

/**
 * What keeps an exported board from being the drawn schematic: a pin or pad on another net than
 * schematic.json says, in the netlist or on the board, or a manufacturing file that is not there.
 */
export function exportProblems({ netlist, manufacturing }, schematic) {
  const wanted = new Map(Object.entries(schematic.netlist).flatMap(([net, pins]) => pins.map(pin => [pin, net])));
  const pins = Object.values(netlist.components).flatMap(c => Object.values(c.pinInfoMap).map(p => [`${c.props.Designator}.${p.number}`, p.net || '']));
  const pads = Object.entries(manufacturing.snapshot.placements).flatMap(([ref, part]) => part.pads.map(p => [`${ref}.${p.padNumber}`, p.net || '']));
  const differ = (where, found) => {
    const seen = new Set(found.map(([pin]) => pin));
    const wrong = found.filter(([pin, net]) => net !== (wanted.get(pin) ?? '')).map(([pin, net]) => `${where} ${pin} 在 ${net || '（没接）'}，原理图是 ${wanted.get(pin) ?? '（没接）'}`);
    return [...new Set(wrong), ...[...wanted.keys()].filter(pin => !seen.has(pin)).map(pin => `${where}没有 ${pin}`)];
  };
  const names = Object.keys(manufacturing.files);
  const missing = Object.entries(FILES).filter(([, file]) => !names.some(name => file.test(name)));
  return [...differ('网表', pins), ...differ('板上', pads), ...missing.map(([what]) => `缺${what}文件`)];
}

/**
 * A real export laid out as `<dir>/board.enet` and, once there is a board,
 * `<dir>/mfg/{<gerber files>, bom.csv, positions.csv, snapshot.json}` and `<dir>/pcb-geometry.json`.
 * Null when `dir` is not set; `manufacturing` is null without an `mfg` folder, `geometry` without its file.
 */
export function loadExport(dir) {
  if (!dir) return null;
  const read = rel => fs.readFileSync(path.join(dir, rel));
  const mfgDir = path.join(dir, 'mfg');
  let manufacturing = null;
  if (fs.existsSync(mfgDir)) {
    const files = {};
    for (const name of fs.readdirSync(mfgDir)) if (name !== 'snapshot.json') files[name] = read(path.join('mfg', name));
    manufacturing = { files, snapshot: JSON.parse(read('mfg/snapshot.json').toString('utf8')) };
  }
  const geometry = fs.existsSync(path.join(dir, 'pcb-geometry.json')) ? JSON.parse(read('pcb-geometry.json').toString('utf8')) : null;
  return { netlist: JSON.parse(read('board.enet').toString('utf8')), manufacturing, geometry };
}
