#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-7284}
spark=false
for model in /proc/device-tree/model /sys/class/dmi/id/product_name; do
    if [[ -r $model ]] && grep -aEq 'DGX Spark|^GX10$' "$model"; then
        spark=true
        break
    fi
done
if ! $spark && command -v nvidia-smi >/dev/null &&
    timeout 2 nvidia-smi --query-gpu=name --format=csv,noheader | grep -Fxq 'NVIDIA GB10'; then
    spark=true
fi
if [[ -z ${RUN_PLATFORM:-} ]]; then
    if $spark; then RUN_PLATFORM=spark; else RUN_PLATFORM=linux; fi
fi
export RUN_PLATFORM

own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$own_evidence
fi
cleanup_run() {
    if [[ -n $own_evidence ]]; then rm -rf -- "$own_evidence"; fi
}
source "$RUN_REPO/runs/common.bash"
start_run 7284 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then prepare_run_python; fi
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
copy_source ragon-rs/node-monitor ragon-rs/log ragon-rs/monitor ragon-rs/node-locator \
    ragon-rs/safegit ragon-rs/telemetry-store ragon-rs/vectors
manifest="$fixture/source/ragon-rs/node-monitor/Cargo.toml"
tests=(
    host::tests::command_drains_large_stdout
    host::tests::command_reports_output_limit_before_deadline
    host::tests::command_reports_deadline_for_a_slow_writer
    host::tests::command_deadline_includes_pipe_inherited_by_grandchild
    host::tests::command_preserves_invalid_utf8_error
    host::tests::resolver_reports_its_smaller_output_limit
    host::tests::disk_probe_reports_output_limit_before_deadline
    nvme::tests::controllers_reads_large_busctl_output
    nvme::tests::reads_cached_smart_with_empty_options
    gpu::tests::xids_reads_large_kernel_journal
)
cargo test --manifest-path "$manifest" --lib -- --exact "${tests[@]}" \
    2>&1 | tee "$RUN_EVIDENCE/command-tests.log"
for test in "${tests[@]}"; do
    grep -Fxq "test $test ... ok" "$RUN_EVIDENCE/command-tests.log"
done
cargo test --manifest-path "$manifest" --test disk_probe \
    2>&1 | tee "$RUN_EVIDENCE/status-tests.log"
run_pytest 2 tests/test_admin_exec.py::test_server_status_survives_slow_hardware_probe \
    tests/test_admin_exec.py::test_server_status_projects_aggregate_monitor_fields_only

if $spark || [[ $RUN_PLATFORM == spark ]]; then
    "$RUN_PYTHON" - "$CARGO_TARGET_DIR/debug/ragon-node-monitor" <<'PY'
import json
import subprocess
import sys
import time

start = time.monotonic()
reply = subprocess.run([sys.argv[1], "status", "--json"], capture_output=True, check=True, timeout=5)
elapsed = time.monotonic() - start
assert elapsed < 5, f"node monitor took {elapsed:.3f}s"
items = json.loads(reply.stdout)["items"]
for name in ("nvme", "gpu_errors"):
    checks = [
        item for item in items if item["name"] == name or item["name"].startswith(f"{name}:")
    ]
    assert checks, f"{name} missing"
    for check in checks:
        detail = check["detail"]
        assert check["state"].lower() in {"ok", "degraded"}, f"{check['name']}: {detail}"
        values = check["values"]
        assert isinstance(values, dict), f"{check['name']}: no values ({detail})"
        if name == "nvme":
            assert any(
                type(values.get(key)) in (int, float)
                for key in ("available_spare", "percent_used", "media_errors", "temperature_k")
            ), f"{check['name']}: no SMART reading ({detail})"
        else:
            assert isinstance(values.get("xids"), list), f"{name}: no journal reading ({detail})"
        print(f"{check['name']}: {check['state']} {json.dumps(values, sort_keys=True)}")
print(f"DGX Spark status completed in {elapsed:.3f}s")
PY
else
    echo 'DGX Spark probe skipped on a non-Spark host'
fi
finish_run
