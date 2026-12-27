#!/usr/bin/env bash
# Build isolated advisors from the engine pinned by the product. Production builds never read this kit.
# build ENGINE NEW_DIR
# kernels BUILD_DIR NEW_DIR   (needs a GPU, no weights; exit 6: a packed kernel is wrong, so measure nothing with it)
# plan BUILD_DIR BITS WEIGHTS CHECKPOINT NEW_DIR   (WEIGHTS: bf16, or w8 for the engine's 8-bit form of the other matrices)
# run BUILD_DIR BITS WEIGHTS CHECKPOINT OUT_DIR MAX_SECONDS   (exit 4: answers are left; repeat the command to go on)
# grade BUILD_DIR BITS CHECKPOINT BASELINE_JSONL CANDIDATE_JSONL NEW_DIR
set -euo pipefail
kit=$(cd "$(dirname "$0")" && pwd)
pin=b11663e0595daa3c800d19c55078340ab1613a17
case ${1:-} in
  build)
    [[ $# == 3 ]]
    mkdir -- "$3"
    root=$(realpath "$3")
    for tree in stock source; do
      mkdir "$root/$tree"
      git -C "$2" archive "$pin" | tar -xf - -C "$root/$tree"
      cp "$kit/expert_tile.hpp" "$kit/kernel_check.cu" "$root/$tree/src/core/glm53/"
      cat "$kit/kernel_check.cmake" >> "$root/$tree/CMakeLists.txt"
    done
    (cd "$root/source" && patch --batch --fuzz=0 -p1 < "$kit/resident.patch")
    for name in baseline 2 3 4; do
      tree=source bits=$name
      if [[ $name == baseline ]]; then tree=stock bits=4; fi
      cmake -S "$root/$tree" -B "$root/$name" -DRAGON_SERVE_MINI_HTTP=ON \
        "-DCMAKE_CUDA_FLAGS=-DADVISOR_STUDY_BITS=$bits" -DCMAKE_BUILD_TYPE=Release
      cmake --build "$root/$name" --parallel "${BUILD_JOBS:-2}" --target ragon-glm53-pair advisor-kernel-check
    done
    ;;
  kernels)
    [[ $# == 3 ]]
    root=$(realpath "$2")
    mkdir -- "$3"
    out=$(realpath "$3")
    for bits in 4 3 2; do
      "$root/baseline/advisor-kernel-check" "$bits" "$out/want-$bits"
      "$root/$bits/advisor-kernel-check" "$bits" "$out/got-$bits"
      cmp "$out/want-$bits" "$out/got-$bits" || { echo "WRONG KERNEL: $bits bits" >&2; exit 6; }
    done
    # The inputs must be able to show a difference: each width rounds to other weights, so to other outputs.
    for pair in "4 3" "4 2" "3 2"; do
      read -r a b <<< "$pair"
      if cmp -s "$out/want-$a" "$out/want-$b"; then echo "BLIND CHECK: $a and $b bits agree" >&2; exit 6; fi
    done
    sha256sum "$out"/want-* "$out"/got-* | tee "$out/sums.txt"
    echo "Every packed kernel equals the stock kernel on the rounded weights."
    ;;
  plan|run)
    [[ $3 =~ ^[234]$ && $4 =~ ^(bf16|w8)$ ]]
    if [[ $1 == plan ]]; then [[ $# == 6 ]]; else [[ $# == 7 && $7 =~ ^[1-9][0-9]*$ ]]; fi
    root=$(realpath "$2")
    bin="$root/$3/ragon-glm53-pair"
    ckpt=$(realpath "$5")
    # A run goes on in its own folder; the binary refuses answers of another build, checkpoint or budget (exit 5).
    if [[ $1 == plan ]]; then mkdir -- "$6"; else mkdir -p -- "$6"; fi
    out=$(realpath "$6")
    args=(--ckpt "$ckpt" --stage 0 --layers 0-44 --weights "$4" --max-chunk 512 --max-context 65536)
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
        --max-seconds "$7" >> "$out/decode.log" 2>&1
    fi
    ;;
  grade)
    [[ $# == 7 && $3 =~ ^[23]$ ]]
    root=$(realpath "$2")
    ref="$root/stock/tests/glm53/ref"
    mkdir -- "$7"
    out=$(realpath "$7")
    agreement=0
    python3 "$kit/paired.py" "$ref/prompts.jsonl" "$root/baseline/ragon-glm53-pair" "$5" \
      "$root/$3/ragon-glm53-pair" "$6" \
      | tee "$out/paired.txt" || agreement=$?
    if [[ $agreement != 0 && $agreement != 3 ]]; then exit "$agreement"; fi
    status=0
    for arm in baseline candidate; do
      answers=$5
      if [[ $arm == candidate ]]; then answers=$6; fi
      python3 "$root/stock/tests/tools/glm53_ref/compare.py" --cross-provider \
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
  *) echo "usage: study.sh {build|kernels|plan|run|grade} (arguments at top of script)" >&2; exit 2 ;;
esac
