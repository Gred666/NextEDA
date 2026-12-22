// Linear regulator thermal arithmetic: P = (Vin - Vout) * Iout, Tj = Ta + P * phiJA.
export function dissipationW(vin, vout, iout) {
  return round((vin - vout) * iout);
}

export function junctionC(ambientC, powerW, phiJaCPerW) {
  return round(ambientC + powerW * phiJaCPerW);
}

/** Largest load current that keeps Tj at or below `tjMaxC`. */
export function maxCurrentA(vin, vout, ambientC, phiJaCPerW, tjMaxC) {
  return round((tjMaxC - ambientC) / phiJaCPerW / (vin - vout), 3);
}

function round(x, digits = 6) {
  return Number(x.toFixed(digits));
}
