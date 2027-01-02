#!/usr/bin/env bash
# usage: engine_server_build.sh ENGINE BUILD
# Build the real server of an engine checkout and what its tiny_* contracts start beside it, then write down the tests
# that engine registers. The hosted job and the hand run on a GB10 (docs/dev/engine-hand-run.md) both build with this.
set -euo pipefail
engine=$(realpath "${1:?engine checkout}")
build=$(realpath -m "${2:?build directory}")
jobs=${JOBS:-2}
commit=$(git -C "$engine" rev-parse HEAD)
if [[ -n "$(git -C "$engine" status --porcelain --untracked-files=no)" ]]; then
  echo "engine_server_build: $engine has changes; build a clean commit" >&2
  exit 1
fi
rm -f "$build/commit" "$build/registered.json"
RAGON_DEPS_SRC="$build/deps-src" JOBS="$jobs" bash "$engine/scripts/build_xgrammar.sh" "$build/xgrammar"
test -s "$build/xgrammar/lib/libxgrammar.a"
cmake -S "$engine" -B "$build/server" -DCMAKE_CUDA_COMPILER=/usr/local/cuda-13.0/bin/nvcc \
  -DRAGON_SERVE_MINI_HTTP=ON -DRAGON_GRAMMAR=ON -DRAGON_XGRAMMAR_PREFIX="$build/xgrammar"
cmake --build "$build/server" --parallel "$jobs" --target ragon-serve ragon-tokenize ragon-template ragon-run ragon-cuda-watch
test -x "$build/server/ragon-serve"
ctest --test-dir "$build/server" --show-only=json-v1 > "$build/registered.json"
echo "$commit" > "$build/commit"
