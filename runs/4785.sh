#!/usr/bin/env bash
# est_minutes=30 needs=phone platform=android kit=none tools=python3.11,ssh
# Run on the booked Android QA host inside the placer's throwaway emulator session.
# RUN_ANDROID_KIT holds the staging node's manifest.json and bin/ragon.
# RUN_STAGING_RAGON is the staged executable on that node, from this kit.
# RUN_WINDOWS_EVIDENCE optionally carries the combined Windows receipt printed by 4785.ps1.
set -euo pipefail
# shellcheck source=runs/common.bash
source "${RUN_REPO:?}/runs/common.bash"
start_run 4785 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=phone'

cached_driver=
cleanup_run() {
    if [[ -n $cached_driver ]]; then
        if [[ -f $fixture/driver-before ]]; then
            cp -p -- "$fixture/driver-before" "$cached_driver" || return 1
        else
            rm -f -- "$cached_driver" || return 1
        fi
        if [[ $made_driver_directory == 1 ]]; then
            rmdir -- "$(dirname "$cached_driver")" || return 1
        fi
        cached_driver=
    fi
}

blocked() {
    cleanup_run || exit 1
    rm -rf -- "$fixture"
    trap - EXIT
    printf 'BLOCKED %s\n' "$1"
    exit 75
}

[[ $RUN_PLATFORM == android ]] || exit 1
if [[ -e $RUN_REPO/.git ]]; then
    [[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]] || exit 1
fi
for key in STAGING_NODE AUTH_STAMP STAGING_ROOT_CA STAGING_WEB_CERT STAGING_WEB_KEY \
    NETBIRD_APK NETBIRD_APK_SHA256 RUN_ANDROID_KIT RUN_STAGING_RAGON; do
    [[ -n ${!key:-} ]] || blocked "$key is required for the authorized Android staging fixture"
done
for file in "$AUTH_STAMP" "$STAGING_ROOT_CA" "$NETBIRD_APK" \
    "$RUN_ANDROID_KIT/manifest.json" "$RUN_ANDROID_KIT/bin/ragon"; do
    [[ -f $file ]] || blocked 'a required authorization, certificate, APK or candidate kit file is missing'
