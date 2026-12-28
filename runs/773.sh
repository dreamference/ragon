#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# Check the advisor release label with its switch absent and off in the commands,
# switch list, and built site (page, navigation, search and Markdown copy).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 773 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python mkdocs==1.6.1 mkdocs-material==9.7.7 mkdocs-redirects==1.2.3
work="$fixture"

site() {
    DREAMFERENCE_CONFIG_PATH="$work/$1.toml" python3 -m mkdocs build --strict -q \
        -d "$work/$1" 2>&1 | tee "$RUN_EVIDENCE/$1.log"
}

labels() { # the two built sites show the label, and only the one with the switch off
    python3 - "$work" <<'PY'
import json
import re
import sys
from pathlib import Path

for name, title in (("off", "Advisor (preview)"), ("shipped", "Advisor")):
    site = Path(sys.argv[1]) / name
    folder = site / "terminal/advisor"
    page = (folder / "index.html").read_text(encoding="utf-8")
    links = re.findall(r'<a href="[^"]*terminal/advisor/"[^>]*>(.*?)</a>', (site / "index.html").read_text(encoding="utf-8"), re.S)
    index = json.loads((site / "search/search_index.json").read_text(encoding="utf-8"))
    seen = {
        "heading": re.sub(r"<[^>]+>|¶|&para;", "", re.search(r"<h1.*?</h1>", page, re.S)[0]).strip(),
        "title": re.search(r"<title>(.*?)(?: - .*)?</title>", page, re.S)[1],
        "copy": (folder / "index.md").read_text(encoding="utf-8").splitlines()[0].removeprefix("# "),
        "search": next(d["title"] for d in index["docs"] if d["location"] == "terminal/advisor/"),
        **{f"link {n}": " ".join(re.sub(r"<[^>]+>", " ", t).split()) for n, t in enumerate(links)},
    }
    print(name, seen)
    assert links, "the navigation has no link to the page"
    assert set(seen.values()) == {title}, f"{name}: expected {title!r} everywhere"
PY
}

: >"$work/shipped.toml"
printf '[features]\nadvisor_out_of_preview = false\n' >"$work/off.toml"
# The source-only switch test imports a module that otherwise looks for a built
# launcher using Git metadata. The selected tests never run that launcher.
RAGON_BIN="$fixture/no-launcher" run_pytest 16 \
    tests/test_advisor_command.py::test_spark_pair_release_label \
    tests/test_docs_advisor_page.py \
    tests/test_home_settings.py::test_every_switch_is_sorted_into_the_file_it_is_read_from
site off
site shipped
labels 2>&1 | tee "$RUN_EVIDENCE/labels.log"
finish_run
