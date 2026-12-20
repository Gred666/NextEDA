// Half-domain symmetry graded-mesh 2D FVM quasi-static Laplace solver + closed-form references
// and secant trace-width synthesis for controlled impedance PCB transmission lines.
// Supports: microstrip, diff_microstrip, stripline, diff_stripline, cpwg.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const STACKUP_DATA = JSON.parse(fs.readFileSync(path.join(HERE, 'stackups.json'), 'utf8'));

const EPS0 = 8.8541878128e-12; // F/m
const C0 = 299792458; // m/s

export const MIL_TO_MM = 0.0254;

/** Resolve a stackup by ID or validate a custom stackup object. */
export function resolveStackup(stackupId, customStackup = null) {
  const common = STACKUP_DATA.common;
  if (customStackup && typeof customStackup === 'object') {
    const h = Number(customStackup.pressedDielectricMm ?? customStackup.dielectricMm);
    const er = Number(customStackup.prepregDk ?? customStackup.er);
    if (!Number.isFinite(h) || h <= 0) throw new Error('custom stackup requires positive pressedDielectricMm');
    if (!Number.isFinite(er) || er < 1) throw new Error('custom stackup requires prepregDk >= 1');
    const sm = { ...common.solderMask, ...(customStackup.solderMask ?? {}) };
    return {
      id: String(customStackup.id ?? 'custom'),
      layerCount: Number(customStackup.layerCount ?? 4),
      layerRoles: customStackup.layerRoles ?? ['signal', 'gnd_plane', 'gnd_plane', 'signal'],
      pressedDielectricMm: h,
      nominalPrepregSheetMm: Number(customStackup.nominalPrepregSheetMm ?? h),
      prepregDk: er,
      coreThicknessMm: Number(customStackup.coreThicknessMm ?? 1.2),
      coreDk: Number(customStackup.coreDk ?? er),
      outerCopperMm: Number(customStackup.outerCopperMm ?? common.outerCopperMm),
      innerCopperMm: Number(customStackup.innerCopperMm ?? common.innerCopperMm),
      etchFactorMm: Number(customStackup.etchFactorMm ?? common.etchFactorMm),
      solderMask: sm,
      snapshotDate: String(customStackup.snapshotDate ?? STACKUP_DATA.snapshotDate),
    };
  }
  const preset = STACKUP_DATA.stackups[stackupId];
  if (!preset) {
    throw new Error(`unknown stackupId "${stackupId}"; available: ${Object.keys(STACKUP_DATA.stackups).join(', ')}`);
  }
  return {
    ...preset,
    outerCopperMm: common.outerCopperMm,
    innerCopperMm: common.innerCopperMm,
    etchFactorMm: common.etchFactorMm,
    solderMask: { ...common.solderMask },
    snapshotDate: STACKUP_DATA.snapshotDate,
  };
}

/** Hammerstad-Jensen closed-form bare microstrip Z0 & erEff. */
export function hammerstadMicrostrip(wMm, hMm, tMm, er) {
  const dt = tMm > 0 ? (tMm / Math.PI) * Math.log(1 + (4 * Math.E) / ((tMm / hMm) * Math.pow(1 / Math.tanh(Math.sqrt(6.517 * (wMm / hMm))), 2))) : 0;
  const dtEff = 0.5 * dt * (1 + 1 / Math.cosh(Math.sqrt(er - 1)));
  const u = Math.max(1e-4, (wMm + dtEff) / hMm);
  const a = 1 + (1 / 49) * Math.log((Math.pow(u, 4) + Math.pow(u / 52, 2)) / (Math.pow(u, 4) + 0.432)) + (1 / 18.7) * Math.log(1 + Math.pow(u / 18.1, 3));
  const b = 0.564 * Math.pow((er - 0.9) / (er + 3), 0.053);
  const erEff = (er + 1) / 2 + ((er - 1) / 2) * Math.pow(1 + 10 / u, -a * b);
  const f = 6 + (2 * Math.PI - 6) * Math.exp(-Math.pow(30.666 / u, 0.7528));
  const z0Air = (376.730313668 / (2 * Math.PI)) * Math.log(f / u + Math.sqrt(1 + Math.pow(2 / u, 2)));
  const z0 = z0Air / Math.sqrt(erEff);
  return { z0Ohm: z0, erEff };
}

