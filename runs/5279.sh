#!/usr/bin/env bash
# est_minutes=8 needs=none platform=mac scope=platform-specific kit=none tools=python3.11,zstd
# covers: #5279, the macOS 12 deployment target and bundled runtime imports
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5279 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]]

cd "$RUN_REPO"
target=aarch64-apple-darwin
export RAGON_DESK_CACHE="$fixture/cache"
PYTHONPATH="$RUN_REPO/scripts" "${RUN_PYTHON:-python3}" - "$target" "$fixture" <<'PY'
import json
import os
import sys
from pathlib import Path

from build_desk_bundle import DESK_ENV, Source, extract_archive

target, fixture = sys.argv[1:]
source = Source(None, Path(os.environ["RAGON_DESK_CACHE"]))
for runtime in ("cpython", "node"):
    manifest = json.loads((DESK_ENV / "pins" / f"{runtime}.json").read_text())
    pin = manifest["archives"][target]
    archive = source.archive(pin["url"], pin["sha256"])
    extract_archive(archive, Path(fixture) / runtime)
PY
export PATH="$fixture/node/bin:$PATH"
build_python="$fixture/cpython/bin/python3"
"$build_python" scripts/build_desk_bundle.py --target "$target" --out "$fixture/out"

mkdir "$fixture/unpacked"
zstd -dc "$fixture/out/ragon-desk-$target.tar.zst" | tar -xf - -C "$fixture/unpacked"
desk="$fixture/unpacked"
PYTHONPATH="$RUN_REPO/scripts" "$build_python" - "$desk" <<'PY'
import sys
from pathlib import Path

from build_desk_bundle import verify_macos_floor

count = verify_macos_floor(Path(sys.argv[1]))
print(f"Mach-O floor passed: {count} files at macOS 12.0 or lower")
PY

"$build_python" -m pip --python "$desk/python/bin/python3" check

"$desk/python/bin/python3" -I - <<'PY'
import importlib

modules = (
    "cffi", "charset_normalizer", "contourpy", "cryptography", "cycler",
    "et_xmlfile", "fontTools", "kiwisolver", "lxml.etree", "matplotlib._path",
    "numpy.linalg", "openpyxl", "packaging", "pandas", "pdf2image",
    "pdfminer", "pdfplumber", "PIL.Image", "pycparser", "pyparsing", "pypdf",
    "pypdfium2", "dateutil", "docx", "pptx", "reportlab",
    "typing_extensions", "tzdata", "xlsxwriter",
)
for module in modules:
    importlib.import_module(module)
import io
import numpy as np
import pdfplumber
import pypdfium2

assert np.allclose(np.linalg.svd(np.eye(2), compute_uv=False), [1.0, 1.0])
doc = pypdfium2.PdfDocument.new()
page = doc.new_page(72, 72)
page.close()
buffer = io.BytesIO()
doc.save(buffer)
doc.close()
buffer.seek(0)
with pdfplumber.open(buffer) as pdf:
    assert len(pdf.pages) == 1
print(f"Python imports passed: {len(modules)} pinned distributions")
PY

"$desk/node/bin/node" - "$desk/node/package.json" <<'JS'
const { createRequire } = require('node:module');
const load = createRequire(process.argv[2]);
const packages = ['fontkit', 'linebreak', 'mathjax-full/js/mathjax.js', 'pptxgenjs', 'prismjs', 'skia-canvas'];
for (const name of packages) load(name);
new (load('skia-canvas').Canvas)(1, 1).getContext('2d');
console.log(`Node imports passed: ${packages.length} direct packages and native Skia`);
JS
finish_run
