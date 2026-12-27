#!/usr/bin/env bash
# Build isolated advisors from the engine pinned by the product. Production builds never read this kit.
# build ENGINE NEW_DIR
# plan|run BUILD_DIR BITS CHECKPOINT OUT_DIR
# grade BUILD_DIR BITS CHECKPOINT STOCK_PAIR_BINARY BASELINE_JSONL CANDIDATE_JSONL NEW_DIR
set -euo pipefail
kit=$(cd "$(dirname "$0")" && pwd)
pin=b11663e0595daa3c800d19c55078340ab1613a17
case ${1:-} in
  build)
    [[ $# == 3 ]]
    mkdir -- "$3"
    root=$(realpath "$3")
    mkdir "$root/source"
    git -C "$2" archive "$pin" | tar -xf - -C "$root/source"
    (cd "$root/source" && patch --batch --fuzz=0 -p1 < "$kit/resident.patch")
    cp "$kit/expert_tile.hpp" "$root/source/src/core/glm53/"
    for bits in 2 3 4; do
      cmake -S "$root/source" -B "$root/$bits" -DRAGON_SERVE_MINI_HTTP=ON \
        "-DCMAKE_CUDA_FLAGS=-DADVISOR_STUDY_BITS=$bits" -DCMAKE_BUILD_TYPE=Release
      cmake --build "$root/$bits" --parallel 2 --target ragon-glm53-pair
    done
    ;;
  plan|run)
    [[ $# == 5 && $3 =~ ^[234]$ ]]
    root=$(realpath "$2")
    bin="$root/$3/ragon-glm53-pair"
    ckpt=$(realpath "$4")
    mkdir -- "$5"
    out=$(realpath "$5")
    args=(--ckpt "$ckpt" --stage 0 --layers 0-44 --weights bf16 --max-chunk 512 --max-context 65536)
    # The native plan includes the session, scratch and load peak. Its exit 75 is a refused fit.
    sha256sum "$bin" > "$out/build.sha256"
    awk '/^(MemTotal|MemAvailable):/' /proc/meminfo > "$out/memory-kib.txt"
    "$bin" "${args[@]}" --tokens 1 --max-new 1 --preflight-only > "$out/plan.log" 2>&1 || {
      rc=$?; cat "$out/plan.log" >&2; exit "$rc"
    }
    cat "$out/plan.log"
    if [[ $1 == run ]]; then
      "$bin" "${args[@]}" --prompts "$root/source/tests/glm53/ref/prompts.jsonl" \
        --tokenizer "$ckpt/tokenizer.json" --efforts low,high --out "$out/answers.jsonl" \
        > "$out/decode.log" 2>&1
    fi
    ;;
  grade)
    [[ $# == 8 && $3 =~ ^[23]$ ]]
    root=$(realpath "$2")
    ref="$root/source/tests/glm53/ref"
    mkdir -- "$8"
    out=$(realpath "$8")
    agreement=0
    python3 "$kit/paired.py" "$ref/prompts.jsonl" "$5" "$6" "$root/$3/ragon-glm53-pair" "$7" \
      | tee "$out/paired.txt" || agreement=$?
    if [[ $agreement != 0 && $agreement != 3 ]]; then exit "$agreement"; fi
    status=0
    for arm in baseline candidate; do
      answers=$6
      if [[ $arm == candidate ]]; then answers=$7; fi
      python3 "$root/source/tests/tools/glm53_ref/compare.py" --cross-provider \
        --refs "$ref/rented.jsonl.gz" --tokenizer "$4/tokenizer.json" \
        --engine "$answers" --json "$out/$arm.jsonl" > "$out/$arm.log" || status=1
      tail -n 8 "$out/$arm.log"
    done
    if [[ $status != 0 ]]; then exit "$status"; fi
    if [[ $agreement == 3 ]]; then
      echo "OPEN: changed answers require the advisor paired quality night and f5x adjudication."
      exit 3
    fi
    echo "Both automated screens passed. Answers match the stock pair on both efforts."
    ;;
  *) echo "usage: study.sh {build|plan|run|grade} (arguments at top of script)" >&2; exit 2 ;;
esac