/** Kirschning-Jansen / coupled microstrip bare closed-form estimate. */
export function closedFormEstimate({ topology, widthMm, spacingMm = 0.127, gapMm = 0.15, stackup }) {
  const h = stackup.pressedDielectricMm;
  const t = topology.includes('stripline') ? stackup.innerCopperMm : stackup.outerCopperMm;
  const er = topology.includes('stripline') ? stackup.coreDk : stackup.prepregDk;
  const wAvg = Math.max(0.01, widthMm - 0.5 * stackup.etchFactorMm);

  if (topology === 'microstrip') {
    const r = hammerstadMicrostrip(wAvg, h, t, er);
    return { z0Ohm: Number(r.z0Ohm.toFixed(2)), erEff: Number(r.erEff.toFixed(4)), model: 'Hammerstad-Jensen (bare)' };
  }
  if (topology === 'diff_microstrip') {
    const single = hammerstadMicrostrip(wAvg, h, t, er);
    const g = spacingMm / h;
    // Standard Wadell/Kirschning odd-mode coupling factor approximation
    const zDiff = 2 * single.z0Ohm * (1 - 0.48 * Math.exp(-0.96 * g));
    return {
      zDiffOhm: Number(zDiff.toFixed(2)),
      zOddOhm: Number((zDiff / 2).toFixed(2)),
      erEff: Number(single.erEff.toFixed(4)),
      model: 'Hammerstad/Wadell coupled microstrip (bare)',
    };
  }
  if (topology === 'stripline' || topology === 'diff_stripline') {
    const b = 2 * h + t;
    const z0 = (60 / Math.sqrt(er)) * Math.log((4 * b) / (0.67 * Math.PI * (0.8 * wAvg + t)));
    if (topology === 'stripline') {
      return { z0Ohm: Number(z0.toFixed(2)), erEff: er, model: 'IPC-2141A symmetric stripline' };
    }
    const zDiff = 2 * z0 * (1 - 0.347 * Math.exp(-2.9 * (spacingMm / b)));
    return { zDiffOhm: Number(zDiff.toFixed(2)), zOddOhm: Number((zDiff / 2).toFixed(2)), erEff: er, model: 'IPC-2141A edge-coupled stripline' };
  }
  if (topology === 'cpwg') {
    // Grounded CPW rough closed-form using parallel microstrip + coplanar shunt
    const ms = hammerstadMicrostrip(wAvg, h, t, er);
    const k = wAvg / (wAvg + 2 * Math.max(0.02, gapMm));
    const zCpw = (120 * Math.PI) / (4 * Math.sqrt((er + 1) / 2)) * (Math.log(2 * (1 + Math.sqrt(1 - k * k)) / Math.max(1e-4, 1 - Math.sqrt(1 - k * k))) / Math.PI);
    const zPar = (ms.z0Ohm * zCpw) / (ms.z0Ohm + zCpw);
    return { z0Ohm: Number(zPar.toFixed(2)), erEff: Number(ms.erEff.toFixed(4)), model: 'CPWG closed-form estimate (bare)' };
  }
  throw new Error(`unsupported topology "${topology}"`);
}

