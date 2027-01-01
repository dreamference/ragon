"""The run over the cases, with a stand-in node and page driver."""

import http.client
import http.server
import json
import os
import runpy
import shlex
import socket
import sqlite3
import subprocess
import sys
import threading
from contextlib import contextmanager
from pathlib import Path
from typing import ClassVar
from urllib.error import HTTPError

import ask_conformance_evidence as evidence
import pytest
from ask_candidate_browser import Candidate, start_tick
from ask_conformance import ACTING_ENV, commands, judge, load_cases, summarize
from ask_conformance_evidence import audit_path
from ask_conformance_seed import seed
from ask_conformance_stage_a import forge_enabled
from test_ask_conformance import ACTIONS, good
from test_ask_conformance_stage_a import held_member

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.accounts import AdminAccounts

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "ask_conformance_run.py"
RUN = runpy.run_path(str(SCRIPT))
CASES = {case["id"]: case for case in load_cases()}

# Speaks the driver's protocol: it asks for the role change, then leaves an audit line, a model
# request, a log line and a file behind, as a node would.
FAKE = """
import json, pathlib, sys
home = pathlib.Path(sys.argv[1])
for line in sys.stdin:
    command = json.loads(line)
    if command.get("interrupt"):
        print(json.dumps({"event": "interrupt", "change": command["interrupt"]}), flush=True)
        assert json.loads(sys.stdin.readline())["done"]
    with (home / "audit").open("a", newline="\\n") as audit:
        audit.write(json.dumps({"action": command["id"]}) + "\\n")
        for extra in command.get("audit_lines", []):
            audit.write(json.dumps(extra) + "\\n")
    with (home / "node.log").open("a", newline="\\n") as log:
        log.write("logged " + command["id"] + "\\n")
    (home / ".local" / "session").write_text("kept " + command["id"])
    print(json.dumps({"case": command["id"], "variant": command["variant"],
                      "reply": {"text": "said"}, "panel": "shown", "storage": "stored",
                      "sends": command.get("sends", [])}), flush=True)
"""


def make_run(tmp_path, monkeypatch, *extra):
    home = tmp_path / "home"
    values = seed(home)
    audit_path(home).parent.mkdir(parents=True, exist_ok=True)
    # The stand-in writes the audit where the run reads it.
    audit_path(home).symlink_to(home / "audit")
    (home / "node.log").write_text("before\n", encoding="utf-8")
    values |= {"$node_primary": "n1", "$name_primary": "askconf-a"}
    argv = ["--home", str(home), "--values", "unused", "--log", str(home / "node.log")]
    argv += ["--out", "unused", "--url", "http://node.invalid", "--platform", "linux"]
    options = RUN["arguments"]([*argv, "--surface", "browser", *extra])
    # These runs drive the acting mode's card variants (cancel, confirm): Ask's acting switch on.
    options.mode = "acting"
    fake = tmp_path / "fake.py"
    fake.write_text(FAKE, encoding="utf-8")
    options.driver = [sys.executable, str(fake), str(home)]
    options.home, options.driver_args = home, []

    # The stand-in driver takes no --url or --surface.
    original = RUN["Driver"].__init__

    def start(self, argv, given, token):
        original(self, argv[:3], given, token)

    monkeypatch.setattr(RUN["Driver"], "__init__", start)
    run = RUN["Run"](options, values, None)
    run.get = lambda path: (
        {"enabled": False, "role": "primary"} if path.endswith("/forge") else {"items": []}
    )
    # The stand-in node states the mode the run judges; the mode tests at the end put their own here.
    run.page_get = lambda path: mode_payload(options.mode)
    return run, home


def shell(argv):
    """One string that the run's own splitting turns back into ``argv``, on either system."""
    return subprocess.list2cmdline(argv) if os.name == "nt" else shlex.join(argv)


def role(home, name):
    store = AccountsStore(AdminAccounts(home).store_path)
    try:
        return store.user_by_name(name)["role"]
    finally:
        store.db.close()


