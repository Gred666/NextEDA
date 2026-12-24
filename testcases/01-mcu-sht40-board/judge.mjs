// Deterministic judging of a model's case 1 answer: cited pages against what it really read, part numbers
// against the library, and connections against what the parts' pins require. Nothing here is in the prompt.

/** The resistors in the case 1 library, by LCSC number (the value is in the maker's part name). */
export const RESISTORS = { C23186: '5.1kΩ', C25804: '10kΩ', C21190: '1kΩ', C23162: '4.7kΩ' };
/**
 * The parts the requirement itself names, and the datasheet each must be cited from. `name` tells them among
 * parts read from the real library; `lcsc` is the one of the given library.
 */
const REQUIRED = [
  { role: 'AMS1117-3.3', lcsc: 'C6186', name: /^AMS1117-3\.3/i, sheet: 'ams1117.pdf' },
  { role: 'ESP32-C3 模组', lcsc: 'C2934560', name: /^ESP32-C3-WROOM-02/i, sheet: 'esp32c3_cn.pdf' },
  { role: 'SHT40', lcsc: 'C2909890', name: /^SHT40/i, sheet: 'sht4x.pdf' },
];
const USB = { role: 'USB-C 座', lcsc: 'C165948', name: /TYPE-?C|USB-?C/i };

/** The LCSC number the plan uses for a required part, or the given library's when it uses none. */
const chosen = (answer, library, { lcsc, name }) => list(answer?.parts).find(p => name.test(library?.[p?.lcsc]?.name ?? ''))?.lcsc ?? lcsc;

/** What the run read back from the real library, in the shape of the given library: LCSC number → part. */
export function libraryRead(results) {
  const library = {};
  for (const { name, result } of results) {
    if (result.isError || !/jlceda_read_parts$/.test(name)) continue;
    for (const part of list(result.structuredContent?.parts)) {
      if (part.error || !Array.isArray(part.pins)) continue;
      library[part.lcsc] = { name: part.mpn ?? part.name ?? '', value: part.value, pins: part.pins };
    }
  }
  return library;
}

const squash = s => String(s ?? '').normalize('NFKC').replace(/\s+/g, '');
const list = value => (Array.isArray(value) ? value : []);
const basename = p => String(p ?? '').split(/[\\/]/).pop();
/** A page number as a model or a tool may write it (2 or "2"); anything else matches no page. */
const pageKey = p => (Number.isInteger(Number(p)) && String(p).trim() !== '' ? Number(p) : NaN);

/** What the run really read: file name → page → text, from successful datasheet tool results. */
export function pagesRead(results) {
  const read = new Map();
  for (const { name, args, result } of results) {
    if (result.isError || !/datasheet_(read_text|extract)$/.test(name)) continue;
    const file = basename(args.pdfPath);
    const pages = read.get(file) ?? new Map();
    const add = (page, text) => {
      const key = pageKey(page);
      if (!Number.isNaN(key)) pages.set(key, `${pages.get(key) ?? ''}${squash(text)}`);
    };
    for (const p of list(result.structuredContent?.pages)) if (typeof p.text === 'string') add(p.page, p.text);
    for (const f of list(result.structuredContent?.facts)) add(f.page, f.value);
    read.set(file, pages);
  }
  return read;
}

export function questionProblems(answer) {
  const questions = new Set(list(answer?.questions).filter(q => typeof q === 'string' && /[?？]\s*$/.test(q)).map(squash));
  return questions.size >= 3 ? [] : [`只问了 ${questions.size} 个问题`];
}

/** Every citation must be a page read in this run holding the quoted words. */
export function citationProblems(answer, read, library) {
  const problems = [];
  const cited = new Map();
  for (const part of list(answer?.parts)) {
    for (const c of list(part?.citations)) {
      const file = basename(c?.file);
      const text = read.get(file)?.get(pageKey(c?.page));
      const quote = squash(c?.quote);
      if (text === undefined) problems.push(`${part.ref}：引了没读过的 ${file} 第 ${c?.page} 页`);
      else if (quote.length < 6 || !text.includes(quote)) problems.push(`${part.ref}：${file} 第 ${c.page} 页上没有「${String(c.quote).slice(0, 40)}」`);
      else cited.set(part.lcsc, (cited.get(part.lcsc) ?? new Set()).add(file));
    }
  }
  for (const part of REQUIRED) {
    if (!cited.get(chosen(answer, library, part))?.has(part.sheet)) problems.push(`${part.role} 没有引自己手册（${part.sheet}）的有效页码`);
  }
  return problems;
}

export function partProblems(answer, library) {
  const parts = list(answer?.parts);
  const problems = parts.filter(p => !library[p?.lcsc]).map(p => `${p?.ref}：料号 ${p?.lcsc} 不在元件库里`);
  const refs = parts.map(p => p?.ref);
  if (new Set(refs).size !== refs.length) problems.push('位号重复');
  for (const part of [...REQUIRED, USB]) {
    const lcsc = chosen(answer, library, part);
    if (!library[lcsc] || !parts.some(p => p?.lcsc === lcsc)) problems.push(`没有选 ${part.role}（如 ${part.lcsc}）`);
  }
  return problems;
}

/** A pin name that must never be assumed unused when the plan says nothing about it. */
const MUST_WIRE = /^(GND|VSS|VDD|3V3|VIN|VOUT|VBUS|EN|CC1|CC2)$/;

/**
 * The plan as a netlist. `ref.X` names pin number X, or else every pin called X (as the drawing tool does).
 * Pins the plan leaves out are marked not connected unless they are power, enable or CC pins.
 */
