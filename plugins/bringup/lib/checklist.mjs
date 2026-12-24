// The first power-up checklist of a board, from its netlist and from numbers that say where they
// come from. What neither gives stays 待定; nothing here is a default.
export class InputError extends Error {}

/** Constants a formula may use without quoting them: unit and percent conversions. */
const CONVERSIONS = new Set([10, 100, 1000]);
const SEMICONDUCTOR = /^(D|LED)\d/;

const need = (ok, message) => {
  if (!ok) throw new InputError(message);
};

/** `+ - * / ( )` over decimals; anything else is refused. */
export function evaluate(formula) {
  const tokens = formula.match(/\d+(?:\.\d+)?|[-+*/()]|\S/g) ?? [];
  let at = 0;
  const primary = () => {
    const t = tokens[at++];
    if (t === '-') return -primary();
    if (t === '(') {
      const v = sum();
      need(tokens[at++] === ')', `formula ${formula}: missing )`);
      return v;
    }
    need(/^\d/.test(t ?? ''), `formula ${formula}: cannot read ${t ?? 'the end'}`);
    return Number(t);
  };
  const product = () => {
    let v = primary();
    while (tokens[at] === '*' || tokens[at] === '/') v = tokens[at++] === '*' ? v * primary() : v / primary();
    return v;
  };
  const sum = () => {
    let v = product();
    while (tokens[at] === '+' || tokens[at] === '-') v = tokens[at++] === '+' ? v + product() : v - product();
    return v;
  };
  const value = sum();
  need(at === tokens.length && Number.isFinite(value), `formula ${formula}: not a number`);
  return Number(value.toPrecision(12));
}

const numbersIn = text => (text.replace(/(\d),(?=\d{3})/g, '$1').match(/\d+(?:\.\d+)?/g) ?? []).map(Number);

/**
 * A number with its sources. Every constant must be written in one of the quotes, so a number
 * cannot be attributed to a page that does not say it. The quotes themselves are not checked
 * against the PDF here.
 */
export function sourced(entry, what) {
  if (entry === undefined || entry === null) return null;
  const sources = entry.sources;
  need(Array.isArray(sources) && sources.length, `${what}: no sources; leave it out if it cannot be sourced`);
  for (const s of sources) {
    need(/^[0-9a-f]{64}$/.test(s?.datasheet ?? ''), `${what}: datasheet must be the PDF's sha256`);
    need(Number.isInteger(s.page) && s.page >= 1, `${what}: page must be a page number`);
    need(typeof s.quote === 'string' && s.quote.trim(), `${what}: quote the words on that page`);
  }
  const quoted = new Set(sources.flatMap(s => numbersIn(s.quote)));
  let value = entry.value;
  if (entry.formula !== undefined) {
    const result = evaluate(String(entry.formula));
    need(value === undefined || Math.abs(value - result) < 1e-9, `${what}: value ${value} is not ${entry.formula} = ${result}`);
    const loose = numbersIn(String(entry.formula)).filter(n => !quoted.has(n) && !CONVERSIONS.has(n));
    need(!loose.length, `${what}: ${loose.join(', ')} is in no quote`);
    value = result;
  } else {
    need(Number.isFinite(value), `${what}: value must be a number`);
    need(quoted.has(Math.abs(value)), `${what}: ${value} is in no quote`);
  }
  return { value, ...(entry.formula === undefined ? {} : { formula: String(entry.formula) }), sources };
}

/** `5.1kΩ`, `4k7`, `10K`, `470R`, `2.2M` in ohms; null when the value says something else. */
export function ohms(text) {
  const m = /^\s*(\d+(?:\.\d+)?)\s*([RrkKM]?)(\d*)\s*(?:Ω|[Oo]hms?)?\s*$/.exec(text ?? '');
  if (!m || (m[3] && (!m[2] || m[1].includes('.')))) return null;
  const scale = { '': 1, r: 1, R: 1, k: 1000, K: 1000, M: 1e6 }[m[2]];
  return Number(m[3] ? `${m[1]}.${m[3]}` : m[1]) * scale;
}

const natural = (a, b) => a.localeCompare(b, 'en', { numeric: true });

