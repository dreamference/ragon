#!/usr/bin/env bash
# Run from the product checkout. CTest must execute every host test, including the tokenizer-dependent ones.
set -euo pipefail
engine=$(realpath "${1:?engine source}")
scratch=$(realpath -m "${2:?build directory}")
mkdir -p "$scratch"
export RAGON_TOKENIZER_JSON="$scratch/tokenizer.json"
curl -fsSL --retry 3 -o "$RAGON_TOKENIZER_JSON" \
  https://huggingface.co/RadixArk/Qwen3.8-27B-NVFP4/resolve/52d1adc5f38aa5ebf099c29ed7025ba34cfbb854/tokenizer.json
echo "0997f410c57a1f4e53b09e4be8f4a172d90edd9564368fb0847030937229b9f3  $RAGON_TOKENIZER_JSON" | sha256sum --check
RAGON_DEPS_SRC="$scratch/deps" JOBS=2 bash "$engine/scripts/build_xgrammar.sh" "$scratch/xgrammar"
# The hosted machine has no proxygen; ragon-serve and its port test (serve_ports) come with the built-in HTTP front.
cmake -S "$engine" -B "$scratch/build" -G Ninja -DCMAKE_CUDA_COMPILER=/usr/local/cuda-13.0/bin/nvcc \
  -DRAGON_GRAMMAR=ON -DRAGON_XGRAMMAR_PREFIX="$scratch/xgrammar" -DRAGON_SERVE_MINI_HTTP=ON

ctest --test-dir "$scratch/build" --show-only=json-v1 > "$scratch/registered.json"
classes="$(dirname "$0")/engine_ctest_classes.py"
plan=$(python3 "$classes" plan "$engine" "$scratch/build" "$scratch/registered.json")
mapfile -t plan <<< "$plan"
cmake --build "$scratch/build" --parallel "${JOBS:-2}" --target "${plan[@]:1}"
ctest --test-dir "$scratch/build" --no-tests=error --output-on-failure \
  -R "${plan[0]}" --output-junit "$scratch/results.xml"
python3 "$classes" verify "$engine" "$scratch/registered.json" "$scratch/results.xml"
