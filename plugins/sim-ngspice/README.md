# ngspice simulation (`nexteda.sim-ngspice`)

Simulates circuits with the ngspice on your computer. The plugin is WebAssembly: it sees copies of the netlists and models a call names and its run directory, nothing else, and the host runs ngspice for it.

## Licences

- The plugin is Apache-2.0 and never links against `libngspice`.
- ngspice (Modified BSD-3, with LGPLv2 KLU/numparam, MPLv2.0 OSDI and GPLv2+ `xspice/icm/table`) runs as a program of its own (`ngspice -b -n`). The Windows installer brings a minimal one with `COPYING` and without the CC-BY-SA manual; its source archive is attached to the same release.

## What it checks first

- ngspice runs as you, and a netlist is a script to it. So it never gets a netlist or model as it came: the plugin writes them anew with only the cards, model types and control commands it knows to compute. Anything else is refused before anything runs, and the error says what is allowed. Encrypted models (`*BEGIN_ENCRYPT`, `.prot`) are refused too.
- In `.control`, compare with `gt`, `lt`, `ge`, `le`, `ne`; `>` would write a file. `$name` works for the variable of a `foreach`, `$&name` for a vector.
- ngspice reads only copies of the files in `modelPaths`. An `.include` finds them by file name.
- What `ngspice_run` measures is as good as the netlist it is given, so NextEDA shows a conclusion from it as checked by the assistant's own script.
- With behavioural models or missing thresholds the verdict is `unverified` with `limitations[]`, never `pass`.