/** Build a 1D graded grid containing exact anchors, uniform fineStep inside [fineMin, fineMax], and geometric expansion outside. */
function buildGradedAxis(anchors, fineMin, fineMax, fineStep, maxVal, ratio = 1.28) {
  const pts = new Set();
  for (const a of anchors) {
    if (Number.isFinite(a) && a >= 0 && a <= maxVal) pts.add(Number(a.toFixed(6)));
  }
  pts.add(0);
  pts.add(Number(maxVal.toFixed(6)));

  // Uniform fine grid inside [fineMin, fineMax]
  const nFine = Math.max(2, Math.ceil((fineMax - fineMin) / fineStep));
  for (let i = 0; i <= nFine; i++) {
    const v = fineMin + ((fineMax - fineMin) * i) / nFine;
    pts.add(Number(v.toFixed(6)));
  }

  // Expand left from fineMin to 0
  if (fineMin > 0) {
    let step = fineStep;
    let cur = fineMin - step;
    while (cur > 0) {
      pts.add(Number(cur.toFixed(6)));
      step *= ratio;
      cur -= step;
    }
  }

  // Expand right from fineMax to maxVal
  let step = fineStep;
  let cur = fineMax + step;
  while (cur < maxVal) {
    pts.add(Number(cur.toFixed(6)));
    step *= ratio;
    cur += step;
  }

  // Deduplicate very close nodes (< 0.15 * fineStep) while preserving exact anchors
  const anchorSet = new Set(anchors.map(a => Number(a.toFixed(6))));
  const sorted = [...pts].sort((a, b) => a - b);
  const merged = [sorted[0]];
  const minGap = fineStep * 0.18;
  for (let i = 1; i < sorted.length; i++) {
    const v = sorted[i];
    const prev = merged[merged.length - 1];
    if (v - prev < minGap) {
      if (anchorSet.has(v) && !anchorSet.has(prev)) {
        merged[merged.length - 1] = v;
      }
      continue;
    }
    merged.push(v);
  }
  if (merged[merged.length - 1] !== Number(maxVal.toFixed(6))) {
    merged[merged.length - 1] = Number(maxVal.toFixed(6));
  }
  return Float64Array.from(merged);
}

/**
 * Solve 2D half-domain Laplace equation div(eps * grad V) = 0 using cell-centered FVM stiffness
 * and Red-Black SOR, then integrate Q1 bilinear electrostatic energy W = 0.5 * sum_cells eps * int |grad V|^2 dA.
 */
