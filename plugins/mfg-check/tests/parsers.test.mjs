import test from 'node:test';
import assert from 'node:assert/strict';
import zlib from 'node:zlib';
import { readZipBuffer, buildZipBuffer, ZipSecurityError } from '../lib/zip.mjs';
import { parseGerber } from '../lib/gerber.mjs';
import { parseDrillSpan, parseExcellon } from '../lib/excellon.mjs';
import { parseBomBuffer, parseCplBuffer, parsePadsNetlist } from '../lib/table.mjs';

test('ZIP reader extracts deflated and stored entries and rejects traversal, absolute, duplicate, symlink, and bomb payloads', () => {
  const ok = buildZipBuffer([
    ['Gerber_TopLayer.GTL', '%FSLAX36Y36*%\n%MOMM*%\nM02*\n'],
    ['sub/Drill_PTH_Through_Via.DRL', 'M48\nMETRIC,TZ\n%\nM30\n'],
  ]);
  const map = readZipBuffer(ok);
  assert.equal(map.size, 2);
  assert.ok(map.has('Gerber_TopLayer.GTL'));
  assert.ok(map.has('sub/Drill_PTH_Through_Via.DRL'));

  // Stored (method 0)
  const stored = buildZipBuffer([['a.gtl', 'hello']], { deflate: false });
  assert.equal(readZipBuffer(stored).get('a.gtl').toString('utf8'), 'hello');

  // Path traversal
  const trav = buildZipBuffer([['../escape.txt', 'bad']]);
  assert.throws(() => readZipBuffer(trav), err => err instanceof ZipSecurityError && /traversal/i.test(err.message));

  // Absolute path
  const abs = buildZipBuffer([['/etc/passwd', 'bad']]);
  assert.throws(() => readZipBuffer(abs), err => err instanceof ZipSecurityError && /absolute/i.test(err.message));

  // Windows drive path
  const winAbs = buildZipBuffer([['C:\\Windows\\win.ini', 'bad']]);
  assert.throws(() => readZipBuffer(winAbs), err => err instanceof ZipSecurityError && /absolute/i.test(err.message));

  // Duplicate normalized path
  const dup = buildZipBuffer([
    ['a.gtl', '1'],
    ['./a.gtl', '2'],
  ]);
  assert.throws(() => readZipBuffer(dup), err => err instanceof ZipSecurityError && /duplicate/i.test(err.message));

  // Uncompressed cap (zip bomb) — even with small custom cap and lying header
  const bigPayload = Buffer.alloc(4096, 0x41);
  const bomb = buildZipBuffer([['bomb.gtl', bigPayload]], { deflate: true });
  assert.throws(() => readZipBuffer(bomb, { maxBytes: 1024 }), err => err instanceof ZipSecurityError && /cap/i.test(err.message));

  // Lying uncompressed size in CD header (claims 10 bytes, inflates to 4096 bytes) — must fail inside inflateRawSync maxOutputLength
  const lying = Buffer.from(bomb);
  const cdPos = lying.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
  lying.writeUInt32LE(10, cdPos + 24);
  assert.throws(
    () => readZipBuffer(lying, { maxBytes: 1024 }),
    err => err instanceof ZipSecurityError && /uncompressed output exceeds .* for bomb\.gtl/i.test(err.message),
  );

  // Unix symlink attribute in CD external attributes (0o120777 << 16)
  const sym = Buffer.from(buildZipBuffer([['link.gtl', '/etc/passwd']]));
  const symCd = sym.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
  sym.writeUInt32LE((0o120777 << 16) >>> 0, symCd + 38);
  assert.throws(() => readZipBuffer(sym), err => err instanceof ZipSecurityError && /symlink/i.test(err.message));

  // Unsupported compression method (e.g. 99)
  const badMethod = Buffer.from(stored);
  const badCd = badMethod.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
  badMethod.writeUInt16LE(99, badCd + 10);
  assert.throws(() => readZipBuffer(badMethod), err => err instanceof ZipSecurityError && /compression method/i.test(err.message));

  // Corrupted payload (CRC-32 mismatch) must be rejected
  const badCrc = Buffer.from(stored);
  const crcCd = badCrc.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
  badCrc.writeUInt32LE(0xdeadbeef, crcCd + 16);
  assert.throws(() => readZipBuffer(badCrc), err => err instanceof ZipSecurityError && /crc/i.test(err.message));

  // Sub-cap lying uncompressed size header must be rejected
  const badSize = Buffer.from(ok);
  const szCd = badSize.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
  badSize.writeUInt32LE(5, szCd + 24);
  assert.throws(() => readZipBuffer(badSize), err => err instanceof ZipSecurityError && /size mismatch/i.test(err.message));
  void zlib;
});

