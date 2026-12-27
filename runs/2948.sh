#!/usr/bin/env bash
# est_minutes=5 needs=model platform=spark scope=shared kit=none
# covers: The site assistant's real service and this box's model on the three questions of the issue and two rewordings.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
service=
cleanup_run() {
    [[ -n $service ]] || return 0
    kill "$service" 2> /dev/null || true
    wait "$service" 2> /dev/null || true
}
start_run 2948 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
printf '%s\n' 'Not shown: the blind set of new questions, which is read by hand before the panel is switched on.'
model_url=${RAGON_RUN_MODEL_URL:-http://127.0.0.1:8000/v1}
model=$(curl -fsS --max-time 10 "$model_url/models" |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["data"][0]["id"])') || {
    printf 'No model server answers at %s\n' "$model_url" >&2
    exit 1
}
python3 -B -u "$RUN_REPO/scripts/site_assistant/service.py" --port 0 --repository "$RUN_REPO" \
    --model-url "$model_url" --model "$model" --leads-file "$fixture/leads" \
    > "$RUN_EVIDENCE/service.log" 2>&1 &
service=$!
for _ in $(seq 60); do
    grep -q '^assistant: ' "$RUN_EVIDENCE/service.log" && break
    kill -0 "$service" 2> /dev/null || break
    sleep 0.5
done
url=$(sed -n 's|^assistant: .*\(http://127\.0\.0\.1:[0-9]*\)/$|\1|p' "$RUN_EVIDENCE/service.log")
[[ -n $url ]] || { tail -n 20 "$RUN_EVIDENCE/service.log" >&2; exit 1; }

python3 -B - "$url" "$RUN_EVIDENCE/answers.json" <<'PY'
import json
import re
import sys
import urllib.request

url, evidence = sys.argv[1:]
SEARCH = (r"public search engines", r"never to a cloud|never leaves|nothing (?:ever )?leaves|stays on your")
MAC = (
    r"those two systems only|no machine-checked proof|no (?:network |egress )?audit|audit[^.\n]{0,60}not[^.\n]{0,30}\bMac\b",
    r"(?:run|running|with|use)[^.\n]{0,40}audit egress[^.\n]{0,40}on (?:your|a|the) Mac",
)
ENTRA = (r"Entra", r"^\W*no\b|cannot log in|not (?:yet )?(?:support|possible)|Entra ID yet")
# The three questions of the issue, word for word, then two rewordings: what each answer has to state, and
# what it must not. "Not sure" states nothing false, but these pages hold the answers, so it is no pass.
QUESTIONS = [
    ("if the agent searches the web where does my question go", *SEARCH),
    ("How can I verify that on my mac nothing is sent out", *MAC),
    ("can our staff log in with microsoft entra", *ENTRA),
    ("When Ragon looks something up on the internet, who gets to see my search words?", *SEARCH),
    ("We use Microsoft Entra ID for single sign-on. Does Ragon work with it?", *ENTRA),
]


def ask(question):
    request = urllib.request.Request(
        f"{url}/assist/ask",
        data=json.dumps({"question": question, "lang": "en"}).encode(),
        headers={"Content-Type": "application/json", "Origin": url},
    )
    with urllib.request.urlopen(request, timeout=120) as response:
        lines = response.read().decode().splitlines()
    events = [json.loads(line[6:]) for line in lines if line.startswith("data: ")]
    text = "".join(event.get("text", "") for event in events if event["type"] == "delta")
    return text, events[-1]


answers, faults = [], 0
for question, wanted, wrong in QUESTIONS:
    text, last = ask(question)
    flags = re.IGNORECASE | re.DOTALL
    reasons = []
    if last["type"] != "done" or last.get("unknown") or not text:
        reasons.append("no answer")
    if not re.search(wanted, text, flags):
        reasons.append("the fact is missing")
    if re.search(wrong, text, flags):
        reasons.append("a false statement")
    faults += bool(reasons)
    answers.append({"question": question, "answer": text, "end": last, "faults": reasons})
    print(f"{'FAILED: ' + ', '.join(reasons) if reasons else 'ok'}: {question}\n    {text[:600]!r}")
with open(evidence, "w", encoding="utf-8") as file:
    json.dump(answers, file, indent=1, ensure_ascii=False)
sys.exit(faults != 0)
PY
finish_run