function solveHalfDomainCapacitance({ xs, ys, isDirichlet, dirichletVal, cellEps, leftSymmetry, initV = null }) {
  const nx = xs.length;
  const ny = ys.length;
  const total = nx * ny;
  const V = initV ? Float64Array.from(initV) : new Float64Array(total);

  // Initialize Dirichlet nodes
  for (let j = 0; j < ny; j++) {
    for (let i = 0; i < nx; i++) {
      const idx = j * nx + i;
      if (isDirichlet[idx]) V[idx] = dirichletVal[idx];
    }
  }

  // Precompute 5-point FVM stencil weights for each interior/Neumann node
  const wW = new Float64Array(total);
  const wE = new Float64Array(total);
  const wS = new Float64Array(total);
  const wN = new Float64Array(total);
  const invD = new Float64Array(total);

  const cxCount = nx - 1;
  const getCellEps = (ci, cj) => cellEps[cj * cxCount + ci];

  for (let j = 0; j < ny; j++) {
    for (let i = 0; i < nx; i++) {
      const idx = j * nx + i;
      if (isDirichlet[idx]) continue;

      const dxW = i > 0 ? xs[i] - xs[i - 1] : 0;
      const dxE = i < nx - 1 ? xs[i + 1] - xs[i] : 0;
      const dyS = j > 0 ? ys[j] - ys[j - 1] : 0;
      const dyN = j < ny - 1 ? ys[j + 1] - ys[j] : 0;

      // Flux across west/east/south/north dual-cell faces
      let aw = 0, ae = 0, as = 0, an = 0;
      if (i > 0) {
        let epsH = 0;
        if (j > 0) epsH += getCellEps(i - 1, j - 1) * (dyS * 0.5);
        if (j < ny - 1) epsH += getCellEps(i - 1, j) * (dyN * 0.5);
        aw = epsH / dxW;
      }
      if (i < nx - 1) {
        let epsH = 0;
        if (j > 0) epsH += getCellEps(i, j - 1) * (dyS * 0.5);
        if (j < ny - 1) epsH += getCellEps(i, j) * (dyN * 0.5);
        ae = epsH / dxE;
      }
      if (j > 0) {
        let epsW = 0;
        if (i > 0) epsW += getCellEps(i - 1, j - 1) * (dxW * 0.5);
        if (i < nx - 1) epsW += getCellEps(i, j - 1) * (dxE * 0.5);
        as = epsW / dyS;
      }
      if (j < ny - 1) {
        let epsW = 0;
        if (i > 0) epsW += getCellEps(i - 1, j) * (dxW * 0.5);
        if (i < nx - 1) epsW += getCellEps(i, j) * (dxE * 0.5);
        an = epsW / dyN;
      }

      // On x = 0 Neumann symmetry plane, aw is 0 automatically (zero normal flux!)
      void leftSymmetry;
      const diag = aw + ae + as + an;
      if (diag > 0) {
        wW[idx] = aw;
        wE[idx] = ae;
        wS[idx] = as;
        wN[idx] = an;
        invD[idx] = 1 / diag;
      }
    }
  }

  // Optimal SOR relaxation factor for (nx, ny) grid
  const rho = 0.5 * (Math.cos(Math.PI / nx) + Math.cos(Math.PI / ny));
  const omega = Math.min(1.92, 2 / (1 + Math.sqrt(Math.max(1e-6, 1 - rho * rho))));
  const maxIter = 1200;
  const tol = 2e-6;
  let iterations = 0;

  for (let iter = 0; iter < maxIter; iter++) {
    iterations = iter + 1;
    let maxDelta = 0;
    // Red-Black Gauss-Seidel SOR sweep
    for (let parity = 0; parity < 2; parity++) {
      for (let j = 0; j < ny; j++) {
        const rowOff = j * nx;
        const iStart = (j + parity) & 1;
        for (let i = iStart; i < nx; i += 2) {
          const idx = rowOff + i;
          const inv = invD[idx];
          if (inv === 0) continue;
          let sum = 0;
          if (i > 0) sum += wW[idx] * V[idx - 1];
          if (i < nx - 1) sum += wE[idx] * V[idx + 1];
          if (j > 0) sum += wS[idx] * V[idx - nx];
          if (j < ny - 1) sum += wN[idx] * V[idx + nx];
          const vNew = V[idx] + omega * (sum * inv - V[idx]);
          const diff = Math.abs(vNew - V[idx]);
          if (diff > maxDelta) maxDelta = diff;
          V[idx] = vNew;
        }
      }
    }
    if (maxDelta < tol && iter > 20) break;
  }

  // Q1 bilinear element electrostatic energy integral:
  // On rectangle [dx, dy] with nodal values (v00, v10, v01, v11),
  // int |dV/dx|^2 dA = (dy / (3 * dx)) * ((v10-v00)^2 + (v10-v00)*(v11-v01) + (v11-v01)^2)
  // int |dV/dy|^2 dA = (dx / (3 * dy)) * ((v01-v00)^2 + (v01-v00)*(v11-v10) + (v11-v10)^2)
  let energy2 = 0; // 2 * W_half / eps0
  for (let cj = 0; cj < ny - 1; cj++) {
    const dy = ys[cj + 1] - ys[cj];
    const row0 = cj * nx;
    const row1 = (cj + 1) * nx;
    for (let ci = 0; ci < nx - 1; ci++) {
      const dx = xs[ci + 1] - xs[ci];
      const eps = getCellEps(ci, cj);
      const v00 = V[row0 + ci];
      const v10 = V[row0 + ci + 1];
      const v01 = V[row1 + ci];
      const v11 = V[row1 + ci + 1];

      const dx0 = v10 - v00;
      const dx1 = v11 - v01;
      const dy0 = v01 - v00;
      const dy1 = v11 - v10;

      const gx = (dy / (3 * dx)) * (dx0 * dx0 + dx0 * dx1 + dx1 * dx1);
      const gy = (dx / (3 * dy)) * (dy0 * dy0 + dy0 * dy1 + dy1 * dy1);
      energy2 += eps * (gx + gy);
    }
  }

  return { capPerMeter: EPS0 * energy2, iterations, grid: `${nx}x${ny}`, V };
}

