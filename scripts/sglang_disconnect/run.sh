#!/usr/bin/env bash
# A client that closes its stream must end the request in SGLang's scheduler (tracker #2786). No GPU:
# the pinned image's real server with a stand-in scheduler, about a minute, under 5 GB. Run it for
# every new image pin.
#   run.sh                 the pinned image with the recipe's own patches, as `server start` mounts them
#   run.sh SGLANG_CHECKOUT the same image with another SGLang source; v0.5.19 is the negative control
# Needs the image and the checkpoint's small files on this host; the weights are not read.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
source=${1:-}
mapfile -t recipe < <(cd "$here/../.." && "${PYTHON:-.venv/bin/python}" - "$source" <<'PY'
import sys

from dreamference.hardware.model_matrix_registry import QWEN38_SGLANG_RECIPE as recipe
from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher as Patcher

patches = [] if sys.argv[1] else Patcher.for_launch(recipe, lora=False)
failed = Patcher.prepare(recipe["docker_image"], patches)
if failed:
    sys.exit(failed)
print(recipe["docker_image"], recipe["revision"], *Patcher.mount_args(patches), sep="\n")
PY
)
((${#recipe[@]} >= 2)) || { echo "the recipe could not be read or its patches do not fit the image" >&2; exit 2; }
mounts=("${recipe[@]:2}")
[[ -z "$source" ]] || mounts=(-v "$(cd "$source" && pwd)/python/sglang:/sgl-workspace/sglang/python/sglang:ro")
hub=${HF_HUB_CACHE:-$HOME/.cache/huggingface/hub}
exec docker run --rm --network none --cpus 6 --memory 5g --memory-swap 5g --entrypoint python3 \
    -e NVIDIA_VISIBLE_DEVICES=void -e HF_HUB_OFFLINE=1 -v "$here:/check:ro" -v "$hub:/hub:ro" "${mounts[@]}" \
    "${recipe[0]}" /check/check.py \
    --model-path "/hub/models--RadixArk--Qwen3.8-27B-NVFP4/snapshots/${recipe[1]}" --served-model-name m \
    --reasoning-parser qwen3 --tool-call-parser qwen3_coder --mem-fraction-static 0.5 --skip-server-warmup \
    --device cpu --disable-radix-cache --mamba-radix-cache-strategy no_buffer