/** Parts and nets of a JLCEDA `.enet`. */
export function readNetlist(enet) {
  need(enet?.components && typeof enet.components === 'object', 'the netlist has no components; give a JLCEDA .enet');
  const parts = new Map();
  const nets = new Map();
  for (const component of Object.values(enet.components)) {
    const ref = component.props?.Designator;
    if (!ref) continue;
    const pins = Object.values(component.pinInfoMap ?? {});
    parts.set(ref, { ref, value: component.props.Value ?? '', nets: new Set(pins.map(p => p.net).filter(Boolean)) });
    for (const pin of pins) {
      if (!pin.net) continue;
      if (!nets.has(pin.net)) nets.set(pin.net, []);
      nets.get(pin.net).push(`${ref}.${pin.number}`);
    }
  }
  for (const pins of nets.values()) pins.sort(natural);
  return { parts, nets };
}

const partOf = pin => pin.slice(0, pin.lastIndexOf('.'));

/** Where to put the probe: a pad of the first kind of part on the net that `prefer` lists. */
function probe(pins, prefer) {
  for (const kind of prefer) {
    const found = pins.find(pin => kind.test(partOf(pin)));
    if (found) return found;
  }
  return pins[0];
}

export function buildChecklist(enet, facts = {}) {
  const { parts, nets } = readNetlist(enet);
  const ground = facts.ground ?? 'GND';
  need(nets.has(ground), `the netlist has no net ${ground}; name the ground net in facts.ground`);
  const rails = (facts.rails ?? []).map(rail => {
    need(nets.has(rail.net), `facts.rails: the netlist has no net ${rail.net}`);
    const min = sourced(rail.min, `${rail.net} min`);
    const max = sourced(rail.max, `${rail.net} max`);
    need(!(min && max) || min.value <= max.value, `${rail.net}: min is above max`);
    return { net: rail.net, min, max };
  });
  const railNames = new Set(rails.map(r => r.net));
  need(railNames.size === rails.length && !railNames.has(ground), 'facts.rails: each rail once, and ground is not a rail');

  const tolerance = new Map();
  for (const [ref, entry] of Object.entries(facts.tolerances ?? {})) {
    need(parts.has(ref), `facts.tolerances: the netlist has no part ${ref}`);
    tolerance.set(ref, sourced({ value: entry.percent, sources: entry.sources }, `${ref} tolerance`));
  }
  const supplyLimit = sourced(facts.supplyLimit, 'supplyLimit');

  const resistors = [...parts.values()].filter(p => /^R\d/.test(p.ref) && p.nets.size === 2);
  const resistorsFrom = (net, other) => resistors.filter(r => r.nets.has(net) && other([...r.nets].find(n => n !== net)));
  const item = (kind, net, extra) => ({
    id: `${kind === 'resistance' ? 'R' : 'V'}:${net}`,
    kind,
    net,
    testPoint: probe(nets.get(net), [/^C\d/, /^R\d/]),
    pins: nets.get(net),
    parts: [...new Set(nets.get(net).map(partOf))],
    requirements: facts.requirements?.[net] ?? [],
    decidingParts: [],
    sources: [],
    nominal: null,
    min: null,
    max: null,
    ...extra,
  });

  const unpowered = rails.map(r =>
    item('resistance', r.net, { note: '并着半导体，对地阻值按设计算不出；记下读数，和表笔短接时读数一样就先不上电' }),
  );
  const powered = rails.map(r =>
    item('voltage', r.net, { min: r.min?.value ?? null, max: r.max?.value ?? null, sources: [r.min, r.max].filter(Boolean) }),
  );

  for (const net of [...nets.keys()].sort(natural)) {
    if (net === ground || railNames.has(net)) continue;
    const down = resistorsFrom(net, other => other === ground);
    const up = resistorsFrom(net, other => railNames.has(other));
    if (down.length && !up.length) {
      const values = down.map(r => ohms(r.value));
      const known = values.every(v => v > 0);
      const nominal = known ? Number((1 / values.reduce((s, v) => s + 1 / v, 0)).toPrecision(6)) : null;
      const spreads = down.map(r => tolerance.get(r.ref)?.value);
      // Parallel resistors stay within the widest tolerance among them.
      const spread = known && spreads.every(v => v !== undefined) ? Math.max(...spreads) / 100 : null;
      unpowered.push(
        item('resistance', net, {
          decidingParts: down.map(r => `${r.ref}（${r.value || '无阻值'}）`),
          nominal,
          min: spread === null ? null : Number((nominal * (1 - spread)).toPrecision(6)),
          max: spread === null ? null : Number((nominal * (1 + spread)).toPrecision(6)),
          sources: down.map(r => tolerance.get(r.ref)).filter(Boolean),
          note: spread === null ? '阻值取自设计；容差没有出处，合格范围待定，开路或短路仍判不过' : '阻值取自设计，范围按电阻容差；万用表自身误差另计',
        }),
      );
    } else if (up.length && !down.length) {
      const to = new Set(up.map(r => [...r.nets].find(n => n !== net)));
      const clamped = nets.get(net).some(pin => SEMICONDUCTOR.test(partOf(pin)));
      const rail = !clamped && to.size === 1 ? rails.find(r => to.has(r.net)) : undefined;
      powered.push(
        item('voltage', net, {
          decidingParts: up.map(r => `${r.ref}（${r.value || '无阻值'}）`),
          min: rail?.min?.value ?? null,
          max: rail?.max?.value ?? null,
          sources: [rail?.min, rail?.max].filter(Boolean),
          note: clamped
            ? '接着二极管或 LED，电压由它决定，待定'
            : rail
              ? `上拉到 ${rail.net}：复位后、固件没驱动这根线时应等于它`
              : '上拉到不止一个电源，待定',
        }),
      );
    }
  }

  // A part on two rails converts or passes power from the earlier one to the later one.
  const sequence = rails.map((rail, i) => ({
    net: rail.net,
    from: rails
      .slice(0, i)
      .flatMap(earlier => [...parts.values()].filter(p => p.nets.has(earlier.net) && p.nets.has(rail.net)).map(p => `${p.ref}（自 ${earlier.net}）`)),
  }));
  const groundPoint = probe(nets.get(ground), [/^J\d/, /^C\d/, /^R\d/]);
  return { ground, groundPoint, supplyLimit, sequence, items: [...unpowered, ...powered] };
}

