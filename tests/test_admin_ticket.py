"""The primary's ticket for the root helper (Admin row A22): its text, signature and the call."""

import hashlib
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

from dreamference.admin import root_ticket
from dreamference.admin.root_ticket import RootTicket
from dreamference.admin.root_ticket_error import MESSAGES, RootTicketError
from dreamference.vllm_server.host_root_helper import TICKET_VERBS, VERBS

needs_keygen = pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")


@pytest.fixture
def key(tmp_path):
    path = tmp_path / "admin-ticket"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(path)],
        check=True,
        stdin=subprocess.DEVNULL,
    )
    return path


def test_the_ticket_verbs_are_the_new_verbs_without_emergency_check():
    assert set(TICKET_VERBS) == {
        "mdns-service",
        "bridge-unit",
        "desktop-profile",
        "package",
        "power",
        "overlay-client",
        "primary-key",
        "update-rollback",
    }
    assert set(TICKET_VERBS) <= set(VERBS) and "emergency-check" in VERBS


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="verifies hash agreement with the Linux root helper's POSIX sh/sha256sum pipeline",
)
def test_the_arguments_hash_is_the_one_the_helper_computes():
    shell = subprocess.run(
        ["sh", "-c", r"printf '%s\0' power poweroff --force | sha256sum | cut -d' ' -f1"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    assert RootTicket.args_hash(["power", "poweroff", "--force"]) == shell
    assert RootTicket.args_hash(["a"]) != RootTicket.args_hash(["a", ""[:0] or "b"])


@pytest.mark.parametrize("args", [[], [""], ["a\nb"], ["a\0b"]])
def test_arguments_the_helper_could_not_hash_the_same_way_are_refused(args):
    with pytest.raises(RootTicketError) as raised:
        RootTicket.args_hash(args)
    assert raised.value.key == "args"


def test_the_body_is_six_lines_and_refuses_what_the_helper_would():
    body = RootTicket.body("job-1", "node-a", "power", ["reboot"], 1000)
    lines = body.splitlines()
    assert len(lines) == 6 and lines[0] == "ragon-admin-ticket v1"
    assert lines[1:4] == ["job: job-1", "node: node-a", "verb: power"]
    assert lines[4] == "args: " + RootTicket.args_hash(["reboot"]) and lines[5] == "expires: 1000"
    for bad in (
        ("job id", "x y", "node-a", "power"),
        ("job id", "", "node-a", "power"),
        ("node id", "job", "-a", "power"),
        ("verb", "job", "node-a", "probe"),
        ("verb", "job", "node-a", "emergency-check"),
    ):
        with pytest.raises(RootTicketError):
            RootTicket.body(bad[1], bad[2], bad[3], ["x"], 1)


@needs_keygen
def test_an_issued_ticket_verifies_with_the_public_key_in_its_namespace_only(key, tmp_path):
    ticket = RootTicket.issue(str(key), "job-1", "node-a", "power", ["reboot"])
    body, _, signature = ticket.partition("-----BEGIN SSH SIGNATURE-----")
    sig = tmp_path / "sig"
    sig.write_text("-----BEGIN SSH SIGNATURE-----" + signature, encoding="utf-8", newline="\n")
    public = Path(f"{key}.pub").read_text(encoding="utf-8").split()[:2]
    signers = tmp_path / "signers"
    signers.write_text(
        't namespaces="ragon-admin-ticket" ' + " ".join(public) + "\n",
        encoding="utf-8",
        newline="\n",
    )

    def verify(namespace):
        payload = tmp_path / "ticket_payload"
        payload.write_text(body, encoding="utf-8", newline="\n")
        with payload.open("rb") as handle:
            return subprocess.run(
                [
                    RootTicket.keygen_executable(),
                    "-Y",
                    "verify",
                    "-f",
                    str(signers),
                    "-I",
                    "t",
                    "-n",
                    namespace,
                    "-s",
                    str(sig),
                ],
                stdin=handle,
                capture_output=True,
                timeout=30,
                check=False,
            ).returncode

    assert verify("ragon-admin-ticket") == 0
    assert verify("ragon-release") != 0
    assert body == RootTicket.body(
        "job-1", "node-a", "power", ["reboot"], int(body.splitlines()[5].split()[1])
    )


@needs_keygen
def test_issue_sets_the_expiry_and_refuses_a_longer_life_or_a_key_that_cannot_sign(key, tmp_path):
    ticket = RootTicket.issue(str(key), "j", "n", "package", ["install", "socat"], now=5000.0)
    assert "expires: 5600\n" in ticket
    for life in (0, 601, -1):
        with pytest.raises(RootTicketError) as raised:
            RootTicket.issue(str(key), "j", "n", "power", ["reboot"], lifetime_s=life)
        assert raised.value.key == "lifetime"
    with pytest.raises(RootTicketError) as raised:
        RootTicket.issue(str(tmp_path / "missing"), "j", "n", "power", ["reboot"])
    assert raised.value.key == "key_unreadable"


def test_the_command_is_sudo_n_the_helper_and_the_exact_arguments():
    assert RootTicket.command("power", ["reboot"]) == [
        "sudo",
        "-n",
        "/usr/local/sbin/ragon-node-root",
        "power",
        "reboot",
    ]


def test_call_sends_the_ticket_then_the_payload_on_standard_input():
    seen = {}

    def transport(argv, **kwargs):
        seen.update(argv=argv, **kwargs)
        return subprocess.CompletedProcess(argv, 0, "", "")

    ca = "-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----"
    RootTicket.call(
        "overlay-client",
        ["install", RootTicket.ca_digest(ca)],
        ticket="TICKET\n",
        payload=ca,
        run=transport,
    )
    assert seen["argv"][:4] == ["sudo", "-n", "/usr/local/sbin/ragon-node-root", "overlay-client"]
    assert seen["input"] == "TICKET\n" + ca + "\n"
    assert RootTicket.ca_digest(ca) == hashlib.sha256((ca + "\n").encode()).hexdigest()
    assert seen["check"] is False and seen["timeout"] == root_ticket.CALL_TIMEOUT_S


def test_emergency_check_goes_without_a_ticket_and_sends_only_the_code():
    seen = {}

    def transport(argv, **kwargs):
        seen.update(argv=argv, **kwargs)
        return subprocess.CompletedProcess(argv, 0, "match\n", "")

    RootTicket.call("emergency-check", [], payload="123456\n", run=transport)
    assert seen["argv"][3:] == ["emergency-check"] and seen["input"] == "123456\n"


def test_every_refusal_key_has_its_text():
    for key in ("job_id", "node_id", "verb", "args", "lifetime", "key_unreadable"):
        assert f"refused.{key}" in MESSAGES
    assert str(RootTicketError("verb", verb="probe")).startswith("probe is not")
    assert time.time() > 0


def test_keygen_executable_is_plain_ssh_keygen_off_windows(monkeypatch):
    monkeypatch.setattr(root_ticket, "WINDOWS_OS", "not-this-os")
    monkeypatch.setattr(root_ticket.shutil, "which", lambda _name: "/should/not/be/used")
    assert RootTicket.keygen_executable() == "ssh-keygen"


def test_keygen_executable_prefers_the_git_openssh_tool_on_windows(monkeypatch):
    monkeypatch.setattr(root_ticket, "WINDOWS_OS", root_ticket.os.name)
    monkeypatch.setattr(root_ticket.shutil, "which", lambda name: name)
    assert RootTicket.keygen_executable() == root_ticket.GIT_OPENSSH_KEYGEN


def test_keygen_executable_falls_back_when_git_is_not_installed_on_windows(monkeypatch):
    monkeypatch.setattr(root_ticket, "WINDOWS_OS", root_ticket.os.name)
    monkeypatch.setattr(root_ticket.shutil, "which", lambda _name: None)
    assert RootTicket.keygen_executable() == "ssh-keygen"
