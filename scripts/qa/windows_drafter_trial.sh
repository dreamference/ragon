#!/usr/bin/env bash
# Booked, idle Spark only. Output is a new directory containing the deliverable and its receipts.
set -euo pipefail

engine=b11663e0595daa3c800d19c55078340ab1613a17
converter=56dac6aadc1d3762f47750dfc6b0387d90b4b0905226492fe588be3d37bc81f8
verify() { printf '%s  %s\n' "$1" "$2" | sha256sum --check --status; }
weights=5ec78f26b5254d46bd376b2127ce87d6dfb0b6653e01d6f36983cfd3fdc35f4b
config=6bf5936c68d432db3c8408d5836dc32e05dc3c4be538eb3e576439186262b186
quant=7aa6b31ef6cde1cf7c5489f3a4920be2f5ff1cd2a56e9c5ae1096ae7c94a58bb
sparse=4dda4169bfbefc62082bd46ba21fa90579dd6bd763b92570a52b016b92d1e83a
here=$(cd "$(dirname "$0")" && pwd)
if [[ ${1:-} == --dry-run ]]; then
    verify "$converter" "${2:?pinned scalesearch.py}"
    python3 "$here/windows_drafter_artifact.py" --help >/dev/null
    echo 'Offline NVFP4 scale search; two-session block-12 speculative load with sparse head at both cache budgets.'
    exit 0
fi
: "${RAGON_NATIVE_BOOKING:?book a free Spark night through the planner}"
: "${SOURCE:?released scale-search snapshot}" "${BF16:?original DFlash2 BF16 snapshot}"
: "${MODEL:?target NVFP4 snapshot}" "${SPARSE_HEAD:?production sparse head snapshot}"
: "${SCALESEARCH:?absolute path to the pinned engine scalesearch.py}"
: "${RAGON_RUN:?path to the staged CUDA ragon-run binary}"
: "${EVIDENCE:?new absolute directory on the booked disk}"
[[ "$EVIDENCE" == /* && -x "$RAGON_RUN" ]]
mkdir "$EVIDENCE"
cd "$EVIDENCE"
mkdir candidate
cp "$SCALESEARCH" scalesearch.py
verify "$converter" scalesearch.py
verify "$weights" "$SOURCE/model.safetensors"
verify "$config" "$SOURCE/config.json"
verify "$quant" "$SOURCE/hf_quant_config.json"
verify "$sparse" "$SPARSE_HEAD/model.safetensors"
image=$(docker image inspect -f '{{.Id}}' "${TORCH_IMAGE:-lmsysorg/sglang:v0.5.21}")
{
    printf 'source=release/models-2026-11-01/qwen3.8-27b-dflash2-nvfp4-scalesearch\n'
    printf 'reference=incoai/Qwen3.8-27B-DFlash2\nreference_snapshot=%s\n' "$(basename "$BF16")"
    printf 'target_snapshot=%s\nconverter_engine=%s\ncontainer=%s\n' "$(basename "$MODEL")" "$engine" "$image"
    printf 'settings=second E4M3 block scale search, offsets 0,-2,-1,1,2,3,4,5,6; E2M1; group size 16; original global and input scales\n'
    for pair in "source_weights:$SOURCE/model.safetensors" "source_config:$SOURCE/config.json" \
        "source_quant:$SOURCE/hf_quant_config.json" "sparse_weights:$SPARSE_HEAD/model.safetensors" \
        "reference_weights:$BF16/model.safetensors" "native_binary:$RAGON_RUN"; do
        digest=$(sha256sum "${pair#*:}")
        printf '%s_sha256=%s\n' "${pair%%:*}" "${digest%% *}"
    done
} > provenance.txt

# Resolve HF snapshot symlinks before binding individual files into the isolated converter.
mounts=()
for name in model.safetensors config.json hf_quant_config.json; do
    mounts+=(-v "$(realpath "$SOURCE/$name"):/src/$name:ro")
done
docker run --rm --init --network none --user "$(id -u):$(id -g)" --cpus 8 --memory 16g \
    -e OMP_NUM_THREADS=8 -e MKL_NUM_THREADS=8 "${mounts[@]}" \
    -v "$(realpath "$BF16/model.safetensors"):/ref/model.safetensors:ro" \
    -v "$EVIDENCE/scalesearch.py:/scalesearch.py:ro" -v "$EVIDENCE/candidate:/out" \
    --entrypoint python3 "$image" -I /scalesearch.py /ref /src /out > conversion.log 2>&1
verify "$config" candidate/config.json
verify "$quant" candidate/hf_quant_config.json

for tier in 64 128; do
    cache=2048
    if [[ $tier == 128 ]]; then cache=4096; fi
    RAGON_LOAD_PROFILE=1 RAGON_PREFIX_KV_MB=$cache RAGON_SPARSE_HEAD_DIR="$SPARSE_HEAD" \
        RAGON_DRAFT_HEAD=sparse "$RAGON_RUN" --model "$MODEL" --draft "$EVIDENCE/candidate" \
        --sparse-head-dir "$SPARSE_HEAD" --block 12 --sessions 2 --max-context 131072 \
        --kv-pool-mb 2048 --ids 1,2,3 --max-tokens 32 --spec-check > "load-$tier.log" 2>&1
done
python3 "$here/windows_drafter_artifact.py" "$SOURCE/model.safetensors" "$EVIDENCE" > receipt.tmp
mv receipt.tmp receipt.json
sha256sum candidate/* conversion.log load-*.log provenance.txt receipt.json scalesearch.py > SHA256SUMS
sha256sum --check --status SHA256SUMS
