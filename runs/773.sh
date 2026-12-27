#!/usr/bin/env bash
# est_minutes=2
# The advisor's release label with `[features] advisor_out_of_preview` absent and off: the commands' output,
# the list of switches, and the whole site (page, navigation, search, Markdown copy).
# PYTHON names an interpreter with the repository's test packages.
set -u
cd "$(dirname "$0")/.." || exit 1
python=${PYTHON:-python3}
head=$(git rev-parse HEAD) || exit 1
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT
result=FAIL

site() { # NAME: builds the site with the settings of NAME.toml
    DREAMFERENCE_CONFIG_PATH="$work/$1.toml" "$work/venv/bin/mkdocs" build --strict -q \
        -d "$work/$1" >"$work/$1.log" 2>&1
}

labels() { # the two built sites show the label, and only the one with the switch off
    "$python" - "$work" <<'PY'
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
"$python" -m pytest -q -p no:cacheprovider \
    tests/test_advisor_command.py::test_spark_pair_release_label \
    tests/test_docs_advisor_page.py \
    tests/test_home_settings.py::test_every_switch_is_sorted_into_the_file_it_is_read_from \
    >"$work/tests.log" 2>&1 &
tests=$!
if "$python" -m venv "$work/venv" && "$work/venv/bin/python" -m pip install -q \
    mkdocs==1.6.1 mkdocs-material==9.7.7 mkdocs-redirects==1.2.3; then
    site off &
    off=$!
    site shipped &
    shipped=$!
    wait "$off"; off=$?
    wait "$shipped"; shipped=$?
else
    off=1 shipped=1
fi
wait "$tests"; tests=$?
tail -n 15 "$work"/*.log
printf 'tests=%s site-off=%s site-shipped=%s\n' "$tests" "$off" "$shipped"
if [[ $tests$off$shipped == 000 ]] && labels; then
    result=PASS
fi
printf 'RUN-RESULT issue=773 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
