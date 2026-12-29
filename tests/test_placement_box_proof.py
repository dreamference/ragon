"""The placement box proof (scripts/placement_box_proof.py, placement row 4) without boxes.

The script's output readers are checked against the exact lines the launcher prints
(ragon-rs/src/remote_place.rs `render_view` and `session_notice`); a dry run runs nothing; a whole
run against a stand-in client and two stand-in nodes passes; a stopped gate is started again
after a failure or an interruption.
"""

from __future__ import annotations

import importlib.util
import os
import sys
from collections.abc import Sequence
from pathlib import Path
from types import ModuleType

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "placement_box_proof.py"


def load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("placement_box_proof", SCRIPT)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


proof_script = load()

ARGS = [
    "--primary", "node-a", "--secondary", "node-b",
    "--primary-node", "spark-1", "--secondary-node", "spark-2",
    "--primary-address", "192.0.2.10", "--secondary-address", "192.0.2.11",
    "--fingerprint", "ABCD-EF01-2345-6789-ABCD", "--username", "tester",
    "--password-file", "password", "--session-s", "1",
]  # fmt: skip

VIEW = """Your next session goes to spark-1 (the primary runs every session).
  spark-1 (primary): ready, 0% of its sessions, 90.0 GiB free
"""
NOTICE = "Session on spark-1 (the primary runs every session)."
REFUSED = (
    "A session cannot run on another node: nodes only compute the model, and every session runs on "
    "the primary. Start it without naming a node.\n"
)


def test_the_readers_match_the_launchers_lines():
    where = ("spark-1", "the primary runs every session")
    assert proof_script.next_session(VIEW) == where
    assert proof_script.next_session("No node can take your next session now: x") is None
    assert proof_script.session_notice(f"\x1b[2Jnoise\n{NOTICE}\n") == where
    assert proof_script.session_notice("No node can take your session now: x") is None


def test_credentials_never_reach_the_output():
    text = proof_script.mask("Authorization: Bearer abc.def sk-ragon-XYZ eyJa.eyJb.c")
    assert "abc.def" not in text and "XYZ" not in text and "eyJa" not in text


@pytest.fixture(autouse=True)
def password_file(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "password").write_text("secret-word\n", encoding="utf-8")


def never(argv: Sequence[str], timeout: int, typed: str = ""):
    raise AssertionError(f"a dry run ran {argv}")


def test_a_dry_run_lists_every_case_and_runs_nothing(capsys):
    args = proof_script.parse([*ARGS, "--dry-run"])
    proof = proof_script.Proof(args, run=never, session=never)
    assert proof_script.main([*ARGS, "--dry-run"], proof) == 0
    out = capsys.readouterr().out
    for name in proof_script.CASES:
        assert f"## {name}" in out
    assert "ssh -o BatchMode=yes node-b 'systemctl --user stop ragon-model-gate.service'" in out
    assert "ragon login --primary 192.0.2.10 --fingerprint ABCD-EF01-2345-6789-ABCD" in out
    assert "ragon node remote place spark-2" in out
    assert "ragon --remote --node spark-2" in out
    assert "wss://192.0.2.10:8000/" in out
    assert out.rstrip().endswith("## result: DRY RUN")


def test_unknown_cases_are_refused():
    with pytest.raises(SystemExit):
        proof_script.parse([*ARGS, "--cases", "preflight,nope"])


class Fleet:
    """A stand-in client and two nodes that behave as the cases expect."""

    def __init__(self) -> None:
        self.up = {"node-a": True, "node-b": True}
        self.typed: list[str] = []
        self.homes: set[str | None] = set()
        self.hosts: list[str | None] = []
        self.commands: list[list[str]] = []

    def view(self) -> proof_script.Result:
        if not self.up["node-a"]:
            return proof_script.Result(1, "The primary could not be reached.")
        return proof_script.Result(0, VIEW)

    def run(  # noqa: PLR0911
        self, argv: Sequence[str], timeout: int, typed: str = ""
    ) -> proof_script.Result:
        argv = list(argv)
        self.homes.add(os.environ.get("CODEX_HOME"))
        self.commands.append(argv)
        if argv[0] == "ssh":
            host, command = argv[-2], argv[-1]
            action = command.split()[2]
            if action == "is-active":
                return proof_script.Result(0, "active\n" if self.up[host] else "inactive\n")
            self.up[host] = action == "start"
            return proof_script.Result(0, "")
        words = argv[1:]
        if words == ["--version"]:
            return proof_script.Result(0, "ragon 0.9.11\n")
        if words[0] == "login":
            self.typed.append(typed)
            return proof_script.Result(0, "Signed in.\n")
        if words[:3] == ["node", "remote", "attach-check"]:
            return proof_script.Result(
                1, "Could not connect and verify the node: certificate does not name the address\n"
            )
        if words == ["node", "remote", "place"]:
            return self.view()
        if words[:3] == ["node", "remote", "place"]:
            return self.view() if words[3] == "--clear" else proof_script.Result(1, REFUSED)
        raise AssertionError(argv)

    def session(self, argv: Sequence[str], seconds: int) -> proof_script.Result:
        self.commands.append(list(argv))
        self.hosts.append(os.environ.get("DREAMFERENCE_VLLM_HOST"))
        if not self.up["node-a"]:
            return proof_script.Result(1, "The primary could not be reached.")
        if len(argv) > 3:
            return proof_script.Result(1, REFUSED)
        return proof_script.Result(0, NOTICE + "\n")


