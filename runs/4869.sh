#!/usr/bin/env bash
# Verify the profiler's build and release wiring with a temporary bin directory.
# est_minutes=1
# needs=none
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head="$(git rev-parse HEAD)" || exit 1
result=FAIL
tmp=
finish() {
    status=$?
    if [[ -n "$tmp" ]]; then rm -rf -- "$tmp"; fi
    if [[ "$status" == 0 ]]; then result=PASS; else status=1; fi
    printf 'RUN-RESULT issue=4869 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$status"
}
trap finish EXIT
set -e

tmp="$(mktemp -d)"
mkdir "$tmp/bin"
for name in ragon codex-code-mode-host ragon-search ragon-fetch ragon-code ragon-rescue ragon-profile; do
    printf '%s\n' "$name" > "$tmp/bin/$name"
    chmod +x "$tmp/bin/$name"
done
target=fixture
scripts/package_ragon.sh "$target" "$tmp/bin" "$tmp/dist"
archive="ragon-profile-$target.gz"
test "$(gzip -dc "$tmp/dist/$archive")" = ragon-profile
grep -Fq "  $archive" "$tmp/dist/ragon-$target.sha256sums"

python_bin=${PYTHON:-.venv/bin/python}
if [[ ! -x "$python_bin" ]]; then python_bin="$(command -v python3)"; fi
"$python_bin" -m pytest -q -p no:cacheprovider \
    tests/test_codex_branded_builder.py::test_codex_build_includes_ragon_profile \
    tests/test_codex_branded_builder.py::test_codex_export_includes_ragon_profile \
    tests/test_release_asset_plan.py::test_the_release_plan_ships_the_profiler \
    tests/test_cli_spec.py::test_profile_forwards_its_arguments_to_the_ragon_profile_binary \
    tests/test_cli_spec.py::test_profile_resolves_the_windows_release_install \
    tests/test_cli_spec.py::test_profile_resolves_a_custom_unix_install \
    tests/test_shipped_programs.py \
    tests/test_amd_linux_ci.py \
    tests/test_node_monitor_crate.py
