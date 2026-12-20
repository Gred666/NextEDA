# NextEDA ngspice Simulation Plugin (`nexteda.sim-ngspice`)

Layer 2 standard MCP process plugin (`kind: "process"`, `license: "Apache-2.0"`, zero network crates) that isolates external `ngspice` batch simulation behind strict static SPICE security checks, timeout/kill recovery, honest `modelTier` / `unverified` verdict rules, and host-managed `run-dir` artifacts.

## Process Isolation & Licensing Notice

- `nexteda-ngspice` itself is licensed under **Apache-2.0** and never links against `libngspice`.
- External `ngspice` binaries (core Modified BSD-3 with LGPLv2 KLU/numparam, MPLv2.0 OSDI, and GPLv2+ `xspice/icm/table`) are invoked strictly as separate batch child processes (`ngspice -b -n`).
- When bundled in official NextEDA Windows releases, the minimal `ngspice` runtime omits CC-BY-SA manuals/examples, ships `COPYING` verbatim, and publishes the corresponding upstream `ngspice` source tarball alongside the same GitHub Release.

## Security & Provenance Boundaries

- **Binary Hijack Defense**: discovers `ngspice` in strict priority order (`<host_exe_dir>/ngspice/bin` -> Windows standard install dirs -> absolute `PATH` entries), explicitly excluding relative `PATH` entries, `cwd`, and project directories.
- **Static SPICE Security Pre-Check**: blocks `.control` command execution (`shell`, `!`, `system`, `sysinfo`, `cd`, `rusage`, external `source`), path-traversing `.include`/`.lib`/`wrdata`/`write`, and encrypted vendor SPICE models (`*BEGIN_ENCRYPT`/`.prot` -> `encrypted_vendor_model` / `unverified`).
- **Honest Verdicts**: behavioral models (`behavioral_switching`, `behavioral_average`) or missing user thresholds always return `verdict: "unverified"` with explicit `limitations[]`, never `"pass"`.
