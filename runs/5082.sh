#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: deep inspection's probe requests against a real loopback server: they carry the service key past a proxy,
# a remote host gets no key, and a refused or redirected probe is said.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5082 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source contracts dreamference scripts tests pyproject.toml setup.py install.sh || exit 1
cd "$fixture/source" || exit 1
export HOME="$fixture/home"
mkdir -p "$HOME" || exit 1
run_pytest 4 tests/test_model_deep_inspector.py::test_workload_probe_protects_the_service_key || exit 1
finish_run