test('Gerber RS-274X / X2 parser handles macros, regions, units, flashes, empty copper, and outline closure', () => {
  const topGtl = [
    '%TF.FileFunction,Copper,L1,Top*%',
    '%FSLAX36Y36*%',
    '%MOMM*%',
    '%AMROUNDRECT*21,1,$1,$2,0,0,0*%',
    '%ADD10C,0.250000*%',
    '%ADD11ROUNDRECT,1.200000X0.800000*%',
    'G01*',
    'D10*',
    'X10000000Y10000000D02*',
    'X20000000Y10000000D01*',
    'D11*',
    'X15000000Y12000000D03*',
    'G36*',
    'X5000000Y5000000D02*',
    'X8000000Y5000000D01*',
    'X8000000Y8000000D01*',
    'X5000000Y5000000D01*',
    'G37*',
    'M02*',
  ].join('\n');

  const g = parseGerber(topGtl, 'Gerber_TopLayer.GTL');
  assert.equal(g.role, 'top_copper');
  assert.equal(g.hasFormatSpec, true);
  assert.equal(g.hasEof, true);
  assert.equal(g.macroCount, 1);
  assert.equal(g.apertureCount, 2);
  assert.equal(g.drawCount, 1);
  assert.equal(g.flashCount, 1);
  assert.equal(g.regionCount, 1);
  assert.equal(g.isEmpty, false);
  assert.equal(g.flashes[0].xMm, 15);
  assert.equal(g.flashes[0].yMm, 12);

  // Empty copper layer
  const emptyGbl = '%FSLAX36Y36*%\n%MOMM*%\nM02*\n';
  const eg = parseGerber(emptyGbl, 'Gerber_BottomLayer.GBL');
  assert.equal(eg.role, 'bottom_copper');
  assert.equal(eg.isEmpty, true);

  // Closed rectangular outline (50 x 30 mm in inches: 1.9685 x 1.1811 in -> test inch unit!)
  const closedOutline = [
    '%FSLAX24Y24*%',
    '%MOIN*%',
    '%ADD10C,0.0100*%',
    'D10*',
    'X000000Y000000D02*',
    'X010000Y000000D01*',
    'X010000Y020000D01*',
    'X000000Y020000D01*',
    'X000000Y000000D01*',
    'M02*',
  ].join('\n');
  const out = parseGerber(closedOutline, 'Gerber_BoardOutlineLayer.GKO');
  assert.equal(out.role, 'board_outline');
  assert.equal(out.outline.closed, true);
  assert.equal(out.outline.openVertexCount, 0);
  // 1 inch = 25.4 mm (+ 2 * 0.005 in radius = 0.254 mm)
  assert.ok(Math.abs(out.bounds.widthMm - 25.654) < 0.01);

  // Open outline (missing 4th side -> 2 open vertices)
  const openOutline = [
    '%FSLAX36Y36*%',
    '%MOMM*%',
    '%ADD10C,0.100000*%',
    'D10*',
    'X0Y0D02*',
    'X50000000Y0D01*',
    'X50000000Y30000000D01*',
    'X0Y30000000D01*',
    'M02*',
  ].join('\n');
  const oo = parseGerber(openOutline, 'Gerber_BoardOutlineLayer.GKO');
  assert.equal(oo.outline.closed, false);
  assert.equal(oo.outline.openVertexCount, 2);

  // Centerline bounds on outline with realistic 0.254 mm stroke must equal exact 25.4 x 50.8 mm
  assert.ok(out.outline.bounds, 'outline must expose centerline bounds');
  assert.ok(Math.abs(out.outline.bounds.widthMm - 25.4) < 0.001);
  assert.ok(Math.abs(out.outline.bounds.heightMm - 50.8) < 0.001);

  // Semicircular pill outline (50 x 30 mm): straight top/bottom (15..35), two 180-deg arcs radius 15
  const pillOutline = [
    '%FSLAX36Y36*%',
    '%MOMM*%',
    '%ADD10C,0.200000*%',
    'G75*',
    'D10*',
    'X15000000Y30000000D02*',
    'G01X35000000Y30000000D01*',
    'G02X35000000Y0I0J-15000000D01*',
    'G01X15000000Y0D01*',
    'G02X15000000Y30000000I0J15000000D01*',
    'M02*',
  ].join('\n');
  const pill = parseGerber(pillOutline, 'Gerber_BoardOutlineLayer.GKO');
  assert.equal(pill.outline.closed, true);
  assert.ok(Math.abs(pill.outline.bounds.widthMm - 50) < 0.01, `pill width=${pill.outline.bounds.widthMm}`);
  assert.ok(Math.abs(pill.outline.bounds.heightMm - 30) < 0.01, `pill height=${pill.outline.bounds.heightMm}`);

  // Compound G91 incremental move + multi-contour G36 region with trailing D02 + GP1 inner plane
  const planeGp1 = [
    '%FSLAX36Y36*%',
    '%MOMM*%',
    '%ADD10C,0.200000*%',
    'D10*',
    'X10000000Y10000000D02*',
    'G91X5000000Y0D01*',
    'G90*',
    'G36*',
    'X0Y0D02*',
    'X5000000Y0D01*',
    'X5000000Y5000000D01*',
    'X0Y0D01*',
    'X9000000Y9000000D02*',
    'G37*',
    'M02*',
  ].join('\n');
  const gp = parseGerber(planeGp1, 'Gerber_InnerPlane1.GP1');
  assert.equal(gp.role, 'inner_copper');
  assert.equal(gp.copperIndex, 1);
  assert.equal(gp.regionCount, 1);
  assert.ok(Math.abs(gp.bounds.maxX - 15.1) < 0.01, `incremental maxX=${gp.bounds.maxX}`);
});

