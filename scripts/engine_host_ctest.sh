#!/usr/bin/env bash
# Run from the product checkout. CTest must execute every named test, including the tokenizer-dependent ones.
set -euo pipefail
engine=$(realpath "${1:?engine source}")
scratch=$(realpath -m "${2:?build directory}")
mkdir -p "$scratch"
export RAGON_TOKENIZER_JSON="$scratch/tokenizer.json"
curl -fsSL --retry 3 -o "$RAGON_TOKENIZER_JSON" \
  https://huggingface.co/RadixArk/Qwen3.8-27B-NVFP4/resolve/52d1adc5f38aa5ebf099c29ed7025ba34cfbb854/tokenizer.json
echo "0997f410c57a1f4e53b09e4be8f4a172d90edd9564368fb0847030937229b9f3  $RAGON_TOKENIZER_JSON" | sha256sum --check
RAGON_DEPS_SRC="$scratch/deps" JOBS=2 bash "$engine/scripts/build_xgrammar.sh" "$scratch/xgrammar"
cmake -S "$engine" -B "$scratch/build" -G Ninja -DCMAKE_CUDA_COMPILER=/usr/local/cuda-13.0/bin/nvcc \
  -DRAGON_GRAMMAR=ON -DRAGON_XGRAMMAR_PREFIX="$scratch/xgrammar"

compiled=(api admission kv_pool grammar structured draft_guard pairing session_slots session_start
          session_store floor arrival fanout joint_cut checkpoint_plan drafter_routes mini_http
          spec safetensors sampling lora vision_input)
targets=()
for name in "${compiled[@]}"; do targets+=("ragon-${name//_/-}-tests"); done
cmake --build "$scratch/build" --parallel 2 --target "${targets[@]}"
tests=("${compiled[@]}" fair_gate fork_bench layers layers_selftest validate_selftest serving_gate)
pattern=$(IFS='|'; echo "${tests[*]}")
ctest --test-dir "$scratch/build" --no-tests=error --output-on-failure \
  -R "^($pattern)$" --output-junit "$scratch/results.xml"
ctest --test-dir "$scratch/build" --show-only=json-v1 > "$scratch/registered.json"
python3 - "$scratch/results.xml" "$scratch/registered.json" "${tests[@]}" <<'PY'
import json
import sys
import xml.etree.ElementTree as ET

passed = {case.attrib["name"] for case in ET.parse(sys.argv[1]).iter("testcase")
          if case.get("status") == "run" and len(case.findall("skipped")) == 0}
host = set(sys.argv[3:])
with open(sys.argv[2]) as inventory:
    registered = {test["name"] for test in json.load(inventory)["tests"]}
device = set("kernels tree megakernel paged paged_head_major kvq8 attention_rows topk w0 "
             "memset_order stream prefill vision lora_kernels validate_gb10".split())
unknown = registered - host - device
if unknown:
    sys.exit("Unclassified CTests (assign to host or device): " + ", ".join(sorted(unknown)))
missing = host - passed
if missing:
    sys.exit("Host tests missing or skipped: " + ", ".join(sorted(missing)))
PY
