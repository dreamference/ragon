# Desk toolchain pins

`python-<target>.txt` pins one CPython 3.12 wheel per distribution. The
release build can use `pip download --require-hashes --only-binary=:all:`
with the file for its target, then install from the downloaded wheelhouse
with `--no-index --require-hashes`. The chosen wheels use glibc 2.28 as the
Linux compatibility baseline and macOS 12.0 for the macOS targets. The bundle build checks the deployment
target of every Mach-O slice, including Node and native npm modules.
Mac pins use pypdfium2 5.11.0 because later wheels through 5.15.2 require
macOS 13 or later. pdfplumber 0.11.10 is the nearest compatible
version because 0.11.11 requires pypdfium2 5.15.2 or newer.
The Windows preview includes only x86-64. The Windows arm64 release target
is outside the desk asset matrix.
Use the same requirements files to get the distribution names for the
desk `pip` and `uv` stand-ins. Treat names case-insensitively and
normalize runs of `-`, `_` and `.` to a single hyphen.

The seven dependencies beyond §4.1 are `cffi`, `charset-normalizer`,
`cryptography`, `et-xmlfile`, `olefile`, `pycparser`, and
`typing-extensions`.
Intel macOS uses `cryptography` 48.0.1 because 51.0.0 has no compatible
wheel. The other targets use 51.0.0. License comments record the Python
distribution licenses from wheel metadata or license files.
`wheel-bundles.json` records the separately checked NumPy and ReportLab
wheel contents by SHA-256. A `pending` or unknown status fails the pin
test, so the release stays fail-closed.