test('Gerber bounds use each axis of a rectangle or obround, and a doubled outline edge stays closed', () => {
  // Real Eagle exports (tracespace fixtures usbvil, bus-pirate) tripped both before the fix.
  const obround = parseGerber([
    '%FSLAX24Y24*%', '%MOIN*%', '%ADD21O,0.1575X0.0650*%', '%ADD22R,0.0200X0.1000*%',
    'D21*', 'X010000Y010000D03*', 'D22*', 'X020000Y010000D02*', 'X030000Y010000D01*', 'M02*',
  ].join('\n'), 'board.GTL');
  // O 4.0005 x 1.651 mm at (25.4, 25.4); R 0.508 x 2.54 mm drawn 50.8 -> 76.2 at y 25.4.
  assert.equal(obround.bounds.minX, 23.39975);
  assert.equal(obround.bounds.maxX, 76.454);
  assert.equal(obround.bounds.minY, 24.13);
  assert.equal(obround.bounds.maxY, 26.67);
  assert.equal(obround.flashes[0].radiusMm, 2.00025);

  const doubled = parseGerber([
    '%FSLAX24Y24*%', '%MOMM*%', '%ADD10C,0.1*%', 'D10*',
    // A chamfered corner drawn forth and back before the last edge, as Eagle does on rounded
    // corners: both corner ends would otherwise have three edge ends.
    'X0Y0D02*', 'X100000Y0D01*', 'X100000Y50000D01*', 'X10000Y50000D01*',
    'X0Y40000D01*', 'X10000Y50000D01*', 'X0Y40000D02*', 'X0Y0D01*', 'M02*',
  ].join('\n'), 'Gerber_BoardOutLine.GKO');
  assert.equal(doubled.outline.closed, true);
  assert.equal(doubled.outline.openVertexCount, 0);
  const open = parseGerber([
    '%FSLAX24Y24*%', '%MOMM*%', '%ADD10C,0.1*%', 'D10*',
    'X0Y0D02*', 'X100000Y0D01*', 'X100000Y50000D01*', 'X0Y50000D01*', 'X5000Y0D01*', 'M02*',
  ].join('\n'), 'Gerber_BoardOutLine.GKO');
  assert.equal(open.outline.closed, false);
});