def test_a_whole_run_against_a_well_behaved_fleet_passes(monkeypatch, tmp_path):
    monkeypatch.setattr(proof_script, "STATUS_TTL_S", 0)
    monkeypatch.setattr(proof_script.time, "sleep", lambda _s: None)
    monkeypatch.setenv("CODEX_HOME", "the-users-own")
    monkeypatch.delenv("DREAMFERENCE_VLLM_HOST", raising=False)
    fleet = Fleet()
    report = tmp_path / "proof.txt"
    args = [*ARGS, "--report", str(report)]
    proof = proof_script.Proof(proof_script.parse(args), run=fleet.run, session=fleet.session)
    assert proof_script.main(args, proof) == 0, proof.failed
    assert fleet.up == {"node-a": True, "node-b": True}
    # One throwaway home for the whole run, gone after it, and never the user's.
    (home,) = fleet.homes
    assert home and home != "the-users-own" and not Path(home).exists()
    assert os.environ["CODEX_HOME"] == "the-users-own"
    # One sign-in, at the primary; the address of the secondary is named for one session only.
    assert fleet.typed == ["secret-word\n"]
    assert "secret-word" not in report.read_text() + str(fleet.commands)
    assert [host for host in fleet.hosts if host] == ["https://192.0.2.11:8000"]
    assert report.read_text().rstrip().endswith("## result: PASS")


def test_a_wrong_answer_fails_the_run(monkeypatch):
    monkeypatch.setattr(proof_script.time, "sleep", lambda _s: None)
    fleet = Fleet()
    fleet.session = lambda argv, seconds: proof_script.Result(0, "no notice at all")  # type: ignore[method-assign]
    args = [*ARGS, "--cases", "preflight,notice"]
    proof = proof_script.Proof(proof_script.parse(args), run=fleet.run, session=fleet.session)
    assert proof_script.main(args, proof) == 1
    assert proof.failed == ["one line says that the session runs on the primary"]


def test_a_stopped_gate_is_started_again_after_an_interruption(monkeypatch):
    monkeypatch.setattr(proof_script.time, "sleep", lambda _s: None)
    fleet = Fleet()

    def interrupted(argv, seconds):
        raise KeyboardInterrupt

    args = [*ARGS, "--cases", "primary-down"]
    proof = proof_script.Proof(proof_script.parse(args), run=fleet.run, session=interrupted)
    assert proof_script.main(args, proof) == 1
    assert fleet.up["node-a"] is True
    assert "interrupted" in proof.failed
    assert proof.stopped == []


def test_a_gate_whose_stop_timed_out_is_started_again(monkeypatch):
    # The stop reached the node but ssh gave up waiting (code 124): the gate is down all the same.
    monkeypatch.setattr(proof_script.time, "sleep", lambda _s: None)
    fleet = Fleet()

    def run(argv, timeout, typed=""):
        done = fleet.run(argv, timeout, typed)
        if argv[0] == "ssh" and argv[-1].split()[2] == "stop":
            return proof_script.Result(124, "")
        return done

    args = [*ARGS, "--cases", "closed-gate"]
    proof = proof_script.Proof(proof_script.parse(args), run=run, session=fleet.session)
    assert proof_script.main(args, proof) == 1
    assert fleet.up["node-b"] is True


@pytest.mark.parametrize(
    ("address", "url"),
    [
        ("192.0.2.10", "wss://192.0.2.10:7443/"),
        ("192.0.2.10:9000", "wss://192.0.2.10:9000/"),
        ("http://node-a:9000", "wss://node-a:9000/"),
        ("2001:db8::1", "wss://[2001:db8::1]:7443/"),
        ("[2001:db8::1]", "wss://[2001:db8::1]:7443/"),
        ("[2001:db8::1]:9000", "wss://[2001:db8::1]:9000/"),
    ],
)
def test_the_bare_address_url_is_well_formed(address, url):
    assert proof_script.address_url(address, 7443) == url


def test_a_non_tls_attach_check_error_fails_the_refusal_case(monkeypatch):
    monkeypatch.setattr(proof_script.time, "sleep", lambda _s: None)
    fleet = Fleet()
    inner = fleet.run

    def run(argv, timeout, typed=""):
        if "attach-check" in argv:
            return proof_script.Result(1, "That address cannot be used to attach: bad\n")
        return inner(argv, timeout, typed)

    args = [*ARGS, "--cases", "preflight,signed-in"]
    proof = proof_script.Proof(proof_script.parse(args), run=run, session=fleet.session)
    assert proof_script.main(args, proof) == 1
    assert any("bare address is refused" in f for f in proof.failed)


@pytest.mark.skipif(sys.platform == "win32", reason="run_session drives a pty (pty.fork, termios)")
def test_a_failed_exec_in_the_session_child_exits_127():
    result = proof_script.run_session(["/nonexistent/ragon-binary"], 3)
    assert result.code == 127