The selected NumPy wheels bundle the GCC runtime in OpenBLAS
(`GPL-3.0-or-later WITH GCC-exception-3.1`). The ReportLab wheel on all five targets includes
seven DarkGarden font files under GPL-2.0-or-later with a
document-embedding exception. The owner ruled on 2026-12-07 that these
components are approved exceptions to the no-copyleft rule, recorded as
`approved_exception` and listed with their licences and excepted parts in
`THIRD_PARTY_NOTICES.md`, which the desk archive ships. The rule stands for
everything else, and only NumPy and ReportLab may carry that status.
[NumPy wheel artifacts](https://pypi.org/project/numpy/2.5.5/#files),
[ReportLab wheel artifact](https://pypi.org/project/reportlab/5.1.2/#files).

`node.json` pins Node 24.x LTS on Linux and Windows. The macOS archives
use Node 22.x LTS, whose official binaries target macOS 11.0. The file
records the publisher's SHA-256 manifests. Use `npm ci --ignore-scripts`
with `package.json` and `package-lock.json` in the same directory.
Keep optional dependencies enabled so the matching native `@skia-canvas`
package is installed from its integrity-checked registry tarball. Use the
MIT option for the dual-licensed `jszip` dependency and keep its license
notice in the release bundle. Keep the upstream license notices from all
archives and packages, and ship `THIRD_PARTY_NOTICES.md` with them.

## Public slides package loading

The [bundled helpers](https://github.com/openai/skills/tree/e6afb0d74cc75d220df2faf3dd6c635c2dc6a108/skills/.curated/slides/assets/pptxgenjs_helpers) use CommonJS `require()` for packages and require sibling helpers by relative path.
The skill copies that helper directory beside the deck script, and the deck can use `require("pptxgenjs")`.
Set `NODE_PATH` to the desk pack's absolute `node_modules` path in the wrapper. CommonJS resolves the bare and deep package imports through it.
ES-module `import` ignores `NODE_PATH`. The public helpers need no ESM package link. [Node module resolution](https://nodejs.org/docs/latest-v24.x/api/modules.html#loading-from-the-global-folders)

## Upstream re-check

Checked on 2026-12-03. The spec cited moving branches for the public catalogue
and plugin tree. The links below identify the snapshots checked.

| Row | Spec finding | Re-check |
| --- | --- | --- |
| U1 | Public catalogue deprecated and directs readers to plugins. | Confirmed. The notice still opens the [catalogue README](https://github.com/openai/skills/blob/49f948faa9258a0c61caceaf225e179651397431/README.md). |
| U2 | Public PDF skill live, Apache-2.0, with its documented directories and PNG check. | Confirmed. The main copy's skill, agent metadata and license match the installed copy byte for byte. [PDF tree](https://github.com/openai/skills/tree/49f948faa9258a0c61caceaf225e179651397431/skills/.curated/pdf) |
| U3 | Document skill removed May 1, with its last text and Apache-2.0 license at `45d05d75`. | Confirmed. The pinned tree is the removal commit's parent. [Last tree](https://github.com/openai/skills/tree/45d05d75363abf13f99d09e899d61e07b8010685/skills/.curated/doc), [removal](https://github.com/openai/skills/commit/228962adea8205e27e5381ff07929623be83ccb2) |
| U4 | Spreadsheet skill removed April 16, with its last text at `e6afb0d7`. | Confirmed, including the formulas to avoid and its Python and rendering tools. The pinned tree includes Apache-2.0. [Last tree](https://github.com/openai/skills/tree/e6afb0d74cc75d220df2faf3dd6c635c2dc6a108/skills/.curated/spreadsheet), [removal](https://github.com/openai/skills/commit/fdf90d652aea00d3fa57803a348744b1d7670fcb) |
| U5 | Slides removed with spreadsheet, with Node helpers and Python inspection scripts at `e6afb0d7`. | Confirmed, including the package loading above, the rendering and overflow/font scripts, and Apache-2.0. [Last tree](https://github.com/openai/skills/tree/e6afb0d74cc75d220df2faf3dd6c635c2dc6a108/skills/.curated/slides), [removal](https://github.com/openai/skills/commit/fdf90d652aea00d3fa57803a348744b1d7670fcb) |
| U6 | All four have the named display labels, descriptions, icons and default prompts. | Confirmed in the four trees above. PDF has only `icon_large`. |
| U7 | Three Python skills fall back from `uv pip install` and give package-manager instructions for the renderers they need. | Confirmed in PDF, doc and spreadsheet. The fallback is `python3 -m pip install`. PDF lists Poppler. Doc and spreadsheet list both renderers. |
| U8 | Pinned installer defaults to the curated directory, with no experimental directory on catalogue main. | Confirmed. The installer and catalogue README still refer to that absent directory. [Pinned installer](https://github.com/openai/codex/blob/064c6b8c737f5b41d171fdda80bd9ef10ad06eb3/codex-rs/skills/src/assets/samples/skill-installer/SKILL.md), [main tree](https://github.com/openai/skills/tree/49f948faa9258a0c61caceaf225e179651397431/skills) |
| U9–U10 | Current docs describe the context budget, description shortening and agent metadata keys. | Confirmed in the [skills docs](https://developers.openai.com/codex/skills). The docs and the pinned runtime remain separate sources for context-budget behavior. |
| U11 | Reports describe the in-product marketplace and office plugin names. | User reports still support the marketplace, four office plugin names and the `documents:documents` naming. The live Excel plugin remains unverified. [#26962](https://github.com/openai/codex/issues/26962), [#28889](https://github.com/openai/codex/issues/28889), [#19957](https://github.com/openai/codex/issues/19957), [#21425](https://github.com/openai/codex/issues/21425) |
| U12 | Reports describe renderers, a JavaScript artifact library, and changing skill descriptions. | Still unverified. One report identifies the presentations dependency. Another reports that a Windows build lacks the bundled renderer the document skill expects. The spreadsheet internals and PDF lineage/forms remain unverified. [#46860](https://github.com/openai/codex/issues/46860), [#42183](https://github.com/openai/codex/issues/42183), [#30792](https://github.com/openai/codex/issues/30792), [#19957](https://github.com/openai/codex/issues/19957) |
| U13 | The in-product office plugins are absent from the public plugin repository. | Confirmed for the checked [plugin tree](https://github.com/openai/plugins/tree/981b02c0c44058b595f3b4180002c3ae3c806d40). |
| U14 | No published license found for the in-product office plugins. | Still unverified. The cited issue discusses document guidance and does not establish licensing. [#45288](https://github.com/openai/codex/issues/45288) |
| U15 | Vendor documents a Work experience for everyday work. | Confirmed. [Get started with Work](https://developers.openai.com/codex/get-started-with-work) |