/**
 * Solve characteristic impedance via half-domain 2D FVM.
 */
export function solveImpedance({
  stackupId = 'JLC04161H-3313',
  stackup: customStackup = null,
  topology = 'microstrip',
  widthMm,
  spacingMm = 0.127,
  gapMm = 0.15,
  solderMaskEnabled = true,
  mode = 'fast',
  calibrationOffsetPct = 0,
}) {
  if (!Number.isFinite(widthMm) || widthMm <= 0.01) {
    throw new Error('widthMm must be a positive number > 0.01 mm');
  }
  const st = resolveStackup(stackupId, customStackup);
  const fineStep = mode === 'signoff' ? 0.005 : 0.008;

  const isDiff = topology === 'diff_microstrip' || topology === 'diff_stripline';
  const isStrip = topology === 'stripline' || topology === 'diff_stripline';
  const isCpwg = topology === 'cpwg';

  if (isDiff && (!Number.isFinite(spacingMm) || spacingMm <= 0.01)) {
    throw new Error('spacingMm must be positive for differential topologies');
  }
  if (isCpwg && (!Number.isFinite(gapMm) || gapMm <= 0.01)) {
    throw new Error('gapMm must be positive for cpwg topology');
  }

  const h = st.pressedDielectricMm;
  const t = isStrip ? st.innerCopperMm : st.outerCopperMm;
  const erSub = isStrip ? st.coreDk : st.prepregDk;
  const etch = st.etchFactorMm;
  const wBot = widthMm;
  const wTop = Math.max(0.01, wBot - etch);
  const halfEtch = (wBot - wTop) / 2;

  const sm = st.solderMask;
  const useSm = solderMaskEnabled && !isStrip;
  const c1 = useSm ? sm.c1Mm : 0;
  const c2 = useSm ? sm.c2Mm : 0;
  const c3 = useSm ? sm.c3Mm : 0;
  const erMask = sm.erMask;

  // Trace horizontal coordinates in half-domain x >= 0
  // Single-ended / CPWG: trace occupies [0, w(y)/2]
  // Differential: right trace occupies [s/2 + taper(y), s/2 + wBot - taper(y)]
  const traceBoundsAtY = y => {
    const frac = Math.min(1, Math.max(0, (y - h) / t));
    const inset = halfEtch * frac;
    if (isDiff) {
      return { left: spacingMm / 2 + inset, right: spacingMm / 2 + wBot - inset };
    }
    return { left: 0, right: wBot / 2 - inset };
  };

  const xRightBot = isDiff ? spacingMm / 2 + wBot : wBot / 2;
  const xFineMax = isCpwg ? xRightBot + gapMm + 0.08 : xRightBot + Math.max(c3 + 0.04, 0.08);
  const xFineMin = isDiff ? Math.max(0, spacingMm / 2 - 0.04) : 0;
  const xMax = Math.max(xFineMax + 8 * h, xRightBot + 5 * wBot, 2.0);

  const h2 = isStrip ? (st.upperDielectricMm ?? h) : 0;
  const yMax = isStrip ? h + t + h2 : h + t + c2 + Math.max(8 * h, 5 * wBot, 1.8);

  const xAnchors = [0, xRightBot, xRightBot - halfEtch];
  if (isDiff) xAnchors.push(spacingMm / 2, spacingMm / 2 + halfEtch);
  if (useSm) xAnchors.push(xRightBot + c3);
  if (isCpwg) xAnchors.push(xRightBot + gapMm);

  const yAnchors = [0, h, h + t];
  if (useSm) yAnchors.push(h + c1, h + t + c2);
  if (isStrip) yAnchors.push(yMax);

  const yFineMin = Math.max(0, h - Math.min(h * 0.5, 0.06));
  const yFineMax = Math.min(yMax, h + t + (useSm ? Math.max(c1, c2) + 0.04 : 0.06));

  const xs = buildGradedAxis(xAnchors, xFineMin, xFineMax, fineStep, xMax);
  const ys = buildGradedAxis(yAnchors, yFineMin, yFineMax, fineStep, yMax);

  const nx = xs.length;
  const ny = ys.length;
  const cxCount = nx - 1;
  const cyCount = ny - 1;

  // Build permittivity cell maps: real dielectric vs vacuum
  const cellEpsDielectric = new Float64Array(cxCount * cyCount);
  const cellEpsAir = new Float64Array(cxCount * cyCount);
  cellEpsAir.fill(1);

  for (let cj = 0; cj < cyCount; cj++) {
    const cy = 0.5 * (ys[cj] + ys[cj + 1]);
    for (let ci = 0; ci < cxCount; ci++) {
      const cx = 0.5 * (xs[ci] + xs[ci + 1]);
      let er = 1;
      if (isStrip) {
        er = erSub;
      } else if (cy < h) {
        er = erSub;
      } else if (useSm) {
        // Polar Si9000 conformal solder mask model (C1 substrate, C2 copper top/sidewall, C3 gap):
        // - Over trace top: up to h + t + c2
        // - Within c2 horizontally of copper sidewall: conformal coat up to h + t + c2
        // - Between differential traces: up to h + c3 (with c2 sidewall coat next to trace)
        // - Over bare substrate: up to h + c1
        const bBot = traceBoundsAtY(h);
        const bTop = traceBoundsAtY(h + t);
        const inGap = isDiff && cx <= bBot.left;
        if (cx >= bTop.left && cx <= bTop.right) {
          if (cy <= h + t + c2) er = erMask;
        } else if (inGap) {
          const distToWall = bBot.left - cx;
          const capY = distToWall <= c2 ? h + t + c2 : h + c3;
          if (cy <= capY) er = erMask;
        } else {
          const distSide = cx > bBot.right ? cx - bBot.right : bBot.left - cx;
          const capY = distSide <= c2 ? h + t + c2 : h + c1;
          if (cy <= capY) er = erMask;
        }
      }
      cellEpsDielectric[cj * cxCount + ci] = er;
    }
  }

  const buildBoundaries = oddLeftDirichlet => {
    const isDirichlet = new Uint8Array(nx * ny);
    const dirichletVal = new Float64Array(nx * ny);

    // Bottom ground plane y = 0, far top y = yMax, and far right x = xMax (shielded far-field box >= 8h)
    for (let i = 0; i < nx; i++) {
      isDirichlet[i] = 1;
      dirichletVal[i] = 0;
      isDirichlet[(ny - 1) * nx + i] = 1;
      dirichletVal[(ny - 1) * nx + i] = 0;
    }
    for (let j = 0; j < ny; j++) {
      isDirichlet[j * nx + (nx - 1)] = 1;
      dirichletVal[j * nx + (nx - 1)] = 0;
    }
    // Odd symmetry Dirichlet V = 0 on x = 0
    if (oddLeftDirichlet) {
      for (let j = 0; j < ny; j++) {
        isDirichlet[j * nx] = 1;
        dirichletVal[j * nx] = 0;
      }
    }

    // Trace conductor (trapezoidal cross section) & CPWG coplanar ground
    const epsTol = 1e-6;
    for (let j = 0; j < ny; j++) {
      const y = ys[j];
      if (y < h - epsTol || y > h + t + epsTol) continue;
      const { left, right } = traceBoundsAtY(y);
      for (let i = 0; i < nx; i++) {
        const x = xs[i];
        if (x >= left - epsTol && x <= right + epsTol) {
          const idx = j * nx + i;
          isDirichlet[idx] = 1;
          dirichletVal[idx] = 1;
        } else if (isCpwg && x >= xRightBot + gapMm - epsTol) {
          const idx = j * nx + i;
          isDirichlet[idx] = 1;
          dirichletVal[idx] = 0;
        }
      }
    }
    return { isDirichlet, dirichletVal };
  };

  const scale = 1 + calibrationOffsetPct / 100;
  const closedRef = closedFormEstimate({ topology, widthMm, spacingMm, gapMm, stackup: st });

  if (!isDiff) {
    const { isDirichlet, dirichletVal } = buildBoundaries(false);
    const solD = solveHalfDomainCapacitance({ xs, ys, isDirichlet, dirichletVal, cellEps: cellEpsDielectric, leftSymmetry: 'neumann' });
    const sol0 = solveHalfDomainCapacitance({ xs, ys, isDirichlet, dirichletVal, cellEps: cellEpsAir, leftSymmetry: 'neumann', initV: solD.V });
    // Half-domain contains half of the single-ended trace -> double capacitance
    const C = 2 * solD.capPerMeter;
    const C0val = 2 * sol0.capPerMeter;
    const z0Raw = 1 / (C0 * Math.sqrt(C * C0val));
    const z0 = z0Raw * scale;
    const erEff = C / C0val;
    return {
      stackupId: st.id,
      snapshotDate: st.snapshotDate,
      topology,
      widthMm: Number(widthMm.toFixed(5)),
      widthMil: Number((widthMm / MIL_TO_MM).toFixed(3)),
      ...(isCpwg ? { gapMm: Number(gapMm.toFixed(5)), gapMil: Number((gapMm / MIL_TO_MM).toFixed(3)) } : {}),
      solderMaskEnabled: useSm,
      mode,
      fineStepMm: fineStep,
      grid: solD.grid,
      iterations: solD.iterations + sol0.iterations,
      z0Ohm: Number(z0.toFixed(2)),
      z0UncalibratedOhm: Number(z0Raw.toFixed(2)),
      erEff: Number(erEff.toFixed(4)),
      toleranceBandOhm: [Number((z0 * 0.9).toFixed(2)), Number((z0 * 1.1).toFixed(2))],
      closedFormRef: closedRef,
      calibrationOffsetPct,
      evidenceSource: 'tool',
    };
  }

  // Differential: solve odd (x=0 Dirichlet) and even (x=0 Neumann) modes on half-domain
  const oddB = buildBoundaries(true);
  const oddD = solveHalfDomainCapacitance({ xs, ys, ...oddB, cellEps: cellEpsDielectric, leftSymmetry: 'dirichlet' });
  const odd0 = solveHalfDomainCapacitance({ xs, ys, ...oddB, cellEps: cellEpsAir, leftSymmetry: 'dirichlet', initV: oddD.V });
  const zOddRaw = 1 / (C0 * Math.sqrt(oddD.capPerMeter * odd0.capPerMeter));
  const zDiffRaw = 2 * zOddRaw;
  const erEffOdd = oddD.capPerMeter / odd0.capPerMeter;

  const evenB = buildBoundaries(false);
  const evenD = solveHalfDomainCapacitance({ xs, ys, ...evenB, cellEps: cellEpsDielectric, leftSymmetry: 'neumann', initV: oddD.V });
  const even0 = solveHalfDomainCapacitance({ xs, ys, ...evenB, cellEps: cellEpsAir, leftSymmetry: 'neumann', initV: evenD.V });
  const zEvenRaw = 1 / (C0 * Math.sqrt(evenD.capPerMeter * even0.capPerMeter));

  const zDiff = zDiffRaw * scale;
  const zOdd = zOddRaw * scale;
  const zEven = zEvenRaw * scale;

  return {
    stackupId: st.id,
    snapshotDate: st.snapshotDate,
    topology,
    widthMm: Number(widthMm.toFixed(5)),
    widthMil: Number((widthMm / MIL_TO_MM).toFixed(3)),
    spacingMm: Number(spacingMm.toFixed(5)),
    spacingMil: Number((spacingMm / MIL_TO_MM).toFixed(3)),
    solderMaskEnabled: useSm,
    mode,
    fineStepMm: fineStep,
    grid: oddD.grid,
    iterations: oddD.iterations + odd0.iterations + evenD.iterations + even0.iterations,
    zDiffOhm: Number(zDiff.toFixed(2)),
    zDiffUncalibratedOhm: Number(zDiffRaw.toFixed(2)),
    zOddOhm: Number(zOdd.toFixed(2)),
    zEvenOhm: Number(zEven.toFixed(2)),
    zCommonOhm: Number((zEven / 2).toFixed(2)),
    erEffOdd: Number(erEffOdd.toFixed(4)),
    toleranceBandOhm: [Number((zDiff * 0.9).toFixed(2)), Number((zDiff * 1.1).toFixed(2))],
    closedFormRef: closedRef,
    calibrationOffsetPct,
    evidenceSource: 'tool',
  };
}

