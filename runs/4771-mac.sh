#!/usr/bin/env bash
# est_minutes=90 needs=clean-install platform=mac scope=platform-specific tools=curl,python3.11
# covers: row #282 only: install.sh --role node on a clean Mac ends with the node daemon answering a request.
# Use a clean throwaway Mac (macOS 27.2 or later, Apple silicon) with RUN_DISPOSABLE_MAC=1, as an
# administrator whose sudo asks for no password. RUN_KIT holds the signed release files of RUN_HEAD
# beside the kit manifest. The installer downloads the model; RAGON_HF_ENDPOINT may name a mirror of it.
# What it installs stays on the guest, which is thrown away afterwards.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}"
# shellcheck source=runs/common.bash
source "$RUN_REPO/runs/common.bash"
blocked() {
    printf 'BLOCKED issue=4771 needs=%s\n' "$1"
    exit 75
}
[[ ${RUN_PLATFORM:-} == mac && $(uname -s) == Darwin && $(uname -m) == arm64 ]] || blocked 'native Apple silicon Mac'
sw_vers -productVersion | awk -F. '{exit !($1 > 27 || ($1 == 27 && $2 >= 2))}' || blocked 'macOS 27.2 or later'
[[ ${RUN_DISPOSABLE_MAC:-} == 1 ]] || blocked 'throwaway Mac guest'
sudo -n true 2>/dev/null || blocked 'administrator whose sudo asks for no password'
[[ -n ${RUN_KIT:-} && -s $RUN_KIT/SHA256SUMS && -s $RUN_KIT/SHA256SUMS.sig ]] || blocked 'signed release files'
select_run_python || blocked 'Python 3.11'
export PATH="$(dirname "$RUN_PYTHON"):$PATH"
label=ai.dreamference.ragon-node
for left in '/Library/Application Support/Ragon' /usr/local/lib/ragon "/Library/LaunchDaemons/$label.plist" \
    "$HOME/.local/share/dreamference" "$HOME/.local/bin/ragon" "$HOME/.ragon"; do
    [[ ! -e $left && ! -L $left ]] || blocked 'guest where Ragon was never installed'
done
! dscl . -read /Users/_ragon >/dev/null 2>&1 || blocked 'guest where Ragon was never installed'
node=http://127.0.0.1:8000
! curl --silent --max-time 2 "$node/v1/models" >/dev/null || blocked 'guest with port 8000 free'

start_run 4771 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install'
require_kit
bash "$RUN_REPO/install.sh" --role node --from "$RUN_KIT" --no-app --no-advertise \
    </dev/null 2>&1 | tee "$RUN_EVIDENCE/install.log"

sudo -n launchctl print "system/$label" > "$RUN_EVIDENCE/launchd.txt"
grep -q 'state = running' "$RUN_EVIDENCE/launchd.txt"
curl --fail --silent --show-error --retry 60 --retry-delay 5 --retry-connrefused --max-time 10 \
    "$node/v1/models" > "$RUN_EVIDENCE/models.json"
"$RUN_PYTHON" - "$RUN_EVIDENCE" <<'PYTHON'
import json
import sys
from pathlib import Path

out = Path(sys.argv[1])
model = json.loads((out / "models.json").read_text(encoding="utf-8"))["data"][0]["id"]
messages = [{"role": "user", "content": "Say hello."}]
question = {"model": model, "messages": messages, "max_tokens": 64, "temperature": 0}
(out / "question.json").write_text(json.dumps(question), encoding="utf-8")
PYTHON
curl --fail --silent --show-error --max-time 300 -H 'Content-Type: application/json' \
    --data-binary "@$RUN_EVIDENCE/question.json" "$node/v1/chat/completions" > "$RUN_EVIDENCE/answer.json"
"$RUN_PYTHON" - "$RUN_EVIDENCE/answer.json" <<'PYTHON'
import json
import sys
from pathlib import Path

answer = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
choices = answer.get("choices") or []
message = choices[0].get("message", {}) if choices and isinstance(choices[0], dict) else {}
text = (message.get("content") or message.get("reasoning_content") or message.get("reasoning") or "").strip()
if answer.get("usage", {}).get("completion_tokens", 0) < 1 or not text:
    sys.exit(f"The node answered without a token: {answer}")
PYTHON
finish_run
