#!/usr/bin/env bash
# est_minutes=10 needs=clean-install platform=spark scope=platform-specific
# RUN_KIT is a folder with the release's files, install.sh among them, and the kit's manifest.json.
# Ragon goes into a home folder of this run's own, so the box stays as clean as it was.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5063 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install' || exit 1
[[ $RUN_PLATFORM == spark && $(uname -s) == Linux && $(uname -m) == aarch64 ]] || exit 1
require_kit || exit 1

program=ragon-glm53-pair
target=aarch64-unknown-linux-gnu
nobody=nobody-5063
export HOME="$fixture/home"
mkdir "$HOME"
if elsewhere=$(command -v "$program"); then
    echo "Not a clean box: $elsewhere" >&2
    exit 1
fi
bash "$RUN_KIT/install.sh" --from "$RUN_KIT" --role node \
    --no-host-setup --no-advertise --no-model --no-app 2>&1 | tee "$RUN_EVIDENCE/install.log"

export PATH="$HOME/.local/bin:$PATH"
[[ $(command -v "$program") == "$HOME/.local/bin/$program" ]]
gzip -dc "$RUN_KIT/$program-$target.gz" | cmp - "$HOME/.local/bin/$program"
ldd "$HOME/.local/bin/$program" > "$RUN_EVIDENCE/ldd.log" 2>&1 || true
if grep -F 'not found' "$RUN_EVIDENCE/ldd.log"; then
    exit 1
fi
"$program" --help > "$RUN_EVIDENCE/help.log" 2>&1

# Setup looks for the program first and for the pairing next: the second refusal is the proof.
if ragon-admin advisor setup --half 0 --peer "$nobody" --keep-desktop \
    > "$RUN_EVIDENCE/setup.log" 2>&1 < /dev/null; then
    echo 'Setup must refuse a node that is not paired' >&2
    exit 1
fi
cat "$RUN_EVIDENCE/setup.log"
if grep -F 'not available on this box' "$RUN_EVIDENCE/setup.log"; then
    exit 1
fi
grep -F "$nobody is not paired" "$RUN_EVIDENCE/setup.log" > /dev/null
finish_run
