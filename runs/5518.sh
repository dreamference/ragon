#!/usr/bin/env bash
# Tracker #5518. Pages, search providers and the desk's downloads behind a proxy whose certificate the computer trusts,
# and the last two on a computer whose own list is unusable.
# est_minutes=12 needs=none platform=linux,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5518 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-web-rs ragon-rs contracts codex-patches/Cargo.lock || exit 1
# In the product the desk is part of the launcher's workspace, which needs the codex source. Here it stands alone, with
# the rustix version the product has.
mv "$fixture/source/ragon-rs/Cargo.toml" "$fixture/source/ragon-rs/Cargo.toml.launcher"
rustix=$(awk '/^name = "rustix"$/ { getline; gsub(/"/, "", $3); if ($3 ~ /^1\./) { print $3; exit } }' \
    "$fixture/source/codex-patches/Cargo.lock")
[[ -n $rustix ]] || exit 1
(cd "$fixture/source/ragon-rs/desk" && cargo generate-lockfile && cargo update -p rustix --precise "$rustix") || exit 1

check() {
    local crate=$1 test=$2 file=${3:-company_certificates} log
    log=$RUN_EVIDENCE/5518-${crate##*/}-$test.log
    (cd "$fixture/source/$crate" && cargo test --locked -j "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" --test "$file" -- --exact "$test") 2>&1 |
        tee "$log"
    expect_cargo_pass "$log" "$test"
}
check ragon-web-rs a_page_is_read_through_a_proxy_whose_certificate_the_computer_trusts || exit 1
check ragon-web-rs a_pdf_is_downloaded_through_a_proxy_whose_certificate_the_computer_trusts || exit 1
check ragon-web-rs a_proxy_whose_certificate_the_computer_does_not_trust_is_refused || exit 1
# An airgapped shell does not decide the result.
DREAMFERENCE_RAGON_AIRGAPPED=on check ragon-rs/search-service a_provider_is_asked_through_a_proxy_whose_certificate_the_computer_trusts || exit 1
check ragon-rs/desk a_download_goes_through_a_proxy_whose_certificate_the_computer_trusts || exit 1
for crate in search-service desk; do
    check ragon-rs/$crate the_built_in_authorities_stay_when_the_computer_s_list_is_unusable unusable_certificate_list || exit 1
done
finish_run
