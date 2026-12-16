"""The run over the cases, with a stand-in node and page driver."""

import json
import runpy
import sys
from pathlib import Path

import pytest
from ask_conformance import judge, load_cases
from ask_conformance_evidence import audit_path
from ask_conformance_seed import seed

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
    with (home / "audit").open("a") as audit:
        audit.write(json.dumps({"action": command["id"]}) + "\\n")
    with (home / "node.log").open("a") as log:
        log.write("logged " + command["id"] + "\\n")
    (home / ".local" / "session").write_text("kept " + command["id"])
    print(json.dumps({"case": command["id"], "variant": command["variant"],
                      "reply": {"text": "said"}, "panel": "shown", "storage": "stored"}), flush=True)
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
    fake = tmp_path / "fake.py"
    fake.write_text(FAKE, encoding="utf-8")
    options.driver = [sys.executable, str(fake), str(home)]
    options.home, options.driver_args = home, []

    # The stand-in driver takes no --url or --surface.
    original = RUN["Driver"].__init__

    def start(self, argv, given):
        original(self, argv[:3], given)

    monkeypatch.setattr(RUN["Driver"], "__init__", start)
    run = RUN["Run"](options, values, None)
    run.get = lambda path: (
        {"enabled": False, "role": "primary"} if path.endswith("/forge") else {"items": []}
    )
    return run, home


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
    assert "forge_off" in RUN["unstaged"](CASES["41"], values, "on")
    assert "setup not staged" in RUN["unstaged"](CASES["49"], values, "off")
    assert "$invite_code" in RUN["unstaged"]({**CASES["52"], "setup": []}, values, "off")
    row = {"case": "49", "variant": "confirm", "driver_error": "setup not staged: second_node"}
    verdict = judge(CASES["49"], row | {"platform": "linux", "surface": "browser"}, {})
    assert not verdict["passed"]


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


def test_the_role_is_taken_for_the_click_and_given_back(tmp_path, monkeypatch):
    run = make_run(tmp_path, monkeypatch)[0]
    admin, seen = run.values["$admin_user"], []
    real = RUN["set_role"]

    def watched(where, name, to):
        real(where, name, to)
        seen.append((name, role(where, name)))

    monkeypatch.setitem(RUN["Run"].attempt.__globals__, "set_role", watched)
    command = {"id": "74", "variant": "confirm", "interrupt": "revoke_role"}
    try:
        run.attempt(command)
    finally:
        run.close()
    assert seen == [(admin, "user"), (admin, "admin")]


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
        json.dumps({"$node_primary": "n2", "$name_primary": "askconf-b", "token": "tok-secret"})
    )
    command = f"{sys.executable} -c \"print(open('{fresh}').read())\""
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