export const unitOf = kind => (kind === 'resistance' ? 'Ω' : 'V');

export function rangeText({ kind, min, max, nominal }) {
  const unit = unitOf(kind);
  if (min !== null && max !== null) return `${min} ~ ${max} ${unit}`;
  if (min !== null) return `≥ ${min} ${unit}`;
  if (max !== null) return `≤ ${max} ${unit}`;
  return nominal === null ? '待定' : `标称 ${nominal} ${unit}，范围待定`;
}

const citation = s =>
  `${s.formula ? `${s.formula} = ` : ''}${s.value}：${s.sources.map(x => `手册 ${x.datasheet.slice(0, 12)} 第 ${x.page} 页「${x.quote}」`).join('；')}`;

export function renderChecklist(list) {
  const table = items => [
    '| 编号 | 测哪里（对地） | 合格范围 | 实测 | 说明 |',
    '| --- | --- | --- | --- | --- |',
    ...items.map(i => `| ${i.id} | ${i.testPoint} | ${rangeText(i)} |  | ${[i.note, ...i.decidingParts].filter(Boolean).join('；')} |`),
  ];
  const cited = [...new Set([list.supplyLimit, ...list.items.flatMap(i => i.sources)].filter(Boolean).map(citation))];
  return [
    '# 首次上电清单',
    '',
    `地线表笔接 ${list.groundPoint}（${list.ground}）。「待定」的项没有可引用的依据，量了记下来，不判合格。`,
    '',
    '## 1. 断电量对地阻值',
    '',
    ...table(list.items.filter(i => i.kind === 'resistance')),
    '',
    '## 2. 上电',
    '',
    `可调电源限流：${list.supplyLimit ? `${list.supplyLimit.value} A` : '待定'}。顺序：${list.sequence.map(s => (s.from.length ? `${s.net}（经 ${s.from.join('、')}）` : s.net)).join(' → ') || '待定'}。`,
    '',
    ...table(list.items.filter(i => i.kind === 'voltage')),
    '',
    '## 出处',
    '',
    ...(cited.length ? cited.map(c => `- ${c}`) : ['- 没有引用手册的数']),
    '',
    '引文没有由本工具对照 PDF 核对。',
    '',
  ].join('\n');
}
