"""The Admin UI's legacy calls only ever get fewer (contracts/admin-api/ui-calls.json)."""

import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LEDGER = json.loads((ROOT / "contracts/admin-api/ui-calls.json").read_text(encoding="utf-8"))
LEGACY = re.compile(r'"admin/[A-Za-z]+"|/api/admin/(?!v1)|"/ragon/v1/')
HELPER_IMPORT = re.compile(r"""["'][^"'\n]*\.testkit(\.tsx?)?["']""")
FOLDERS = ("desktop/ui/src/admin", "desktop/electron/src")


def _is_for_tests(path: Path) -> bool:
    return ".test." in path.name or ".testkit." in path.name


def _references() -> dict[str, int]:
    found = {}
    for folder in FOLDERS:
        for path in (ROOT / folder).rglob("*.ts*"):
            skipped = _is_for_tests(path) or "generated" in path.parts
            # v1Send names the page's messages to translate them; it sends none of them itself.
            if skipped or path.name in ("restRequest.ts", "v1Send.ts"):
                continue
            count = len(LEGACY.findall(path.read_text(encoding="utf-8")))
            if count:
                found[path.relative_to(ROOT).as_posix()] = count
    return found


def test_no_file_of_the_app_imports_a_test_helper():
    # The count below leaves helpers (`*.testkit.ts`) out, so nothing that ships may use one.
    importers = [
        path.relative_to(ROOT).as_posix()
        for folder in FOLDERS
        for path in (ROOT / folder).rglob("*.ts*")
        if not _is_for_tests(path) and HELPER_IMPORT.search(path.read_text(encoding="utf-8"))
    ]
    assert importers == []


def test_no_legacy_admin_call_is_added_and_the_ledger_follows_removals():
    # A rise is a new legacy call: use restRequest. A fall: lower the ledger's number.
    assert _references() == LEDGER["legacy_references"]


def test_the_ledger_names_every_message_the_pages_send():
    source = (ROOT / "desktop/ui/src/admin/production.ts").read_text(encoding="utf-8")
    sent = set(re.findall(r'type: "(admin/[A-Za-z]+)"', source))

    assert sent <= {call["message"] for call in LEDGER["calls"]}


def test_a_live_replacement_is_in_the_registry():
    operations = json.loads((ROOT / "ragon-rs/web/admin-rest.json").read_text(encoding="utf-8"))
    known = {operation["id"] for operation in operations}
    for call in LEDGER["calls"]:
        assert call["state"] in {"live", "waiting"}
        if call["message"] != "admin/run":
            assert set(call["v1"].split(" + ")) <= known, call