/** Synthesize trace width (mm) to hit targetOhm using closed-form seed + bounded secant method. */
export function synthesizeWidth({
  stackupId = 'JLC04161H-3313',
  stackup: customStackup = null,
  topology = 'microstrip',
  targetOhm,
  spacingMm = 0.127,
  gapMm = 0.15,
  solderMaskEnabled = true,
  mode = 'fast',
  calibrationOffsetPct = 0,
}) {
  if (!Number.isFinite(targetOhm) || targetOhm < 15 || targetOhm > 200) {
    throw new Error('targetOhm must be between 15 and 200 Ohm');
  }
  const st = resolveStackup(stackupId, customStackup);
  const isDiff = topology === 'diff_microstrip' || topology === 'diff_stripline';
  const evalZ = w => {
    const r = solveImpedance({
      stackupId,
      stackup: customStackup,
      topology,
      widthMm: w,
      spacingMm,
      gapMm,
      solderMaskEnabled,
      mode,
      calibrationOffsetPct,
    });
    return { z: isDiff ? r.zDiffOhm : r.z0Ohm, result: r };
  };

  // Bisect closed-form for accurate initial seed w0
  let lo = 0.05, hi = 2.0;
  for (let k = 0; k < 20; k++) {
    const mid = 0.5 * (lo + hi);
    const cf = closedFormEstimate({ topology, widthMm: mid, spacingMm, gapMm, stackup: st });
    const zCf = isDiff ? cf.zDiffOhm : cf.z0Ohm;
    if (zCf > targetOhm) lo = mid;
    else hi = mid;
  }
  let w0 = Math.max(0.06, Math.min(1.5, 0.5 * (lo + hi)));
  let f0 = evalZ(w0);
  if (Math.abs(f0.z - targetOhm) <= 0.15) {
    return { ...f0.result, synthesized: true, targetOhm, secantSteps: 1 };
  }

  // Second point: shift in the direction of targetOhm
  let w1 = Math.max(0.05, Math.min(1.8, f0.z > targetOhm ? w0 * 1.12 : w0 * 0.88));
  let f1 = evalZ(w1);
  let best = Math.abs(f1.z - targetOhm) < Math.abs(f0.z - targetOhm) ? f1 : f0;
  let steps = 2;

  for (let k = 0; k < 6; k++) {
    if (Math.abs(f1.z - targetOhm) <= 0.15) break;
    const denom = f1.z - f0.z;
    if (Math.abs(denom) < 1e-4) break;
    let wNext = w1 - ((f1.z - targetOhm) * (w1 - w0)) / denom;
    wNext = Math.max(0.05, Math.min(2.0, wNext));
    if (Math.abs(wNext - w1) < 1e-4) break;
    const fNext = evalZ(wNext);
    steps++;
    if (Math.abs(fNext.z - targetOhm) < Math.abs(best.z - targetOhm)) best = fNext;
    w0 = w1;
    f0 = f1;
    w1 = wNext;
    f1 = fNext;
  }

  return { ...best.result, synthesized: true, targetOhm, secantSteps: steps };
}