test('Excellon parser handles metric/inch, LZ/TZ, explicit decimals, and G85 slots', () => {
  const metricDrl = [
    'M48',
    'METRIC,TZ,000.000',
    'T01C0.300',
    'T02C1.000',
    '%',
    'G90',
    'T01',
    'X10000Y20000',
    'X15000',
    'T02',
    'X25000Y10000G85X28000Y10000',
    'M30',
  ].join('\n');
  const d = parseExcellon(metricDrl, 'Drill_PTH_Through_Via.DRL');
  assert.equal(d.drillRole, 'via');
  assert.equal(d.holes.length, 2);
  assert.equal(d.holes[0].xMm, 10);
  assert.equal(d.holes[0].yMm, 20);
  assert.equal(d.holes[0].diameterMm, 0.3);
  assert.equal(d.holes[1].xMm, 15);
  assert.equal(d.holes[1].yMm, 20); // modal Y
  assert.equal(d.slots.length, 1);
  assert.equal(d.slots[0].lengthMm, 3);
  assert.equal(d.slots[0].diameterMm, 1);

  // Inch + LZ (with actual trailing zero omission: X01 = 1.0000 in, Y005 = 0.5000 in)
  const inchLz = ['M48', 'INCH,LZ', 'T1C0.0118', '%', 'T1', 'X01Y005', 'M30'].join('\n');
  const dIn = parseExcellon(inchLz, 'Drill_NPTH_Through.DRL');
  assert.equal(dIn.drillRole, 'npth');
  assert.ok(Math.abs(dIn.holes[0].xMm - 25.4) < 0.01);
  assert.ok(Math.abs(dIn.holes[0].yMm - 12.7) < 0.01);
  assert.ok(Math.abs(dIn.holes[0].diameterMm - 0.2997) < 0.005);

  // ;FILE_FORMAT=3:4 header comment + G91 incremental G85 slot
  const fmtAndInc = [
    'M48',
    ';FILE_FORMAT=3:4',
    'METRIC,TZ',
    'T01C0.800',
    '%',
    'G90',
    'T01',
    'X100000Y200000',
    'G91',
    'X50000Y0G85X30000Y0',
    'M30',
  ].join('\n');
  const dFmt = parseExcellon(fmtAndInc, 'Drill_PTH_Through.DRL');
  assert.equal(dFmt.holes[0].xMm, 10);
  assert.equal(dFmt.holes[0].yMm, 20);
  assert.equal(dFmt.slots.length, 1);
  assert.equal(dFmt.slots[0].x1Mm, 15);
  assert.equal(dFmt.slots[0].x2Mm, 18);
  assert.equal(dFmt.slots[0].lengthMm, 3);
});

test('Excellon parser reads holes on whole millimetres the way JLCEDA writes them', () => {
  // Cut from a real export of 4.1.128.eafc08c8; the first two holes were put at (10, 10) and (13, 7.5) mm.
  const drl = [
    ';TYPE=PLATED',
    ';Layer: PTH_Through_Via',
    'M48',
    'METRIC,LZ,0000.00000',
    ';Hole size 1 = 0.30000 METRIC',
    'T01C0.30000',
    ';Hole size 2 = 0.30480 METRIC',
    'T02C0.30480',
    '%',
    'G05',
    'G90',
    'T01',
    'X10.0Y10.0',
    'X13.0Y7.5',
    'T02',
    'X8.9408Y17.78',
    'M30',
  ].join('\n');
  const { holes, unit, hasEof } = parseExcellon(drl, 'Drill_PTH_Through_Via.DRL');
  assert.equal(unit, 'mm');
  assert.equal(hasEof, true);
  assert.deepEqual(
    holes.map((h) => [h.xMm, h.yMm, h.diameterMm]),
    [
      [10, 10, 0.3],
      [13, 7.5, 0.3],
      [8.9408, 17.78, 0.3048],
    ],
  );
});