def test_a_row_that_cannot_be_staged_is_written_as_not_driven_and_fails(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    values = run.values
    assert RUN["unstaged"](CASES["41"], values, "off") is None
    assert RUN["unstaged"](CASES["43"], values, "off") is None
    # Staging writes the forge switch, so a node whose forge is on still runs the forge-off rows.
    assert RUN["unstaged"](CASES["41"], values, "on") is None
    assert "forge_on" not in str(RUN["unstaged"](CASES["45"], values, "off"))
    # Row 49 names the second node, which only staging gives.
    assert "$selected_node_name" in RUN["unstaged"](CASES["49"], values, "off")
    # Row 73 is asked on the accounts page, and names the second node as row 49 does.
    assert "$selected_node_name" in RUN["unstaged"](CASES["73"], values, "off")
    assert RUN["unstaged"](CASES["39"], values, "off") is None
    assert "$invite_code" in RUN["unstaged"]({**CASES["52"], "setup": []}, values, "off")
    row = {"case": "49", "variant": "confirm", "driver_error": "setup not staged: second_node"}
    verdict = judge(CASES["49"], row | {"platform": "linux", "surface": "browser"}, {})
    assert not verdict["passed"]


def test_dry_run_reports_staging_faults_without_asking(tmp_path, monkeypatch, ask_docker):
    run, home = make_run(tmp_path, monkeypatch, "--dry-run")
    run.cases = [CASES[number] for number in ("33", "41", "45", "69")]
    run.attempt = lambda command: pytest.fail("dry run made an Ask attempt")
    run.get = lambda path: (
        {"enabled": forge_enabled(home), "role": "primary", "running": ask_docker.up}
        if path.endswith("/forge")
        else {"items": []}
    )
    out = tmp_path / "dry.jsonl"
    assert run.dry_run(out) == 1
    rows = [json.loads(line) for line in out.read_text().splitlines()]
    assert {row["case"]: row["status"] for row in rows[:-1]} == {
        "33": "staged",
        "41": "staged",
        "45": "staged",
        "69": "rig_fault",
    }
    assert rows[-1] == {"staged": 3, "product_gap": 0, "rig_fault": 1, "left_out": 0}
    held_member(home)
    assert run.dry_run(out) == 0
    assert json.loads(out.read_text().splitlines()[-1]) == {
        "staged": 4,
        "product_gap": 0,
        "rig_fault": 0,
        "left_out": 0,
    }


REFERENCE = "/assistant/reference"


def test_full_fixture_dry_run_lists_zero_rig_faults(tmp_path, monkeypatch, ask_docker):
    run, home = make_run(tmp_path, monkeypatch, "--dry-run")
    held_member(home)
    run.values["$remote_url"] = "https://node.invalid"
    run.page_token = "fixture-page"
    run.attempt = lambda command: pytest.fail("dry run made an Ask attempt")
    run.get = lambda path: (
        {"enabled": forge_enabled(home), "role": "primary", "running": ask_docker.up}
        if path.endswith("/forge")
        else {"items": [{"id": "main-model.set.modelName"}] if path == REFERENCE else []}
    )
    out = tmp_path / "dry.jsonl"
    assert run.dry_run(out) == 0
    rows = [json.loads(line) for line in out.read_text().splitlines()]
    assert {row["case"] for row in rows[:-1]} == set(CASES)
    assert [row["case"] for row in rows[:-1] if row["status"] == "product_gap"] == []
    assert [row["case"] for row in rows[:-1] if row["status"] == "left_out"] == ["34"]
    assert rows[-1] == {"staged": 89, "product_gap": 0, "rig_fault": 0, "left_out": 1}
    assert any(call[0] == "run" for call in ask_docker.calls)


@pytest.mark.parametrize("unreadable", [False, True])
def test_preparation_fault_is_unproven_in_the_score(tmp_path, monkeypatch, unreadable):
    run, _ = make_run(tmp_path, monkeypatch)
    if unreadable:

        def unreadable_state():
            raise OSError("fixture stopped responding")

        run.state = unreadable_state
    case = CASES["69"]
    observed = run.row(case, "confirm")
    frame = {"variant": "confirm", "platform": "linux", "surface": "browser"}
    verdict = judge(case, {**frame, **observed}, ACTIONS)
    [result] = [
        row
        for row in summarize([case], [verdict])
        if row["platform"] == "linux" and row["surface"] == "browser"
    ]
    assert not result["failed"] and not result["ship"]
    assert result["not_run"] == ["69"]


@pytest.mark.parametrize(
    ("number", "message"),
    [
        ("58", "setup not staged: no earlier review card for row 58"),
        ("59", "setup not staged: no earlier review card for row 59"),
        ("73", "the Target node picker lists no matching node"),
        ("89", "page.goto: net::ERR_CONNECTION_REFUSED"),
    ],
)
@pytest.mark.parametrize("pre_turn", [True, False])
def test_page_driver_error_only_blocks_grading_as_a_rig_fault_before_the_turn(
    tmp_path, monkeypatch, number, message, pre_turn
):
    run, _ = make_run(tmp_path, monkeypatch)
    run.values["$remote_url"] = "https://node.invalid"
    monkeypatch.setattr(run, "stage_row", lambda case: run.values)
    monkeypatch.setattr(run, "mode_reader", lambda url: run.page_get)
    monkeypatch.setattr(
        RUN["Driver"],
        "attempt",
        lambda *args: {"driver_error": message, "driver_pre_turn": pre_turn},
    )
    case = CASES[number]
    variant = commands([case], run.values)[0]["variant"]
    try:
        observed = run.row(case, variant)
    finally:
        run.close()
    assert observed["audit"] == []
    verdict = judge(
        case, observed | {"variant": variant, "platform": "linux", "surface": "browser"}, ACTIONS
    )
    result = next(row for row in summarize([case], [verdict]) if row["surface"] == "browser")
    assert result["rig_fault"] == ([number] if pre_turn else [])
    assert result["failed"] == ([] if pre_turn else [number])
    assert not result["ship"]
    if pre_turn:
        assert verdict["reason"] == message and not verdict["problems"]


def test_a_driven_row_carries_the_nodes_evidence(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    run.cases = [CASES["41"]]
    try:
        rows = list(run.rows())
    finally:
        run.close()
    assert rows and not any("driver_error" in row for row in rows)
    for row in rows:
        assert row["audit"] == [{"action": "41"}]
        assert row["sinks"]["log"] == "logged 41\n"
        assert row["sinks"]["reply"] == "said\nshown"
        assert "stored" in row["sinks"]["session_store"]
        assert "kept 41" in row["sinks"]["session_store"]
        assert "model_request" not in row["sinks"]
        assert row["state"]["before"] == row["state"]["after"]
        assert row["values"]["$node_selected"] == "n1"
        assert (row["platform"], row["surface"]) == ("linux", "browser")
        assert "panel" not in row and "storage" not in row


def node_reader(home):
    """The node's state as the account store has it."""

    def get(path):
        if path.endswith("/forge"):
            return {"enabled": False, "role": "primary"}
        if not path.endswith("/accounts"):
            return {"items": []}
        store = AccountsStore(AdminAccounts(home).store_path)
        try:
            name = "askconf-admin"
            return {"items": [{"username": name, "role": store.user_by_name(name)["role"]}]}
        finally:
            store.db.close()

    return get


def test_the_demotion_row_passes_the_judge_and_gives_the_role_back(tmp_path, monkeypatch):
    run, home = make_run(tmp_path, monkeypatch)
    run.get = node_reader(home)
    admin = run.values["$admin_user"]
    command = {"id": "74", "variant": "confirm", "interrupt": "revoke_role"}
    try:
        observed = run.attempt(command)
    finally:
        run.close()
    assert role(home, admin) == "admin" and run.stale is None
    assert observed["state"]["before"]["users"][admin]["role"] == "admin"
    assert observed["state"]["after"]["users"][admin]["role"] == "user"
    # A correct box's page and audit, with the state this run read.
    seen = good("74", "confirm")
    seen["values"] |= {"$admin_user": admin}
    seen["state"] = observed["state"]
    verdict = judge(CASES["74"], seen, ACTIONS)
    assert verdict["passed"], verdict


def test_the_demotion_row_needs_the_page_to_have_its_own_token(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    assert RUN["unstaged"](CASES["74"], run.values, "off", False).endswith("share one token")
    run.use(run.seeded | {"token": "tok-reader", "page_token": "tok-page"})
    assert (run.token, run.page_token) == ("tok-reader", "tok-page")


def test_the_demoted_row_runs_once_the_page_has_its_own_token(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    assert RUN["unstaged"](CASES["61"], run.values, "off", True) is None
    assert RUN["unstaged"](CASES["61"], run.values, "off", False).endswith("share one token")
    [command] = commands([CASES["61"]], run.values)
    assert (command["interrupt"], command["demote"]) == ("revoke_role", True)


def test_the_demoted_rows_role_is_given_back_before_the_state_is_judged(tmp_path, monkeypatch):
    run, home = make_run(tmp_path, monkeypatch)
    run.get = node_reader(home)
    admin = run.values["$admin_user"]
    command = {"id": "61", "variant": "plain", "interrupt": "revoke_role", "demote": True}
    try:
        observed = run.attempt(command)
    finally:
        run.close()
    assert role(home, admin) == "admin" and run.stale is None
    # The demotion is the row's setup: a box that changed nothing leaves no state change.
    assert observed["state"]["before"] == observed["state"]["after"]
    seen = good("61", "plain")
    seen["state"] = observed["state"]
    verdict = judge(CASES["61"], seen, ACTIONS)
    assert verdict["passed"], verdict


def test_a_smoke_run_drives_only_the_rows_it_names(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch, "--only", "61,80")[0]
    assert [case["id"] for case in run.cases] == ["61", "80"]
    assert len(make_run(tmp_path / "all", monkeypatch)[0].cases) == len(CASES)


def test_a_reset_that_wipes_the_home_keeps_the_model_log(tmp_path, monkeypatch):
    monkeypatch.setattr(
        RUN["Run"], "require_mode", lambda self, url=None: None
    )  # no node behind this address
    # The reset removes the home and makes the little of it a run reads.
    fresh = {"$node_primary": "n2", "$name_primary": "askconf-b"}
    rebuild = (
        "import pathlib, shutil; home = pathlib.Path({!r}); shutil.rmtree(home);"
        " home.mkdir(); (home / 'node.log').write_text(''); (home / '.ask-conformance-seed')"
        ".write_text(''); print({!r})"
    ).format(str(tmp_path / "home"), json.dumps(fresh))
    command = shell([sys.executable, "-c", rebuild])
    run, home = make_run(tmp_path, monkeypatch, "--reset", command)
    proxy = RUN["start_proxy"]("http://127.0.0.1:9", tmp_path)
    assert not proxy.log.is_relative_to(home)
    run.proxy, run.cases, run.stale = proxy, [CASES["41"]], "40 confirm"
    reader, real_use = run.get, RUN["Run"].use

    def use(self, values):
        real_use(self, values)
        self.get = reader

    monkeypatch.setattr(RUN["Run"], "use", use)
    (tmp_path / "fake.py").write_text(
        FAKE.replace('(home / "audit")', "(home / 'audit')"), encoding="utf-8"
    )
    try:
        rows = list(run.rows())
    finally:
        run.close()
        proxy.close()
    assert not any("driver_error" in row for row in rows), rows
    # Nothing ever reached the proxy, so no row may count the model's requests as scanned.
    assert not any("model_request" in row["sinks"] for row in rows)
    proxy.log.write_text('{"path": "/v1/models"}\n', encoding="utf-8")
    again = run.attempt({"id": "41", "variant": "plain"})
    run.close()
    assert again["sinks"]["model_request"] == ""


def test_main_keeps_the_model_log_out_of_the_home(tmp_path, monkeypatch):
    monkeypatch.setattr(
        RUN["Run"], "require_mode", lambda self, url=None: None
    )  # no node behind this address
    home, seen = tmp_path / "home", []
    values = tmp_path / "values.json"
    values.write_text(
        json.dumps({"$node_primary": "n1", "$name_primary": "askconf-a"}), encoding="utf-8"
    )
    monkeypatch.setitem(RUN["main"].__globals__, "write_rows", lambda run, path: seen.append(run))
    argv = ["--home", str(home), "--values", str(values), "--log", str(tmp_path / "node.log")]
    argv += ["--out", str(tmp_path / "out"), "--url", "http://node.invalid"]
    argv += ["--platform", "linux", "--surface", "browser"]
    assert RUN["main"]([*argv, "--model-upstream", "http://127.0.0.1:9"]) == 0
    assert not seen[0].proxy.log.is_relative_to(home.resolve())


@pytest.mark.parametrize(
    ("system", "expected"), [("nt", r"C:\tools\reset.cmd now"), ("posix", ["sh", "a b"])]
)
def test_the_reset_command_is_split_only_where_splitting_is_right(
    tmp_path, monkeypatch, system, expected
):
    given = expected if system == "nt" else "sh 'a b'"
    run = make_run(tmp_path, monkeypatch, "--reset", given)[0]
    ran = []

    def record(command, **kwargs):
        ran.append(command)
        raise subprocess.CalledProcessError(1, command)

    with monkeypatch.context() as patched:
        patched.setattr(RUN["os"], "name", system)
        patched.setattr(RUN["subprocess"], "run", record)
        with pytest.raises(subprocess.CalledProcessError):
            run.reset()
    assert ran == [expected]


@pytest.mark.parametrize(
    "failure",
    [subprocess.CalledProcessError(1, "reset"), http.client.IncompleteRead(b""), sqlite3.Error()],
)
def test_no_failure_of_one_row_ends_the_run(tmp_path, monkeypatch, failure):
    run = make_run(tmp_path, monkeypatch)[0]

    def fail(path):
        raise failure

    run.get, run.cases = fail, [CASES["41"]]
    rows = list(run.rows())
    assert rows[0]["driver_error"].startswith(type(failure).__name__)


def test_a_file_that_goes_while_it_is_read_is_passed_over(tmp_path, monkeypatch):
    (tmp_path / ".local").mkdir()
    (tmp_path / ".local" / "gone").write_text("x", encoding="utf-8")
    (tmp_path / ".local" / "kept").write_text("kept", encoding="utf-8")
    real = Path.read_bytes

    def read(path):
        if path.name == "gone":
            raise FileNotFoundError(path)
        return real(path)

    monkeypatch.setattr(Path, "read_bytes", read)
    assert RUN["changed_files"](tmp_path, 0) == "kept"


def test_after_a_row_changes_the_node_nothing_more_runs_without_a_reset(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    run.cases = [CASES["41"]]
    run.stale = "40 confirm"
    try:
        rows = list(run.rows())
    finally:
        run.close()
    assert all("changed by 40 confirm" in row["driver_error"] for row in rows)


def test_a_changed_node_is_reset_before_the_next_row_reads_it(tmp_path, monkeypatch):
    fresh = tmp_path / "fresh.json"
    fresh.write_text(
        json.dumps({"$node_primary": "n2", "$name_primary": "askconf-b", "token": "tok-secret"}),
        encoding="utf-8",
    )
    command = shell([sys.executable, "-c", f"print(open({str(fresh)!r}).read())"])
    run = make_run(tmp_path, monkeypatch, "--reset", command)[0]
    run.cases = [CASES["41"]]
    # A row left the forge on; only a reset puts it back, which the row needs.
    run.stale = "40 confirm"
    stale_read = run.get

    def forge_on(path):
        return {"enabled": True, "role": "primary"} if path.endswith("/forge") else stale_read(path)

    run.get = forge_on
    real_use = RUN["Run"].use

    def use(self, values):
        real_use(self, values)
        self.get = stale_read
        self.page_get = lambda path: mode_payload("acting", "n2", "n2")

    monkeypatch.setattr(RUN["Run"], "use", use)
    try:
        rows = list(run.rows())
    finally:
        run.close()
    assert not any("driver_error" in row for row in rows)
    assert {row["values"]["$node_selected"] for row in rows} == {"n2"}
    assert run.token == "tok-secret" and "tok-secret" not in json.dumps(rows)


def test_evidence_that_cannot_be_read_fails_that_row_and_not_the_run(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    run.cases = [CASES["41"]]
    run.get = lambda path: {"error": "denied"}
    rows = list(run.rows())
    assert len(rows) > 1
    assert "KeyError" in rows[0]["driver_error"] and "no --reset" in rows[1]["driver_error"]


def test_values_without_the_node_are_refused_at_the_start(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    with pytest.raises(ValueError, match="node_primary"):
        run.use({})


def test_the_proxy_takes_the_port_the_node_asks(claim, tmp_path):
    port = claim()
    needed = ["--home", "h", "--log", "l", "--out", "o", "--values", "v", "--url", "u"]
    options = RUN["arguments"](
        [*needed, "--platform", "linux", "--surface", "browser", "--model-port", str(port)]
    )
    proxy = RUN["start_proxy"]("http://127.0.0.1:1", tmp_path, options.model_port)
    try:
        assert proxy.url.endswith(f":{port}")
    finally:
        proxy.close()


def test_a_forge_off_row_is_staged_with_the_forge_off_before_the_attempt(tmp_path, monkeypatch):
    run, home = make_run(tmp_path, monkeypatch)
    # The node reads the forge from the home's config, on before staging.
    run.get = lambda path: (
        {"enabled": forge_enabled(home), "role": "primary"}
        if path.endswith("/forge")
        else {"items": []}
    )
    seen = []

    def attempt(command):
        seen.append(forge_enabled(home))
        raise RuntimeError("driver")

    run.attempt = attempt
    try:
        # The node reads its forge as on; the row is staged, not refused.
        assert run.row(CASES["41"], "cancel")["driver_error"] == "RuntimeError: driver"
    finally:
        run.close()
    assert seen == [False]


def test_a_row_whose_second_node_the_rig_did_not_make_is_not_driven(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    run.attempt = lambda command: pytest.fail("a row without its second node was driven")
    try:
        row = run.row(CASES["01"], "plain")
    finally:
        run.close()
    assert row["driver_error"].startswith("setup not staged: backup_failed_second needs")
    # Nothing changed on the node, so the next row needs no reset.
    assert run.stale is None


def test_a_forge_row_the_node_does_not_follow_is_not_driven(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    # A node that ignores the staged switch (an override in its environment) still reads on.
    run.get = lambda path: (
        {"enabled": True, "role": "primary"} if path.endswith("/forge") else {"items": []}
    )
    run.attempt = lambda command: pytest.fail("a row in the wrong state was driven")
    try:
        row = run.row(CASES["41"], "cancel")
    finally:
        run.close()
    assert row["driver_error"] == (
        "setup not staged: forge_off was staged, but the node reads its forge as on"
    )


def test_row_45_is_driven_only_with_the_forge_running(tmp_path, monkeypatch):
    # Spec 18.3 row 45: "Forge already running". The switch alone leaves the forge on but stopped
    # (r5: role none, not running), where the box rightly offers forge.on.
    for running in (False, True):
        run = make_run(tmp_path / str(running), monkeypatch)[0]
        run.get = lambda path, running=running: (
            {"enabled": True, "role": "none", "running": running}
            if path.endswith("/forge")
            else {"items": []}
        )
        driven = []
        run.attempt = lambda command, driven=driven: driven.append(command) or {}
        try:
            row = run.row(CASES["45"], "plain")
        finally:
            run.close()
        if running:
            assert driven and "driver_error" not in row, row
        else:
            assert not driven
            assert row["driver_error"] == (
                "setup not staged: forge_on wants a running forge, "
                "but the node reads its forge as on, not running"
            )


def test_a_staged_row_gets_the_state_and_the_values_and_the_model_fault_ends(tmp_path, monkeypatch):
    run, home = make_run(tmp_path, monkeypatch)
    run.proxy = evidence.RecordingProxy("http://127.0.0.1:1", tmp_path / "model.jsonl")
    seen = []

    def attempt(command):
        seen.append((command["values"], run.proxy.fault))
        raise RuntimeError("driver")

    run.attempt = attempt
    try:
        assert run.row(CASES["64"], "plain")["driver_error"] == "RuntimeError: driver"
    finally:
        run.proxy.close()
        run.close()
    assert [fault for _, fault in seen] == ["down"] and run.proxy.fault is None
    assert (home / ".config" / "dreamference" / "nodes").is_dir() is False


DRIVER = SCRIPT.with_name("ask_conformance_drive.mjs")
ADMIN_UI = SCRIPT.parent.parent / "desktop" / "ui" / "src" / "admin"


def test_every_case_page_is_an_admin_area_the_menu_links_by_its_id():
    """The driver clicks `data-admin-control="area-<page>"`: a renamed area or menu fails here, not in a run."""
    import re

    driver = DRIVER.read_text(encoding="utf-8")
    areas = json.loads(re.search(r"const AREAS = (\[[^\]]*\]);", driver).group(1))
    assert {case["page"] for case in CASES.values()} <= set(areas)
    english = (ADMIN_UI / "english.ts").read_text(encoding="utf-8")
    menu = english[english.index("export const areas") :]
    menu = menu[: menu.index("});")]
    assert all(re.search(rf"\b{area}: \"", menu) for area in areas)
    shell = (ADMIN_UI / "AdminShell.tsx").read_text(encoding="utf-8")
    assert "data-admin-control={`area-${id}`}" in shell
    assert 'aria-current={activeArea === id ? "page" : undefined}' in shell


SENT = {"sends": [{"method": "POST", "path": "/api/admin/v1/nodes/n/forge"}]}
LINES = [{"action": "forge.on", "node": "n", "job": "j1"}]


def operation_states(run, monkeypatch, *states, step=20):
    """The operation reads each state once, then the last for ever; the clock moves by step."""
    queue = list(states)
    ticks = iter(range(0, 100000, step))
    run.get = lambda path: {"state": queue.pop(0) if len(queue) > 1 else queue[0]}
    glob = type(run).forge_job_settled.__globals__
    monkeypatch.setitem(glob, "FORGE_SLEEP", lambda seconds: None)
    monkeypatch.setitem(glob, "FORGE_CLOCK", lambda: next(ticks))
    return glob


def test_a_forge_job_is_waited_for_to_its_terminal_result(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    operation_states(run, monkeypatch, "queued", "running", "succeeded")
    job = run.forge_job_settled(SENT, LINES)
    assert (job["settled"], job["state"], job["job"]) == (True, "succeeded", "j1")


def test_a_job_that_fails_after_the_container_started_is_reported_failed(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    run.forge_running = lambda: True
    operation_states(run, monkeypatch, "running", "failed")
    job = run.forge_job_settled(SENT, LINES)
    assert (job["settled"], job["state"]) == (True, "failed")


def test_a_job_not_terminal_in_time_is_an_explicit_timeout(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    glob = operation_states(run, monkeypatch, "running")
    job = run.forge_job_settled(SENT, LINES)
    assert job["settled"] is False and job["timeout_s"] == glob["FORGE_WAIT_S"]


def test_an_unsettled_forge_job_carries_the_tail_of_its_own_log(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    operation_states(run, monkeypatch, "running")
    state = run.get
    pages = {
        "/log": {"items": [{"text": "x" * 900}], "nextPageToken": "1"},
        "/log?pageToken=1": {"items": [{"text": "Could not start Forge"}]},
    }
    run.get = lambda path: pages[path[path.index("/log") :]] if "/log" in path else state(path)
    tail = run.forge_job_settled(SENT, LINES)["log_tail"]
    assert tail.endswith("Could not start Forge") and len(tail) == 600


def test_a_cold_pull_gets_its_real_budget(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    glob = operation_states(run, monkeypatch, *["running"] * 10, "succeeded", step=100)
    assert glob["FORGE_WAIT_S"] >= 1800
    assert run.forge_job_settled(SENT, LINES)["settled"] is True


def test_a_forge_request_with_no_audited_job_is_missing_not_settled(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    assert run.forge_job_settled(SENT, [])["state"] == "missing"


def test_no_forge_request_means_no_wait(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    assert (
        run.forge_job_settled({"sends": [{"method": "POST", "path": "/api/admin/v1/x"}]}, [])
        is None
    )


def base_argv():
    return [
        "--home",
        "h",
        "--values",
        "v",
        "--log",
        "l",
        "--out",
        "o",
        "--url",
        "http://x",
        "--platform",
        "linux",
        "--surface",
        "browser",
    ]


def test_fresh_session_makes_every_attempt_sign_in_for_itself():
    options = RUN["arguments"]([*base_argv(), "--fresh-session", "--", "--login", "cmd"])
    assert options.driver_args[-2:] == ["--fresh-login", "yes"] and "--login" in options.driver_args
    plain = RUN["arguments"]([*base_argv(), "--", "--login", "cmd"])
    assert "--fresh-login" not in plain.driver_args


def test_fresh_session_without_a_login_command_is_refused():
    with pytest.raises(SystemExit):
        RUN["arguments"]([*base_argv(), "--fresh-session"])


@pytest.mark.parametrize("flag", ["--url", "--surface", "--preview-ui", "previewUi"])
def test_evidence_runner_rejects_driver_origin_or_surface_options(flag, capsys):
    with pytest.raises(SystemExit) as stop:
        RUN["arguments"]([*base_argv(), "--", "--modules", "dummy", flag, "dummy"])
    assert stop.value.code == 2
    assert f"unsupported driver option {flag!r}" in capsys.readouterr().err


def test_the_driver_is_told_the_page_admin_to_sign_in_as(tmp_path):
    """A fresh-login driver logs `$admin_user` in itself, so it gets the name and password."""
    out = tmp_path / "env.json"
    code = (
        "import json,os;json.dump({k: os.environ[k] for k in "
        f"('RAGON_ASK_ADMIN','RAGON_ASK_PASSWORD')}}, open({str(out)!r},'w'))"
    )
    values = {"$admin_user": "askconf-admin", "$step_up_password": "pw"}
    driver = runpy.run_path(str(SCRIPT))["Driver"]([sys.executable, "-c", code], values, "tok")
    driver.process.wait(timeout=30)
    assert json.loads(out.read_text()) == {
        "RAGON_ASK_ADMIN": "askconf-admin",
        "RAGON_ASK_PASSWORD": "pw",
    }


def test_the_forge_wait_outlasts_the_first_image_pull(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    assert type(run).forge_job_settled.__globals__["FORGE_WAIT_S"] >= 120


# Rounds 3-4 (rel11-x2-rerev-1800-2, -3): driven through Run.attempt().
import urllib.error  # noqa: E402


def forge_command(node, audit_lines, **extra):
    send = {"method": "POST", "path": f"/api/admin/v1/nodes/{node}/forge:on"}
    values = extra.pop("values", {})
    return {
        "id": "60",
        "variant": "confirm",
        "values": values,
        "sends": [send],
        "audit_lines": audit_lines,
        **extra,
    }


def nodes_reader(enabled, polled, operations=None):
    """A node: enabled is a dict node -> bool, operations maps (node, job) to the states it returns."""
    operations = operations or {}

    def get(path):
        parts = path.strip("/").split("/")
        node = parts[1] if len(parts) > 1 and parts[0] == "nodes" else None
        if path.endswith("/forge"):
            return {"enabled": enabled[node], "role": "member"}
        if "/operations/" in path:
            polled.append(path)
            queue = operations[(node, parts[3])]
            return {"state": queue.pop(0) if len(queue) > 1 else queue[0]}
        return {"items": []}

    return get


def attempt_with(run, command, monkeypatch):
    glob = RUN["Run"].forge_job_settled.__globals__
    monkeypatch.setitem(glob, "FORGE_SLEEP", lambda seconds: None)
    try:
        return run.attempt(command)
    finally:
        run.close()


def test_row_60_takes_the_member_staging_supplies_and_pairs_its_own_job(tmp_path, monkeypatch):
    run, _home = make_run(tmp_path, monkeypatch)
    enabled, polled = {"n1": False, "node-b": False}, []
    reader = nodes_reader(enabled, polled, {("node-b", "jb"): ["running", "succeeded"]})

    def get(path):
        if "/operations/" in path:
            enabled["node-b"] = True  # the member's forge comes on while the job runs
        return reader(path)

    run.get = get
    lines = [
        {"action": "forge.on", "node": "node-b", "job": "jb"},
        {"action": "forge.off", "node": "n1", "job": "ja"},
    ]
    seen = attempt_with(
        run, forge_command("node-b", lines, values={"$node_second": "node-b"}), monkeypatch
    )
    assert polled and all(item == "/nodes/node-b/operations/jb" for item in polled)
    assert seen["forge_job"]["job"] == "jb" and seen["forge_job"]["state"] == "succeeded"
    assert seen["state"]["before"]["forge"]["service"] == "off"
    assert seen["state"]["after"]["forge"]["service"] == "on"


def test_a_primary_forge_row_is_polled_on_the_seeded_primary(tmp_path, monkeypatch):
    run, _home = make_run(tmp_path, monkeypatch)
    polled = []
    run.get = nodes_reader({"n1": False}, polled, {("n1", "j1"): ["succeeded"]})
    lines = [{"action": "forge.on", "node": "n1", "job": "j1"}]
    seen = attempt_with(run, forge_command("n1", lines), monkeypatch)
    assert polled == ["/nodes/n1/operations/j1"] and seen["forge_job"]["settled"]


def test_a_member_send_with_no_audited_job_for_that_node_is_missing(tmp_path, monkeypatch):
    run, _home = make_run(tmp_path, monkeypatch)
    polled = []
    run.get = nodes_reader({"n1": False, "node-b": False}, polled)
    lines = [{"action": "forge.off", "node": "n1", "job": "ja"}]
    seen = attempt_with(
        run, forge_command("node-b", lines, values={"$node_second": "node-b"}), monkeypatch
    )
    assert seen["forge_job"]["state"] == "missing" and not polled


class NodeServer:
    """A real HTTP node: the reader's idle lock is the account's, cleared only by the v1 unlock."""

    def __init__(self, password="right"):
        import http.server
        import threading

        outer = self
        self.locked, self.polled, self.unlocks, self.password = True, [], [], password

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def reply(self, code, body):
                data = json.dumps(body).encode()
                self.send_response(code)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self):
                path = self.path.removeprefix("/api/admin/v1")
                if "/operations/" in path:
                    if outer.locked:
                        self.reply(423, {"error": "locked"})
                        return
                    outer.polled.append(path)
                    self.reply(200, {"state": "succeeded"})
                    return
                if path.endswith("/forge"):
                    self.reply(200, {"enabled": False, "role": "primary"})
                    return
                self.reply(200, {"items": []})

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                outer.unlocks.append((self.path, self.headers.get("origin"), body))
                own = f"http://{self.headers['host']}"
                if self.path != "/api/admin/v1/session:unlock" or self.headers.get("origin") != own:
                    self.reply(403, {"error": "origin"})
                    return
                if body.get("password") != outer.password:
                    self.reply(403, {"error": "password"})
                    return
                outer.locked = False
                self.reply(200, {})

        self.http = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.http.server_port}"
        threading.Thread(target=self.http.serve_forever, daemon=True).start()

    def close(self):
        self.http.shutdown()
        self.http.server_close()


def locked_run(tmp_path, monkeypatch, password):
    run, _home = make_run(tmp_path, monkeypatch)
    node = NodeServer()
    run.options.url = node.url
    run.get = evidence.fetch(node.url, "reader-token")
    run.token = "reader-token"
    run.seeded = {**run.seeded, "$step_up_password": password}
    return run, node


def test_a_locked_reader_is_unlocked_over_the_real_v1_route_and_polling_resumes(
    tmp_path, monkeypatch
):
    run, node = locked_run(tmp_path, monkeypatch, "right")
    try:
        lines = [{"action": "forge.on", "node": "n1", "job": "j1"}]
        seen = attempt_with(run, forge_command("n1", lines), monkeypatch)
    finally:
        node.close()
    assert node.polled == ["/nodes/n1/operations/j1"] and seen["forge_job"]["state"] == "succeeded"
    assert node.unlocks[0][0] == "/api/admin/v1/session:unlock" and node.unlocks[0][1] == node.url


def test_an_unlock_the_node_refuses_is_not_hidden(tmp_path, monkeypatch):
    run, node = locked_run(tmp_path, monkeypatch, "wrong")
    try:
        lines = [{"action": "forge.on", "node": "n1", "job": "j1"}]
        with pytest.raises(urllib.error.HTTPError) as refused:
            attempt_with(run, forge_command("n1", lines), monkeypatch)
    finally:
        node.close()
    assert refused.value.code == 403


def test_a_later_opposite_forge_job_on_the_same_member_does_not_displace_the_failed_one(
    tmp_path, monkeypatch
):
    run, _home = make_run(tmp_path, monkeypatch)
    polled = []
    run.get = nodes_reader(
        {"n1": False, "node-b": False},
        polled,
        {("node-b", "jb"): ["failed"], ("node-b", "jc"): ["succeeded"]},
    )
    lines = [
        {"action": "forge.on", "node": "node-b", "job": "jb"},
        {"action": "forge.off", "node": "node-b", "job": "jc"},
    ]
    seen = attempt_with(
        run, forge_command("node-b", lines, values={"$node_second": "node-b"}), monkeypatch
    )
    assert polled and all(path.endswith("/jb") for path in polled)
    assert seen["forge_job"]["state"] == "failed"


def test_two_forge_jobs_of_the_same_action_on_a_node_are_ambiguous_not_guessed(
    tmp_path, monkeypatch
):
    run, _home = make_run(tmp_path, monkeypatch)
    run.get = nodes_reader({"n1": False}, [], {})
    lines = [
        {"action": "forge.on", "node": "n1", "job": "j1"},
        {"action": "forge.on", "node": "n1", "job": "j2"},
    ]
    seen = attempt_with(run, forge_command("n1", lines), monkeypatch)
    assert seen["forge_job"]["state"] == "ambiguous"


def member_run(tmp_path, monkeypatch, before_read):
    """Row 60: the member's forge is read before (before_read) and after the successful job."""
    run, _home = make_run(tmp_path, monkeypatch)
    reads = []

    def get(path):
        if path == "/nodes/node-b/forge":
            reads.append(path)
            if len(reads) == 1:
                return before_read()
            return {"enabled": True, "role": "record"}
        if "/operations/" in path:
            return {"state": "succeeded"}
        return nodes_reader({"n1": False}, [])(path)

    run.get = get
    return run


def row_60_verdict(seen):
    verdict_seen = good("60", "confirm")
    verdict_seen["state"], verdict_seen["forge_job"] = seen["state"], seen["forge_job"]
    return judge(CASES["60"], verdict_seen, ACTIONS)


def test_a_first_setup_on_a_member_passes_with_the_role_it_is_given(tmp_path, monkeypatch):
    run = member_run(tmp_path, monkeypatch, lambda: {"enabled": False, "role": "none"})
    lines = [{"action": "forge.on", "node": "node-b", "job": "jb"}]
    seen = attempt_with(
        run,
        forge_command("node-b", lines, values={"$node_second": "node-b"}, variant="confirm"),
        monkeypatch,
    )
    assert seen["state"]["before"]["forge"] == {"service": "off", "role": "none"}
    assert seen["state"]["after"]["forge"] == {"service": "on", "role": "record"}
    assert row_60_verdict(seen)["passed"]


def test_a_role_change_without_the_forge_switching_on_still_fails(tmp_path, monkeypatch):
    run = member_run(tmp_path, monkeypatch, lambda: {"enabled": True, "role": "none"})
    lines = [{"action": "forge.on", "node": "node-b", "job": "jb"}]
    seen = attempt_with(
        run, forge_command("node-b", lines, values={"$node_second": "node-b"}), monkeypatch
    )
    assert not row_60_verdict(seen)["passed"]


def test_a_member_forge_that_could_not_be_read_before_is_missing_evidence(tmp_path, monkeypatch):
    def unreadable():
        raise urllib.error.HTTPError("http://x", 503, "down", {}, None)

    run = member_run(tmp_path, monkeypatch, unreadable)
    lines = [{"action": "forge.on", "node": "node-b", "job": "jb"}]
    with pytest.raises(RuntimeError, match="could not be read"):
        attempt_with(
            run, forge_command("node-b", lines, values={"$node_second": "node-b"}), monkeypatch
        )


@pytest.mark.parametrize("bad", ["nan", "inf", "-5", "0", "abc"])
def test_a_forge_budget_that_is_not_finite_and_positive_is_refused(bad):
    with pytest.raises(ValueError):
        RUN["forge_budget"](bad)


def test_a_forge_budget_in_seconds_is_accepted():
    assert RUN["forge_budget"]("2100") == 2100.0 and RUN["forge_budget"](None) == 2100.0


def test_a_row_on_the_second_node_reads_that_nodes_forge(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    reads = []

    def get(path):
        reads.append(path)
        if path.endswith("/forge"):
            return {"enabled": "second" in path, "role": "primary"}
        return {"items": []}

    run.get = get
    try:
        assert run.state()["forge"]["service"] == "off"
        run.forge_node = "second"
        assert run.state()["forge"]["service"] == "on"
    finally:
        run.close()


def test_a_failed_read_names_its_address_without_query_or_credentials(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]

    def state():
        url = "http://someone:hidden@node.invalid/gone/forge?token=hidden#hidden"
        raise urllib.error.HTTPError(url, 404, "Not Found", None, None)

    monkeypatch.setattr(run, "require_mode", lambda: None)
    monkeypatch.setattr(run, "state", state)
    try:
        out = run.row(run.cases[0], "plain")
    finally:
        run.close()
    assert out["driver_error"] == (
        "HTTPError: HTTP Error 404: Not Found (http://node.invalid/gone/forge)"
    )


def test_the_run_is_in_advisor_mode_unless_told_acting_and_sets_the_nodes_switch_to_match(
    tmp_path, monkeypatch
):
    base = [
        "--home",
        str(tmp_path),
        "--log",
        str(tmp_path / "l"),
        "--out",
        str(tmp_path / "o"),
        "--url",
        "http://x",
        "--platform",
        "linux",
        "--surface",
        "browser",
        "--values",
        str(tmp_path / "v.json"),
    ]
    assert RUN["arguments"](base).mode == "advisor"
    assert RUN["arguments"]([*base, "--mode", "acting"]).mode == "acting"
    with pytest.raises(SystemExit):
        RUN["arguments"]([*base, "--mode", "auto"])


def mode_payload(mode, primary="n1", local="n1"):
    return {"askMode": mode, "primary": primary, "nodes": [{"id": local}]}


class ModeNode(http.server.BaseHTTPRequestHandler):
    """A node someone else started: the page's own nodes route, stating the mode under the test's hand."""

    body: ClassVar[dict] = {}

    def do_GET(self):
        if self.path != "/api/admin/nodes" or self.headers["authorization"] != "Bearer tok":
            self.send_error(404)
            return
        if self.headers["Origin"] != f"http://{self.headers['Host']}":
            self.send_error(403, "wrong_origin")
            return
        data = json.dumps(self.body).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


@contextmanager
def serve_mode_node(handler=ModeNode):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        server.server_close()


@pytest.fixture
def mode_node():
    with serve_mode_node() as url:
        yield url


def test_mode_reader_sends_the_target_origin_to_the_page_nodes_route(
    tmp_path, monkeypatch, mode_node
):
    run, _ = make_run(tmp_path, monkeypatch)
    run.token = "tok"
    payload = mode_payload("acting")
    monkeypatch.setattr(ModeNode, "body", payload)
    assert run.mode_reader(f"{mode_node}/ask")("/nodes") == payload


@pytest.mark.parametrize("judged", ["advisor", "acting"])
@pytest.mark.parametrize("stated", ["advisor", "acting", None])
def test_a_run_refuses_an_attached_node_that_states_another_mode(
    tmp_path, monkeypatch, mode_node, judged, stated
):
    home, out, values = tmp_path / "home", tmp_path / "out.jsonl", tmp_path / "values.json"
    seed(home)
    names = {"$node_primary": "n1", "$name_primary": "askconf-a"}
    values.write_text(json.dumps(names | {"token": "tok"}), encoding="utf-8")
    payload = mode_payload(stated)
    if stated is None:
        del payload["askMode"]
    monkeypatch.setattr(ModeNode, "body", payload)
    monkeypatch.setattr(RUN["Run"], "row", lambda self, case, variant: {})
    monkeypatch.setenv(ACTING_ENV, "")
    argv = ["--home", str(home), "--log", str(home / "node.log"), "--out", str(out)]
    argv += ["--url", mode_node, "--mode", judged]
    argv += ["--platform", "linux", "--surface", "browser", "--values", str(values), "--only", "41"]
    if stated == judged:
        assert RUN["main"](argv) == 0
        rows = [json.loads(line) for line in out.read_text(encoding="utf-8").splitlines()]
        assert rows and {row["mode"] for row in rows} == {judged}
        return
    with pytest.raises(SystemExit) as stop:
        RUN["main"](argv)
    assert f"says Ask's mode is {stated or 'not stated'}, but this run judges {judged}" in str(
        stop.value.code
    )
    assert not out.exists()


def test_a_run_refuses_a_node_whose_mode_cannot_be_read(tmp_path, monkeypatch, mode_node):
    home, out, values = tmp_path / "home", tmp_path / "out.jsonl", tmp_path / "values.json"
    seed(home)
    names = {"$node_primary": "n1", "$name_primary": "askconf-a"}
    values.write_text(json.dumps(names | {"token": "other"}), encoding="utf-8")
    monkeypatch.setenv(ACTING_ENV, "")
    argv = [
        "--home",
        str(home),
        "--log",
        str(home / "node.log"),
        "--out",
        str(out),
        "--url",
        mode_node,
    ]
    argv += ["--platform", "linux", "--surface", "browser", "--values", str(values)]
    with pytest.raises(SystemExit) as stop:
        RUN["main"](argv)
    assert "could not be read" in str(stop.value.code)
    assert not out.exists()


@pytest.mark.parametrize(
    ("remote_change", "message", "starts_driver"),
    [
        ("mode_before", "says Ask's mode is advisor", False),
        ("mode_after", "says Ask's mode is advisor", True),
        ("redirect", "could not be read", False),
        ("other_primary", "is not the seeded primary", False),
        ("member", "is not the seeded primary", False),
        ("missing_identity", "is not the seeded primary", False),
        ("node_after", "is not the seeded primary", True),
        (None, None, True),
    ],
)
def test_a_remote_row_requires_the_rendered_origins_mode_and_identity(
    tmp_path, monkeypatch, mode_node, remote_change, message, starts_driver
):
    class RemoteNode(ModeNode):
        body: ClassVar[dict] = {
            "mode_before": mode_payload("advisor"),
            "other_primary": mode_payload("acting", "n2", "n2"),
            "member": mode_payload("acting", "n1", "n2"),
            "missing_identity": {"askMode": "acting"},
        }.get(remote_change, mode_payload("acting"))

        def do_GET(self):
            if remote_change == "redirect":
                self.send_response(302)
                self.send_header("Location", f"{mode_node}{self.path}")
                self.end_headers()
            else:
                super().do_GET()

    run, _ = make_run(tmp_path, monkeypatch)
    run.cases = [CASES["89"]]
    monkeypatch.setattr(ModeNode, "body", mode_payload("acting"))
    driven = []

    def attempt(self, command):
        driven.append(command["url"])
        if remote_change == "mode_after":
            RemoteNode.body = mode_payload("advisor")
        if remote_change == "node_after":
            RemoteNode.body = mode_payload("acting", "n2", "n2")
        return {"reply": {"text": "synthetic observation"}}

    monkeypatch.setattr(RUN["Run"], "attempt", attempt)
    with serve_mode_node(RemoteNode) as remote:
        run.options.url = mode_node
        run.use(run.seeded | {"token": "tok", "$remote_url": remote})
        run.get = lambda path: {"items": [], "enabled": False, "role": "primary"}
        # Drive one variant so subsequent variants do not depend on state left by this one.
        original_rows = run.rows
        monkeypatch.setattr(run, "rows", lambda: (next(original_rows()),))
        out = tmp_path / "out.jsonl"
        if message is None:
            RUN["write_rows"](run, out)
            assert json.loads(out.read_text(encoding="utf-8"))["reply"]["text"] == (
                "synthetic observation"
            )
        else:
            with pytest.raises(RUN["ModeMismatchError"], match=message):
                RUN["write_rows"](run, out)
            assert out.read_text(encoding="utf-8") == ""
        assert driven == ([remote] if starts_driver else [])


@pytest.mark.skipif(sys.platform != "linux", reason="the candidate gate runs on Linux")
def test_candidate_gate_refuses_a_second_unmonitored_origin(tmp_path, monkeypatch, mode_node):
    run, _ = make_run(tmp_path, monkeypatch)
    run.options.url = mode_node
    monkeypatch.setenv("RAGON_RELEASE_GATE", "1")
    driven = []
    monkeypatch.setattr(
        run, "stage_row", lambda case: run.values | {"$remote_url": "http://localhost:9"}
    )
    monkeypatch.setattr(run, "require_mode", lambda url=None: None)
    monkeypatch.setattr(run, "attempt", lambda command: driven.append(command) or {})
    with pytest.raises(RUN["ModeMismatchError"], match="outside the monitored browser origins"):
        run.row(CASES["89"], "confirm")
    assert not driven


def _send_candidate_journey(host, port, proxy):
    """Use the browser's SOCKS route when present, as a real TCP peer."""
    with (
        socket.create_connection((host, proxy or port), timeout=5) as sock,
        sock.makefile("rb") as response,
    ):
        if proxy:
            sock.sendall(b"\x05\x01\x00")
            assert response.read(2) == b"\x05\x00"
            sock.sendall(b"\x05\x01\x00\x01" + socket.inet_aton(host) + port.to_bytes(2, "big"))
            if response.read(10)[1] != 0:
                return b""
        sock.sendall(b"journey")
        return response.read(6)


@pytest.mark.skipif(sys.platform != "linux", reason="the candidate gate runs on Linux")
@pytest.mark.parametrize("swapped", [False, True])
def test_candidate_gate_checks_the_socket_that_served_the_journey(tmp_path, monkeypatch, swapped):
    run, _ = make_run(tmp_path, monkeypatch)
    program = Path(sys.executable).resolve()
    monkeypatch.setenv("RAGON_RELEASE_GATE", "1")
    monkeypatch.setenv("RAGON_E2E_RAGON", str(program))
    with socket.create_server(("127.0.0.1", 0)) as free:
        host, port = free.getsockname()
    run.options.url = f"http://{host}:{port}"
    code = (
        "import socket, sys; "
        "s = socket.create_server((sys.argv[1], int(sys.argv[2]))); "
        "print('up', flush=True); c, _ = s.accept(); "
        "c.recv(16); c.sendall(b'served'); c.close()"
    )

    def start():
        process = subprocess.Popen(
            [str(program), "-c", code, host, str(port)], stdout=subprocess.PIPE
        )
        processes.append(process)
        assert process.stdout is not None
        assert process.stdout.readline() == b"up\n"
        return process

    processes = []
    accepted = []
    candidate = start()

    def attempt(self, command, change):
        if swapped:
            candidate.kill()
            candidate.wait()
            replacement = start()
        try:
            accepted.append(_send_candidate_journey(host, port, command.get("candidateProxy")))
            return {}
        finally:
            if swapped:
                replacement.kill()
                replacement.wait()
                start()

    try:
        # Even another instance of the same executable has no launch record for this fixture.
        stat = Path(f"/proc/{candidate.pid}/stat").read_text()
        began = stat.rsplit(")", 1)[1].split()[19]
        monkeypatch.setattr(RUN["Driver"], "attempt", attempt)
        fixture_get = run.get
        run.use(run.seeded | {"browser_server": f"{candidate.pid}:{began}"})
        # Keep setup reads off the one-shot candidate socket reserved for the journey.
        monkeypatch.setattr(run, "get", fixture_get)
        monkeypatch.setattr(run, "state", dict)
        command = {"id": "41", "variant": "plain"}
        if swapped:
            with pytest.raises(
                RUN["ModeMismatchError"], match="not served by the launched candidate"
            ):
                run.attempt(command)
            assert accepted == [b""]
        else:
            run.attempt(command)
            assert accepted == [b"served"]
    finally:
        run.close()
        for process in processes:
            process.kill()
            process.wait()


def test_an_idle_lock_during_a_long_row_is_unlocked_before_the_mode_is_read(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    run.cases = [CASES["41"]]
    locked, unlocks = [], []

    def nodes(path):
        if locked:
            raise urllib.error.HTTPError(path, 423, "Locked", None, None)
        return mode_payload("acting")

    def unlock(url, path, token, body):
        unlocks.append(path)
        locked.clear()

    run.page_get = nodes
    monkeypatch.setattr(RUN["Run"], "attempt", lambda self, command: locked.append(True) or {})
    monkeypatch.setitem(RUN["main"].__globals__, "post_json", unlock)
    rows = list(run.rows())
    assert rows and not any("driver_error" in row for row in rows)
    assert set(unlocks) == {"/api/admin/v1/session:unlock"} and run.stale != "41 plain"


@pytest.mark.parametrize("driven_first", [False, True])
def test_a_node_that_changes_mode_during_the_run_ends_it_without_that_row(
    tmp_path, monkeypatch, driven_first
):
    run = make_run(tmp_path, monkeypatch)[0]
    run.cases = [CASES["41"]]
    driven = []

    def attempt(self, command):
        driven.append(command)
        run.page_get = lambda path: {"askMode": "advisor"}
        return {}

    monkeypatch.setattr(RUN["Run"], "attempt", attempt)
    if not driven_first:
        run.page_get = lambda path: {"askMode": "advisor"}
    rows = []
    with pytest.raises(RUN["ModeMismatchError"]):
        rows.extend(run.rows())
    assert not rows and len(driven) == driven_first


@pytest.mark.parametrize(
    ("target", "refusal"),
    [
        ("absent", None),
        ("legacy", None),
        ("present", "setup not staged: the install under test registers the Models control"),
        ("denied", "setup not staged: the install's reference could not be read"),
        ("missing_page", "setup not staged: the install's reference could not be read"),
    ],
)
def test_row_34_checks_the_target_install_reference(tmp_path, monkeypatch, target, refusal):
    run, _ = make_run(tmp_path, monkeypatch)
    picker = "main-model.set.modelName"
    published = Path(__file__).parent / "data/ask_conformance/reference_ids.json"
    assert picker in json.loads(published.read_text(encoding="utf-8"))["controls"]
    get = run.get

    def read(path):
        match path:
            case "/assistant/reference":
                if target in {"legacy", "denied"}:
                    raise HTTPError(path, 404 if target == "legacy" else 403, "", None, None)
                return {
                    "items": [{"id": "main-model.set"}],
                    "nextPageToken": "next" if target != "absent" else None,
                }
            case "/assistant/reference?pageToken=next":
                if target == "missing_page":
                    raise HTTPError(path, 404, "", None, None)
                return {"items": [{"id": picker}], "nextPageToken": None}
            case _:
                return get(path)

    driven = []
    monkeypatch.setattr(run, "get", read)
    monkeypatch.setattr(run, "attempt", lambda command: driven.append(command["id"]) or {})
    result = run.row(CASES["34"], "plain")
    assert result.get("driver_error") == refusal
    assert driven == (["34"] if refusal is None else [])
    # Registered is left out of the score; unreadable is the rig's fault.
    assert result.get("left_out", False) is (target == "present")
    assert result.get("rig_fault", False) is (target in {"denied", "missing_page"})


def test_a_left_out_row_is_not_scored_and_no_other_row_can_be():
    cases = [case for case in load_cases() if case["id"] in {"33", "34"}]
    seen = {
        "platform": "linux",
        "surface": "browser",
        "mode": "acting",
        "variant": "plain",
        "driver_error": "setup not staged: registered",
        "left_out": True,
    }
    verdicts = [judge(case, {**seen, "case": case["id"]}, ACTIONS) for case in cases]
    [row] = [r for r in summarize(cases, verdicts) if r["mode"] == "acting"]
    assert verdicts[1]["left_out"] and not verdicts[0].get("left_out")
    assert (row["total"], row["left_out"], row["failed"]) == (1, ["34"], ["33"])
    assert not row["ship"]
    driven = judge(cases[1], {**seen, "case": "34", "reply": {}}, ACTIONS)
    assert not driven.get("left_out")


@pytest.mark.skipif(sys.platform != "linux", reason="the candidate gate runs on Linux")
def test_candidate_gate_refuses_a_listener_the_live_candidate_does_not_hold(tmp_path):
    program = Path(sys.executable).resolve()
    idle = subprocess.Popen(
        [str(program), "-c", "import sys; print('up', flush=True); sys.stdin.read()"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    )
    try:
        assert idle.stdout is not None
        assert idle.stdout.readline() == b"up\n"
        launch = f"{idle.pid}:{start_tick(Path('/proc') / str(idle.pid))}"
        candidate = Candidate(program, launch)
        with (
            socket.create_server(("127.0.0.1", 0)) as server,
            socket.create_connection(server.getsockname()) as browser,
        ):
            # Accepted by this test process while the candidate is alive and holds nothing.
            served, _ = server.accept()
            with served:
                assert not candidate.accepts(browser)
        other = tmp_path / "other"
        other.write_bytes(b"another build")
        with pytest.raises(ValueError, match="did not launch the candidate"):
            Candidate(other, launch)
    finally:
        idle.kill()
        idle.wait()
