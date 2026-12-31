#!/usr/bin/env bash
# est_minutes=10 needs=model platform=linux scope=platform-specific kit=none tools=cargo
# covers: an OCR model or PDFium that does not load stops the OCR worker before the document starts.
# RAGON_DOCS_LIB_DIR (PDFium, ONNX Runtime, Tesseract) and RAGON_DOCS_OCR_DIR (the OCR models) name the
# installed copies, else those of this user's installation are read; without them the run fails.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6272 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
data=$HOME/.local/share/dreamference/ragon
export RAGON_DOCS_LIB_DIR=${RAGON_DOCS_LIB_DIR:-$data/lib/ragon-docs}
export RAGON_DOCS_OCR_DIR=${RAGON_DOCS_OCR_DIR:-$data/models/rapidocr-3.9.2}
for needed in "$RAGON_DOCS_LIB_DIR/libonnxruntime.so" "$RAGON_DOCS_OCR_DIR/PP-OCRv6_rec_small.onnx"; do
    [[ -f $needed ]] || { printf 'not installed: %s\n' "$needed"; exit 1; }
done
copy_source ragon-docs-rs ragon-code-rs ragon-rs
rm -- "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target}
for name in ocr::worker::tests::an_ocr_engine_that_does_not_load_leaves_scans_waiting \
    ocr::worker::tests::unavailable_pdfium_leaves_documents_waiting \
    ocr::worker::tests::detector_removed_after_start_leaves_the_scan_waiting; do
    cargo test --manifest-path "$fixture/source/ragon-docs-rs/Cargo.toml" --locked --lib \
        -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact --show-output 2>&1 | tee "$RUN_EVIDENCE/6272.log"
    expect_cargo_pass "$RUN_EVIDENCE/6272.log" "$name"
    if grep -q '^skipped:' "$RUN_EVIDENCE/6272.log"; then exit 1; fi
done
finish_run