test('Table parser decodes UTF-16LE TSV, UTF-8 CSV, GB18030 CSV, and PADS netlist', () => {
  // JLCEDA CLI UTF-16LE BOM + tab
  const bomStr = 'Designator\tQuantity\tSupplier Part\tFootprint\nR1,R2\t2\tC25804\tR0603\nD1\t1\tC83333\tSMB\n';
  const bomUtf16 = Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(bomStr, 'utf16le')]);
  const bom = parseBomBuffer(bomUtf16);
  assert.equal(bom.encoding, 'utf-16le');
  assert.equal(bom.delimiter, 'tab');
  assert.equal(bom.rows.length, 2);
  assert.deepEqual(bom.rows[0].designators, ['R1', 'R2']);
  assert.equal(bom.rows[0].quantity, 2);
  assert.equal(bom.rows[0].supplierPart, 'C25804');

  // Manual UI UTF-8 CSV with Mid X / Top / Bottom
  const cplCsv = Buffer.from(
    'Designator,Mid X,Mid Y,Layer,Rotation\nR1,10.00mm,15.00mm,Top,0\nD1,500mil,20.00mm,Bottom,180\n',
    'utf8',
  );
  const cpl = parseCplBuffer(cplCsv);
  assert.equal(cpl.encoding, 'utf-8');
  assert.equal(cpl.delimiter, ',');
  assert.equal(cpl.rows[0].side, 'T');
  assert.equal(cpl.rows[1].side, 'B');
  assert.ok(Math.abs(cpl.rows[1].xMm - 12.7) < 0.001);
  assert.equal(cpl.rows[1].rotationDeg, 180);

  // GB18030 encoded Chinese headers: 位号,数量,立创编号
  // GBK bytes: 位(CEBB) 号(BAC5) , 数(CAFD) 量(C1BF) , 立(C1A2) 创(B4B4) 编(B1E0) 号(BAC5)
  const gbHeader = Buffer.from([
    0xce, 0xbb, 0xba, 0xc5, 0x2c,
    0xca, 0xfd, 0xc1, 0xbf, 0x2c,
    0xc1, 0xa2, 0xb4, 0xb4, 0xb1, 0xe0, 0xba, 0xc5, 0x0a,
  ]);
  const gbBody = Buffer.from('R1,1,C25804\n', 'ascii');
  const bomGb = parseBomBuffer(Buffer.concat([gbHeader, gbBody]));
  assert.equal(bomGb.encoding, 'gb18030');
  assert.equal(bomGb.rows[0].designators[0], 'R1');
  assert.equal(bomGb.rows[0].supplierPart, 'C25804');

  // PADS netlist
  const pads = parsePadsNetlist('*PADS-PCB*\n*PART*\nD1 SMB\n*NET*\n*SIGNAL* VBUS\nD1.1 R1.1\n*SIGNAL* GND\nD1.2 R1.2\n*END*\ntrailing note\n');
  assert.equal(pads.parts.get('D1'), 'SMB');
  assert.deepEqual(pads.nets.get('VBUS'), ['D1.1', 'R1.1']);
  assert.deepEqual(pads.nets.get('GND'), ['D1.2', 'R1.2']);

  // Unquoted inch quote inside TSV value (e.g., 0.1" Header) + leading blank line must not corrupt subsequent rows
  const trickyBom = Buffer.from(
    '\nDesignator\tQuantity\tComment\tSupplier Part\nJ1\t1\tPinHeader 0.1"\tC123\nR1;R2\t2\t10k\tC25804\n',
    'utf8',
  );
  const parsedTricky = parseBomBuffer(trickyBom);
  assert.equal(parsedTricky.delimiter, 'tab');
  assert.equal(parsedTricky.rows.length, 2);
  assert.equal(parsedTricky.rows[0].value, 'PinHeader 0.1"');
  assert.deepEqual(parsedTricky.rows[1].designators, ['R1', 'R2']);

  // CPL with unit in header (Center-X(mil)) and Chinese / spaced layer names
  const milCpl = Buffer.from(
    'Designator,Center-X(mil),Center-Y(mil),Layer,Rotation\nR1,1000,500,Top Layer,0\nR2,2000,1000,底层,90\n',
    'utf8',
  );
  const parsedMil = parseCplBuffer(milCpl);
  assert.ok(Math.abs(parsedMil.rows[0].xMm - 25.4) < 0.001);
  assert.equal(parsedMil.rows[0].side, 'T');
  assert.ok(Math.abs(parsedMil.rows[1].yMm - 25.4) < 0.001);
  assert.equal(parsedMil.rows[1].side, 'B');
});

