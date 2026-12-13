"""Isolated D35 study. All dimensions are ratios to the substrate height, not a fab stack."""

from itertools import pairwise
from math import isfinite, sqrt

import numpy as np
from scipy.constants import c, epsilon_0
from skfem import Basis, ElementQuad1, MeshQuad, condense, solve
from skfem.models.poisson import laplace
from skrf.media.mline import MLine


def grid(n, *edges):
    # Cluster nodes on both sides of each metal edge and at the dielectric interface.
    t = (1 - np.cos(np.linspace(0, np.pi, n + 1))) / 2
    parts = [a + (b - a) * t[1:-1] for a, b in pairwise(edges)]
    return np.sort(np.concatenate([edges, *parts]))


def impedance(width, dk, n, box, *, gap=None, wall=False, plates=False, foil=0, coat=0):
    if not all(v is not None and isfinite(v) and v > 0 for v in (width, dk, box)):
        raise ValueError("missing or invalid cross-section")
    # Half domain: single trace has a mirror plane, differential pair has a virtual ground.
    if plates:
        x, y = grid(n, 0, width / 2), grid(n, -1, 0)
        lo, hi = 0, width / 2
    else:
        y = grid(n, *sorted({-1, 0, foil, foil + coat, 1, box}))
        lo, hi = (0, width / 2) if gap is None else (gap / 2, gap / 2 + width)
        x = grid(n, *sorted({0, lo, hi, hi + 1, box}))
    basis = Basis(MeshQuad.init_tensor(x, y), ElementQuad1())
    px, py = basis.doflocs
    metal = (py >= 0) & (py <= foil) & (px >= lo) & (px <= hi)
    ground = py == -1
    if gap is not None:
        ground |= px == 0
    if wall:
        ground |= (px == box) | (py == box)
    fixed = np.flatnonzero(metal | ground)
    vacuum = laplace.assemble(basis)
    dielectric = basis.mesh.elements_satisfying(lambda p: p[1] < 0)
    substrate = laplace.assemble(basis.with_elements(dielectric))

    def capacitance(matrix):
        v = solve(*condense(matrix, np.zeros(basis.N), x=metal.astype(float), D=fixed))
        # 1 V excitation: C = 2 * field energy. Mirror only for a single trace.
        return epsilon_0 * float(v @ (matrix @ v)) * (2 if gap is None else 1)

    c0 = capacitance(vacuum)
    material = vacuum + (dk - 1) * substrate
    if coat:
        # Synthetic flat overcoat with Dk 3.8, filling the gaps up to foil + coat.
        mask = basis.mesh.elements_satisfying(
            lambda p: (p[1] > 0) & (p[1] < foil + coat)
        )
        material += 2.8 * laplace.assemble(basis.with_elements(mask))
    loaded = capacitance(material)
    z = 1 / (c * sqrt(c0 * loaded))
    return z if gap is None else 2 * z  # differential = twice the odd-mode impedance


def closed(width, dk, model, foil):
    # Use the quasi-static method directly, not a lossy frequency sweep.
    h = 1e-4
    z, _, _ = MLine().analyse_quasi_static(dk, width * h, h, foil * h, model)
    return float(z)


def main():
    try:
        impedance(2, None, 12, 32)
    except ValueError as error:
        assert str(error) == "missing or invalid cross-section"
    else:
        raise AssertionError("silently supplied a missing dielectric constant")
    # Exact uniform parallel plates: no fringing with insulating sides.
    for width, dk in [(1, 1), (2, 4), (4, 9)]:
        exact = 1 / (epsilon_0 * c * width * sqrt(dk))
        result = impedance(width, dk, 12, 32, plates=True)
        assert abs(result / exact - 1) < 1e-9
    # Widely separated lines should approach twice the single-ended impedance.
    single = impedance(2, 4, 32, 64)
    distant = impedance(2, 4, 32, 64, gap=20)
    assert abs(distant / (2 * single) - 1) < 0.01
    print("w/h dk gap/h foil/h coat/h FEM12 FEM24 FEM48 wall48 box64 HJ Wheeler (ohm)")
    for width, dk, gap, foil, coat in [
        (0.5, 4, None, 0, 0),
        (2, 4, None, 0, 0),
        (4, 4, None, 0, 0),
        (2, 2, None, 0, 0),
        (2, 6, None, 0, 0),
        (2, 4, 0.5, 0, 0),
        (2, 4, 1, 0, 0),
        (2, 4, 3, 0, 0),
        (2, 4, None, 0.35, 0),
        (2, 4, None, 0.35, 0.15),
        (2, 4, 1, 0.35, 0),
        (2, 4, 1, 0.35, 0.15),
    ]:
        section = {"gap": gap, "foil": foil, "coat": coat}
        values = [impedance(width, dk, n, 32, **section) for n in (12, 24, 48)]
        values.append(impedance(width, dk, 48, 32, wall=True, **section))
        values.append(impedance(width, dk, 48, 64, **section))
        assert all(isfinite(z) and z > 0 for z in values)
        assert max(abs(z / values[2] - 1) for z in values[1:]) < 0.005
        if gap is None and not coat:
            for model in ("hammerstadjensen", "wheeler"):
                z = closed(width, dk, model, foil)
                assert isfinite(z) and z > 0
                values.append(z)
        print(width, dk, gap, foil, coat, *(f"{z:.5f}" for z in values), flush=True)


if __name__ == "__main__":
    main()