done
[[ $STAGING_NODE == *=* && ${STAGING_NODE#*=} =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*$ &&
    $RUN_STAGING_RAGON =~ ^/[a-zA-Z0-9._/-]+$ &&
    $STAGING_WEB_CERT =~ ^/[a-zA-Z0-9._/-]+$ &&
    $STAGING_WEB_KEY =~ ^/[a-zA-Z0-9._/-]+$ ]] || exit 1
python=$(select_run_python)
rc=0
"$python" - "$RUN_REPO" "$AUTH_STAMP" "$RUN_ANDROID_KIT" "$RUN_HEAD" "$NETBIRD_APK" "$NETBIRD_APK_SHA256" \
    > "$RUN_EVIDENCE/candidate.sha256" <<'PY' || rc=$?
import hashlib
import json
from pathlib import Path
import sys

repo, stamp, kit, head, apk, apk_sha = sys.argv[1:]
sys.path.insert(0, str(Path(repo) / "scripts" / "qa"))
from run_phone_qa import is_overlay_schedule_authorised

if not is_overlay_schedule_authorised(Path(stamp)):
    sys.exit(75)
manifest = json.loads((Path(kit) / "manifest.json").read_text())
if manifest["head"] != head or manifest["platform"] not in {"linux", "spark"}:
    sys.exit("Android staging node kit has the wrong head or platform")
if hashlib.sha256(Path(apk).read_bytes()).hexdigest() != apk_sha.lower():
    sys.exit("Android NetBird APK differs from the authorized digest")
with (Path(kit) / "bin" / "ragon").open("rb") as launcher:
    print(hashlib.file_digest(launcher, "sha256").hexdigest())
PY
[[ $rc != 75 ]] || blocked 'staging authorization stamp is not active'
[[ $rc == 0 ]] || exit 1
serial=${RUN_ANDROID_SERIAL:-}
[[ $serial =~ ^emulator-[0-9]+$ && $serial == "${ANDROID_SERIAL:-}" &&
    ${ANDROID_ADB_SERVER_PORT:-} =~ ^[0-9]+$ ]] ||
    blocked 'a reserved throwaway Android emulator session is required'
sdk=${ANDROID_SDK_ROOT:-"$HOME/android-sdk"}
[[ -x $sdk/platform-tools/adb ]] || blocked 'Android SDK adb is required on the QA host'
boot=$(timeout 10 "$sdk/platform-tools/adb" -s "$serial" shell getprop sys.boot_completed 2>/dev/null) ||
    blocked 'the booked Android emulator is unavailable'
[[ ${boot//$'\r'/} == 1 ]] || blocked 'the booked Android emulator has not booted'

if ! observed=$(ssh -o BatchMode=yes -o ConnectTimeout=10 -- "${STAGING_NODE#*=}" \
    "test -r '$STAGING_WEB_CERT' && test -r '$STAGING_WEB_KEY' && sha256sum -- '$RUN_STAGING_RAGON'"); then
    blocked 'the staging node, TLS inputs or staged launcher are unavailable'
fi
[[ ${observed%% *} == "$(< "$RUN_EVIDENCE/candidate.sha256")" ]] || {
    echo 'Staged Android node launcher does not match the candidate kit'
    exit 1
}
driver="$HOME/.cache/ragon-phone-emu/phone_browser_drive.mjs"
[[ ! -L $driver ]] || blocked 'the QA driver cache cannot be a symbolic link'
made_driver_directory=0
if [[ ! -d $(dirname "$driver") ]]; then
    mkdir -p -- "$(dirname "$driver")"
    made_driver_directory=1
fi
if [[ -f $driver ]]; then cp -p -- "$driver" "$fixture/driver-before"; fi
cached_driver=$driver
rc=0
"$python" "$RUN_REPO/scripts/qa/run_phone_qa.py" overlay --scheduled --engines android \
    --desktop local --node "$STAGING_NODE" --auth-stamp "$AUTH_STAMP" \
    --staging-root-ca "$STAGING_ROOT_CA" --staging-web-cert "$STAGING_WEB_CERT" \
    --staging-web-key "$STAGING_WEB_KEY" --netbird-apk "$NETBIRD_APK" --netbird-apk-sha256 "$NETBIRD_APK_SHA256" \
    --ragon-bin "$RUN_STAGING_RAGON" --report-dir "$RUN_EVIDENCE" > "$RUN_EVIDENCE/overlay.log" 2>&1 || rc=$?
[[ $rc != 3 ]] || blocked 'staging authorization is no longer active'
[[ $rc == 0 ]] || exit 1
"$python" - "$RUN_EVIDENCE/overlay-latest.json" <<'PY'
import json
from pathlib import Path
import sys

report = json.loads(Path(sys.argv[1]).read_text())
android = report["platforms"]["android"]
iphone = report["platforms"]["iphone"]
pillars = {"appInstallation", "overlayPath", "stagingCertTrust", "pageLoad"}
if (
    report["source"] != "live-run" or report["scheduled"] is not True or report["ok"] is not True
    or android["confirmed"] is not True or len(android["results"]) != 1
    or iphone["confirmed"] is not False
):
    sys.exit("Android report is not a successful live scheduled receipt")
row = android["results"][0]
checks = row["validation"]["pillars"]
if row["ok"] is not True or set(checks) != pillars or not all(check["ok"] is True for check in checks.values()):
    sys.exit("Android report is missing successful package, overlay, CA or node-page evidence")
print("Android package, overlay, trusted CA and node page passed")
PY
if [[ -n ${RUN_WINDOWS_EVIDENCE:-} ]]; then
    receipt="RUN-RESULT issue=4785 result=PASS platform=windows head=$RUN_HEAD needs=clean-install,gpu"
    [[ -f $RUN_WINDOWS_EVIDENCE ]] || blocked 'the combined Windows receipt is missing'
    [[ $(tail -n1 "$RUN_WINDOWS_EVIDENCE" | tr -d '\r') == "$receipt" ]] || exit 1
    printf '%s\n' "$receipt" > "$RUN_EVIDENCE/windows-receipt.txt"
fi
finish_run