test('Excellon parseDrillSpan decodes X2 headers, JLCEDA comments, KiCad/Altium filenames, and flags ambiguous/unmarked files', () => {
  // 1. Gerber/Excellon X2 TF.FileFunction (Blind, Buried, PTH, NPTH)
  const x2Blind = parseDrillSpan('; #@! TF.FileFunction,Plated,1,2,Blind\nM48\nMETRIC,TZ\n%\nM30\n', 'board.drl');
  assert.equal(x2Blind.spanStatus, 'partial');
  assert.equal(x2Blind.spanSource, 'x2_header');
  assert.equal(x2Blind.declaredSpanKind, 'blind');
  assert.deepEqual(x2Blind.rawSpan, { from: { kind: 'layer', index: 1 }, to: { kind: 'layer', index: 2 } });

  const x2Buried = parseDrillSpan('; #@! TF.FileFunction,Plated,2,3,Buried,Drill\nM48\n', 'board.drl');
  assert.equal(x2Buried.spanStatus, 'partial');
  assert.equal(x2Buried.declaredSpanKind, 'buried');
  assert.deepEqual(x2Buried.rawSpan, { from: { kind: 'layer', index: 2 }, to: { kind: 'layer', index: 3 } });

  const x2Through = parseDrillSpan('; #@! TF.FileFunction,Plated,1,4,PTH,Drill\nM48\n', 'board.drl');
  assert.equal(x2Through.spanStatus, 'through');
  assert.equal(x2Through.declaredSpanKind, 'through');

  const x2Npth = parseExcellon('; #@! TF.FileFunction,NonPlated,1,4,NPTH,Drill\nM48\nMETRIC,TZ\nT01C1.0\n%\nT01\nX1000Y1000\nM30\n', 'board.drl');
  assert.equal(x2Npth.drillRole, 'npth');
  assert.equal(x2Npth.spanStatus, 'through');

  // 2. JLCEDA header comments & LAYER_PAIR
  const jlcedaThrough = parseDrillSpan(';TYPE=PLATED\n;Layer: PTH_Through_Via\nM48\n', 'any.drl');
  assert.equal(jlcedaThrough.spanStatus, 'through');
  assert.equal(jlcedaThrough.spanSource, 'header_comment');

  const lpHeader = parseDrillSpan('M48\n;LAYER_PAIR=1,2\nMETRIC,TZ\n', 'vias.drl');
  assert.equal(lpHeader.spanStatus, 'partial');
  assert.deepEqual(lpHeader.rawSpan, { from: { kind: 'layer', index: 1 }, to: { kind: 'layer', index: 2 } });

  const layerComment = parseDrillSpan(';Layer: Blind_Top_to_Inner1\nM48\n', 'vias.drl');
  assert.equal(layerComment.spanStatus, 'partial');
  assert.equal(layerComment.declaredSpanKind, 'blind');
  assert.deepEqual(layerComment.rawSpan, { from: { kind: 'top' }, to: { kind: 'inner', index: 1 } });

  // 3. Strictly anchored KiCad / JLCEDA / Altium filenames
  const kicadBlind = parseExcellon('M48\nMETRIC,TZ\nT01C0.10\n%\nT01\nX1000Y1000\nM30\n', 'project-F_Cu-In1_Cu.drl');
  assert.equal(kicadBlind.spanStatus, 'partial');
  assert.equal(kicadBlind.spanSource, 'filename');
  assert.equal(kicadBlind.drillRole, 'via');
  assert.deepEqual(kicadBlind.rawSpan, { from: { kind: 'top' }, to: { kind: 'inner', index: 1 } });

  const kicadBuried = parseDrillSpan('M48\n', 'project-In1_Cu-In2_Cu.drl');
  assert.equal(kicadBuried.spanStatus, 'partial');
  assert.deepEqual(kicadBuried.rawSpan, { from: { kind: 'inner', index: 1 }, to: { kind: 'inner', index: 2 } });

  const altiumPair = parseDrillSpan('M48\n', 'Drill_PTH_L1_L2.DRL');
  assert.equal(altiumPair.spanStatus, 'partial');
  assert.deepEqual(altiumPair.rawSpan, { from: { kind: 'layer', index: 1 }, to: { kind: 'layer', index: 2 } });

  // 4. Ambiguous partial hints & X2 NonPlated backdrills -> unknown_partial (never guessed)
  assert.equal(parseDrillSpan('M48\n', 'board_blind_vias.drl').spanStatus, 'unknown_partial');
  assert.equal(parseDrillSpan('; Backdrill holes\nM48\n', 'board.drl').spanStatus, 'unknown_partial');
  assert.equal(
    parseDrillSpan('; #@! TF.FileFunction,NonPlated,1,2,Blind,Drill\nM48\n', 'board-backdrill.drl').spanStatus,
    'unknown_partial',
  );

  // 5. Explicit through filename vs unmarked generic filename (and revision numbers must NOT look like a layer pair)
  assert.equal(parseDrillSpan('M48\n', 'Drill_PTH_Through.DRL').spanStatus, 'through');
  assert.equal(parseDrillSpan('M48\n', 'board.drl').spanStatus, 'unmarked');
  assert.equal(parseDrillSpan('M48\n', 'board_rev1_2.drl').spanStatus, 'unmarked');
});
