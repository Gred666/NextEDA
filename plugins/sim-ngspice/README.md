# ngspice simulation (`nexteda.sim-ngspice`)

Simulates circuits with the ngspice on your computer. The plugin is WebAssembly: it sees copies of the netlists and models a call names and its run directory, nothing else, and the host runs ngspice for it.

## Licences

- The plugin is Apache-2.0 and never links against `libngspice`.
- ngspice (Modified BSD-3, with LGPLv2 KLU/numparam, MPLv2.0 OSDI and GPLv2+ `xspice/icm/table`) runs as a program of its own (`ngspice -b -n`). The Windows installer brings a minimal one with `COPYING` and without the CC-BY-SA manual; its source archive is attached to the same release.

## What it checks first

- ngspice runs as you, and a netlist is a script to it. Netlists and models that run commands (`shell`, `!`, `system`, `source`, ...), write outside the run directory or are encrypted (`*BEGIN_ENCRYPT`, `.prot`) are refused before anything runs.
- ngspice reads only copies of the files in `modelPaths`, the ones that were checked. An `.include` finds them by file name.
- With behavioural models or missing thresholds the verdict is `unverified` with `limitations[]`, never `pass`.
