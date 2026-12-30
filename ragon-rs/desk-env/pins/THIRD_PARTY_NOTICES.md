# Desk environment third-party notices

This document ships in the desk archive. It lists the licences of the pinned
Python wheels and Node assets, and the two bundled components that are
approved exceptions to the no-copyleft rule.

## The rule

The desk environment ships no copyleft library. Every Python distribution
pinned in `python-<target>.txt` and every Node package in `package-lock.json`
uses a permissive licence: 0BSD, Apache-2.0, BSD-2-Clause, BSD-3-Clause,
CC0-1.0, ISC, MIT, MIT-0, MIT-CMU, PSF-2.0, Zlib, or the Matplotlib licence.
Node itself is MIT. The dual-licensed `jszip` package is used under its MIT
option. `tests/test_desk_pins.py` enforces this and fails closed.

## Approved bundled copyleft component exceptions

The owner ruled on 2026-12-07 that NumPy and ReportLab may be bundled, with
the components below listed here as explicit exceptions. The rule stands for
everything else. Each exception is recorded in `wheel-bundles.json` with the
status `approved_exception`, keyed by the wheel's SHA-256.

### NumPy 2.5.5

Licence of the distribution: BSD-3-Clause AND 0BSD AND MIT AND Zlib AND CC0-1.0.

Excepted component: the GCC runtime library (`libgfortran`, `libquadmath`,
`libgcc`) linked into the bundled OpenBLAS. Licence of the component:
`GPL-3.0-or-later WITH GCC-exception-3.1`.

Affected wheels:

| Target | SHA-256 |
| --- | --- |
| aarch64-apple-darwin | b96e9ee49ccbdb5676359f852a4497f7a9c5df6c377d8877f5330d6fd3ff42e4 |
| x86_64-apple-darwin | 7da9a248f149cfbb220c6da964a59c8d051d516704f7758acfb81eb382a05d97 |
| aarch64-unknown-linux-gnu | a0750f2156d53446caca85663d0b65d67214e1664b9050454a731ea1418d176a |
| x86_64-unknown-linux-gnu | 704d819265e5d1064d932968e9ee85fff2103ccc78c05b878c06943ba27b8507 |
| x86_64-pc-windows-msvc | 919eb420662b0b4ba34889df503f3d5329775b0c1d5f7e5f5af4fba8315b1e30 |

### ReportLab 5.1.2

Licence of the distribution: BSD-3-Clause.

Excepted component: seven DarkGarden Type 1 font files (`DarkGarden*`: the
font binaries, their AFM metrics and the source). Licence of the component:
`GPL-2.0-or-later with a document-embedding exception` (the
exception lets documents embed the fonts). The wheel also
carries permissive Bitstream Vera and Calligrapher font notices.

Affected wheel on all five targets: `reportlab-5.1.2-py3-none-any.whl`,
SHA-256 8ec602de18aff4db94f3b5846f877e66edbcb42969c4100b2ae5dd69a7f3e84e.