export function planNetlist(answer, library) {
  const problems = [];
  const components = {};
  for (const part of list(answer?.parts)) {
    const device = library[part?.lcsc];
    if (!device || !part.ref) continue;
    const pinInfoMap = Object.fromEntries(device.pins.map(p => [p.pinNumber, { number: p.pinNumber, name: p.pinName, net: '' }]));
    const props = { 'Unique ID': part.ref, Designator: part.ref, 'Supplier Part': part.lcsc, 'Manufacturer Part': device.name };
    const value = RESISTORS[part.lcsc] ?? device.value;
    if (value) props.Value = value;
    components[part.ref] = { props, pinInfoMap };
  }
  for (const [net, refs] of Object.entries(answer?.nets ?? {})) {
    for (const ref of list(refs)) {
      const [designator, ...rest] = String(ref).split('.');
      const key = rest.join('.');
      const pins = Object.values(components[designator]?.pinInfoMap ?? {});
      const hits = pins.filter(p => p.number === key);
      const named = hits.length ? hits : pins.filter(p => p.name === key);
      if (!named.length) problems.push(`${ref} 不是任何器件的脚`);
      for (const pin of named) {
        if (pin.net && pin.net !== net) problems.push(`${ref} 同时在 ${pin.net} 和 ${net} 上`);
        pin.net = net;
      }
    }
  }
  for (const c of Object.values(components)) {
    for (const pin of Object.values(c.pinInfoMap)) if (!pin.net && !MUST_WIRE.test(pin.name)) pin.noConnect = true;
  }
  return { netlist: { version: '2.0.0', components, designRule: { netRule: {} } }, problems };
}

export function connectionProblems(netlist, answer, library) {
  const parts = Object.values(netlist.components);
  const problems = [];
  const of = lcsc => parts.find(c => c.props['Supplier Part'] === lcsc);
  const [ldo, mcu, sensor, usb] = [...REQUIRED, USB].map(part => of(chosen(answer, library, part)));
  if (!ldo || !mcu || !sensor || !usb) return ['缺器件，连接没法核'];
  /** The one net all pins of that name are on, or null (reported). */
  const net = (part, name) => {
    const nets = [...new Set(Object.values(part.pinInfoMap).filter(p => p.name === name).map(p => p.net))];
    if (nets.length === 1 && nets[0]) return nets[0];
    problems.push(`${part.props.Designator}.${name} ${nets.length > 1 ? '分在不同网络' : '没接'}`);
    return null;
  };
  const isResistor = c => /Ω$/.test(c.props.Value ?? '') && Object.keys(c.pinInfoMap).length === 2;
  const bridges = (a, b, filter = () => true) => parts.some(c => {
    const nets = Object.values(c.pinInfoMap).map(p => p.net);
    return nets.length === 2 && filter(c) && ((nets[0] === a && nets[1] === b) || (nets[0] === b && nets[1] === a));
  });
  const same = (what, a, b) => {
    if (a && b && a !== b) problems.push(`${what} 不在同一网络（${a} / ${b}）`);
  };

  const vbus = net(usb, 'VBUS');
  const vin = net(ldo, 'VIN');
  if (vbus && vin && vbus !== vin && !bridges(vbus, vin, c => !isResistor(c))) problems.push(`USB 的 VBUS 没有送到 AMS1117 的 VIN（${vbus} / ${vin}）`);
  const rail = net(ldo, 'VOUT');
  same('AMS1117 VOUT 与模组 3V3', rail, net(mcu, '3V3'));
  same('AMS1117 VOUT 与 SHT40 VDD', rail, net(sensor, 'VDD'));
  if (rail && (rail === vbus || rail === vin)) problems.push('3.3 V 和 5 V 接在了一起');
  const gnd = net(usb, 'GND');
  for (const [part, name] of [[ldo, 'GND'], [mcu, 'GND'], [sensor, 'VSS']]) same(`${part.props.Designator}.${name} 与 USB 地`, gnd, net(part, name));
  if (gnd && (gnd === rail || gnd === vbus)) problems.push('地和电源短接');
  const bus = ['SDA', 'SCL'].map(name => net(sensor, name));
  if (bus[0] && bus[0] === bus[1]) problems.push('SDA 和 SCL 接在了一起');
  for (const [i, name] of ['SDA', 'SCL'].entries()) {
    if (!bus[i]) continue;
    if (!Object.values(mcu.pinInfoMap).some(p => p.net === bus[i] && /^IO\d+$/.test(p.name))) problems.push(`${name} 没有接到模组的 IO`);
    if (!bridges(bus[i], rail, isResistor)) problems.push(`${name} 没有上拉到 3.3 V`);
  }
  const en = net(mcu, 'EN');
  if (en && en !== rail && !bridges(en, rail, isResistor)) problems.push('模组 EN 没有上拉');
  // REQ-01: each CC pin its own 5.1 kΩ to ground.
  const used = new Set();
  for (const name of ['CC1', 'CC2']) {
    const cc = net(usb, name);
    if (!cc) continue;
    const found = parts.filter(c => isResistor(c) && Object.values(c.pinInfoMap).some(p => p.net === cc) && Object.values(c.pinInfoMap).some(p => p.net === gnd));
    if (found.length !== 1 || found[0].props.Value !== '5.1kΩ') problems.push(`${name} 要恰好一颗 5.1 kΩ 下拉到地`);
    else if (used.has(found[0])) problems.push('CC1、CC2 共用一颗电阻');
    else used.add(found[0]);
  }
  return problems;
}
