"""Independent references for #165. Only synthetic data, no EDA connection."""

import io
import subprocess
import sys
import zipfile

import rfc8785
from gerbonara import ExcellonFile, GerberFile
from gerbonara.ipc356 import Netlist

for value in [{'b': 1, 'a': 2}, -0.0, 1e-7, {'\ue000': 1, '😀': 2}, 9007199254740993]:
    try:
        print(rfc8785.dumps(value))
    except rfc8785.IntegerDomainError as exc:
        print(exc)

# Match nexteda-eda/src/export.rs::tests::gerber, including the empty top layer.
buffer = io.BytesIO()
with zipfile.ZipFile(buffer, 'w') as archive:
    archive.writestr('Gerber_TopLayer.GTL', '%FSLAX46Y46*%\nM02*\n')
    archive.writestr('Drill_PTH_Through_Via.DRL',
                     'M48\nMETRIC\nT01C0.3048\n%\nT01\nX2.5400Y-5.0800\nM30\n')
with zipfile.ZipFile(buffer) as archive:
    top = GerberFile.from_string(archive.read('Gerber_TopLayer.GTL').decode())
    holes = ExcellonFile.from_string(archive.read('Drill_PTH_Through_Via.DRL').decode())
    print('top objects:', len(top.objects), 'drills:',
          [(d.x, d.y, d.aperture.diameter) for d in holes.objects])

# Separate electrical reference; never infer copper connectivity from this file alone.
for second in ['M0_LINK', 'OTHER']:
    rows = ['P  UNITS CUST 1']
    for net, ref, pin, x in [('M0_LINK', 'R1', 2, 1000), (second, 'R2', 1, 2000)]:
        rows.append(f'327{net:17}{ref:6}-{pin:4}       A01X{x:+07}Y+000000X1000Y1000R000 S0')
    records = Netlist.from_string('\n'.join([*rows, '999', '']), filename='demo.ipc').test_records
    print('IPC:', [(r.ref_des, r.pin, r.net_name, r.pin_num) for r in records])

# As in process.rs::tests::timeout_is_recorded_as_unknown: direct child, not service.
try:
    subprocess.run([sys.executable, '-I', '-c', 'import time; time.sleep(3)'],
                   timeout=0.05, check=True)
except subprocess.TimeoutExpired:
    print('subprocess: timeout')
else:
    raise AssertionError('unexpected completion')
