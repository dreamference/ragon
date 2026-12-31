"""The root helper's §6.2 verbs (Admin row A22): each runs only its fixed commands and pinned content.

The rendered helper script runs in a temp root as the test's own user: `PATH` names a folder of
fake system programs that log their arguments (`id`, `install` without owner changes, `systemctl`,
`apt-get`, `apparmor_parser`, `getent`), the system folders are re-pointed into the temp root,
and tickets and release sums are signed with throw-away keys by the real `ssh-keygen`. Nothing
here runs sudo or writes outside the test's folder.
"""

import hashlib
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

from dreamference.admin.root_ticket import RootTicket
from dreamference.chat import desktop_installer
from dreamference.hardware import adapter_signature
from dreamference.node.emergency import Emergency
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.vllm_server.host_root_helper import HostRootHelper

pytestmark = [
    pytest.mark.skipif(
        os.name != "posix",
        reason="HostRootHelper (/usr/local/sbin/ragon-node-root) is a Linux/POSIX sudoers shell helper",
    ),
    pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen"),
    pytest.mark.skipif(
        hasattr(os, "geteuid") and os.geteuid() == 0,
        reason="the helper would really run as root",
    ),
]

NODE = "node-a"
PROFILE = "profile ragon-desktop-test {\n}\n"
CA = "-----BEGIN CERTIFICATE-----\nMIIBtest\n-----END CERTIFICATE-----\n"
TICKET_VERB_ARGS = {
    "mdns-service": ["on"],
    "bridge-unit": ["install", "work"],
    "desktop-profile": ["load"],
    "package": ["install", "socat"],
    "power": ["reboot"],
    "overlay-client": ["install", hashlib.sha256(CA.encode()).hexdigest()],
    "primary-key": ["set", "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAItest"],
    "update-rollback": ["0.9.12-a"],
}
FAKES = {
    "id": 'if [ "${1:-}" = -u ]; then echo 0; else echo "id $*" >> "$LOG"; fi',
    # `list-units` is the power guard's read of the user's manager: no log line, the answer is the
    # file $USER_UNITS (absent: no unit), `USER_UNITS_FAIL` makes it fail.
    "systemctl": 'case "$*" in *list-units*) echo "list-units $*" >> "$LOG.units"; '
    '[ -z "${USER_UNITS_FAIL:-}" ] || exit 1; cat "$USER_UNITS" 2>/dev/null || true;; '
    '*) echo "systemctl $*" >> "$LOG";; esac',
    "apt-get": 'echo "apt-get $*" >> "$LOG"',
    "apparmor_parser": 'echo "apparmor_parser $*" >> "$LOG"',
    "systemd-run": 'echo "systemd-run $*" >> "$LOG"',
    "getent": 'echo "ragon:x:1000:1000::$HOME_DIR:/bin/sh"',
}
INSTALL = """#!/bin/bash
args=()
while [ $# -gt 0 ]; do
    case "$1" in -o | -g) shift 2 ;; *) args+=("$1"); shift ;; esac
done
echo "install ${args[*]}" >> "$LOG"
exec /usr/bin/install "${args[@]}"
"""
SHA256SUM = """#!@PYTHON@
import hashlib
import sys

paths = sys.argv[1:] or ["-"]
for path in paths:
    data = sys.stdin.buffer.read() if path == "-" else open(path, "rb").read()
    sys.stdout.write(f"{hashlib.sha256(data).hexdigest()}  {path}\\n")
"""
FLOCK = """#!@PYTHON@
import fcntl
import sys

fcntl.flock(int(sys.argv[1]), fcntl.LOCK_EX)
"""


def _keygen(path: Path, comment: str) -> str:
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", comment, "-f", str(path)],
        check=True,
        stdin=subprocess.DEVNULL,
    )
    return Path(f"{path}.pub").read_text(encoding="utf-8").strip()


def _sign(text: str, key: Path, namespace: str, where: Path) -> str:
    target = where / "to-sign"
    target.write_text(text, encoding="utf-8")
    Path(f"{target}.sig").unlink(missing_ok=True)
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(key), "-n", namespace, str(target)],
        check=True,
        stdin=subprocess.DEVNULL,
        capture_output=True,
    )
    return Path(f"{target}.sig").read_text(encoding="utf-8")


class Box:
    """A temp root, the rendered helper pointed into it, and the keys that sign for it."""

    def __init__(self, root: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        self.root = root
        self.log = root / "log"
        self.log.write_text("", encoding="utf-8")
        self.home = root / "home" / "ragon"
        keys = root / "keys"
        keys.mkdir()
        self.ticket_key = keys / "ticket"
        self.ticket_pub = _keygen(self.ticket_key, "admin-ticket")
        self.other_key = keys / "other"
        self.other_pub = _keygen(self.other_key, "other")
        self.release_key = keys / "release"
        release_pub = _keygen(self.release_key, "release")
        monkeypatch.setattr(adapter_signature, "RELEASE_KEYS", (release_pub,))
        self.script_path = root / "sbin" / "ragon-node-root"
        self.script_path.parent.mkdir()
        monkeypatch.setattr(HostRootHelper, "helper_path", str(self.script_path))
        self.fakes = root / "fakes"
        self.fakes.mkdir()
        for name, body in FAKES.items():
            self._fake(name, f"#!/bin/sh\n{body}\n")
        self._fake("install", INSTALL)
        if shutil.which("sha256sum", path="/usr/bin:/bin") is None:
            self._fake("sha256sum", SHA256SUM.replace("@PYTHON@", sys.executable))
        if shutil.which("flock", path="/usr/bin:/bin") is None:
            self._fake("flock", FLOCK.replace("@PYTHON@", sys.executable))
        for folder in ("etc/avahi/services", "etc/apparmor.d", "etc/systemd/system", "run"):
            (root / folder).mkdir(parents=True)
        # The suite re-points these into a test home; the helper is rendered with the real ones
        # and the system folders are moved into the temp root afterwards (`render`).
        monkeypatch.setattr(
            NodeServiceFile, "service_path", Path("/etc/avahi/services/ragon-node.service")
        )
        monkeypatch.setattr(
            desktop_installer, "APPARMOR_PROFILE_PATH", "/etc/apparmor.d/ragon-desktop-dev"
        )
        self.render(self.ticket_pub)

    def _fake(self, name: str, text: str) -> None:
        path = self.fakes / name
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)

    def render(self, ticket_key: str | None) -> None:
        text = HostRootHelper.render(
            ticket_key, PROFILE, NODE, HostRootHelper.mdns_service_text(NODE)
        )
        for prefix in ("/etc/", "/var/lib/", "/run/", "/usr/local/lib/"):
            text = text.replace(prefix, f"{self.root}{prefix}")
        old = "PATH=/usr/sbin:/usr/bin:/sbin:/bin"
        assert old in text
        self.script_path.write_text(
            text.replace(old, f"PATH={self.fakes}:/usr/bin:/bin"), encoding="utf-8"
        )

    def path(self, *parts: str) -> Path:
        return self.root.joinpath(*parts)

    def ticket(  # noqa: PLR0913 - one per field of the ticket
        self, verb, args, *, job="job-1", node=NODE, key=None, now=None, lifetime=600
    ):
        body = RootTicket.body(
            job, node, verb, args, int((time.time() if now is None else now) + lifetime)
        )
        return body + _sign(body, key or self.ticket_key, "ragon-admin-ticket", self.root)

    def run(self, *argv, stdin="", sudo_user="ragon", extra_env=None):
        env = {
            **(extra_env or {}),
            "USER_UNITS": str(self.root / "user-units"),
            "LOG": str(self.log),
            "HOME_DIR": str(self.home),
            "SUDO_USER": sudo_user,
            "PATH": "/usr/bin:/bin",
        }
        return subprocess.run(
            ["sh", str(self.script_path), *argv],
            input=stdin,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
            env=env,
        )

    def verb(self, verb, args=None, *, payload="", **ticket_args):
        args = TICKET_VERB_ARGS[verb] if args is None else args
        ticket = self.ticket(verb, args, **ticket_args)
        return self.run(verb, *args, stdin=ticket + payload)

    def logged(self) -> list[str]:
        return [
            line
            for line in self.log.read_text(encoding="utf-8").splitlines()
            if not line.startswith("id ")
        ]

    def system_calls(self) -> list[str]:
        return [
            x
            for x in self.logged()
            if x.split()[0] in ("systemctl", "systemd-run", "apt-get", "apparmor_parser")
        ]

    def pinned(self, name: str) -> str:
        return HostRootHelper.installed_pins(self.script_path.read_text(encoding="utf-8"))[name]


@pytest.fixture
def box(tmp_path, monkeypatch):
    return Box(tmp_path, monkeypatch)


# --- the ticket check, shown on a verb with no side effect to confuse it (power) ---------------


def test_every_ticket_verb_refuses_without_a_ticket_and_runs_nothing(box):
    for verb, args in TICKET_VERB_ARGS.items():
        result = box.run(verb, *args)
        assert result.returncode == 1 and "no ticket" in result.stderr, (verb, result.stderr)
    assert box.system_calls() == []
    assert not box.path("etc/avahi/services/ragon-node.service").exists()


@pytest.mark.parametrize(
    ("name", "make", "reason"),
    [
        ("expired", lambda b: b.ticket("power", ["reboot"], now=time.time() - 1000), "expired"),
        ("other node", lambda b: b.ticket("power", ["reboot"], node="node-b"), "another node"),
        ("other verb", lambda b: b.ticket("package", ["install", "socat"]), "another verb"),
        (
            "other args",
            lambda b: b.ticket("power", ["poweroff"]),
            "other arguments",
        ),
        (
            "other key",
            lambda b: b.ticket("power", ["reboot"], key=b.other_key),
            "not signed by the pinned key",
        ),
        (
            "too long",
            lambda b: b.ticket("power", ["reboot"], lifetime=7200),
            "too long",
        ),
    ],
)
def test_a_bad_ticket_is_refused_and_the_verb_does_not_run(box, name, make, reason):
    ticket = make(box) if name != "too long" else _long_ticket(box)
    result = box.run("power", "reboot", stdin=ticket)
    assert result.returncode == 1 and reason in result.stderr, (name, result.stderr)
    assert box.system_calls() == []


def _long_ticket(box: Box) -> str:
    body = RootTicket.body("job-long", NODE, "power", ["reboot"], int(time.time()) + 7200)
    return body + _sign(body, box.ticket_key, "ragon-admin-ticket", box.root)


def test_a_ticket_with_the_body_changed_after_signing_is_refused(box):
    ticket = box.ticket("power", ["reboot"]).replace("job: job-1", "job: job-2")
    result = box.run("power", "reboot", stdin=ticket)
    assert result.returncode == 1 and "not signed by the pinned key" in result.stderr
    assert box.system_calls() == []


def test_a_ticket_signed_in_another_namespace_is_refused(box):
    body = RootTicket.body("job-1", NODE, "power", ["reboot"], int(time.time()) + 600)
    wrong = body + _sign(body, box.ticket_key, "ragon-release", box.root)
    result = box.run("power", "reboot", stdin=wrong)
    assert result.returncode == 1 and "not signed by the pinned key" in result.stderr


def test_a_job_id_works_once_and_the_used_file_is_root_s_and_pruned(box):
    ticket = box.ticket("power", ["reboot"], job="job-once")
    first = box.run("power", "reboot", stdin=ticket)
    assert first.returncode == 0, first.stderr
    again = box.run("power", "reboot", stdin=ticket)
    assert again.returncode == 1 and "job id was used" in again.stderr
    assert box.system_calls() == ["systemctl reboot"]
    used = box.path("var/lib/ragon-node-root/used-jobs")
    assert used.read_text(encoding="utf-8").split()[0] == "job-once"
    assert used.stat().st_mode & 0o777 == 0o600
    # An entry whose ticket expired long ago is dropped the next time a ticket is checked.
    used.write_text("old-job 1000\n", encoding="utf-8")
    assert (
        box.run("power", "reboot", stdin=box.ticket("power", ["reboot"], job="job-2")).returncode
        == 0
    )
    assert "old-job" not in used.read_text(encoding="utf-8") and "job-2" in used.read_text(
        encoding="utf-8"
    )


def test_with_no_ticket_key_or_node_id_pinned_every_ticket_verb_is_refused(box, monkeypatch):
    ticket = box.ticket("power", ["reboot"])
    box.render(None)
    result = box.run("power", "reboot", stdin=ticket)
    assert result.returncode == 1 and "no ticket key is pinned" in result.stderr
    box.render(box.ticket_pub)
    text = box.script_path.read_text(encoding="utf-8").replace(
        NODE + "\nRAGON_PIN_END", "RAGON_PIN_END"
    )
    box.script_path.write_text(text, encoding="utf-8")
    result = box.run("power", "reboot", stdin=ticket)
    assert result.returncode == 1 and "no node id is pinned" in result.stderr


# --- the verbs ---------------------------------------------------------------------------------


def test_mdns_service_writes_only_the_pinned_text_then_removes_it(box):
    on = box.verb("mdns-service", ["on"])
    assert on.returncode == 0, on.stderr
    service = box.path("etc/avahi/services/ragon-node.service")
    assert service.read_text(encoding="utf-8") == box.pinned("mdns_service")
    assert f"node={NODE}" in service.read_text(encoding="utf-8")
    off = box.verb("mdns-service", ["off"], job="job-2")
    assert off.returncode == 0 and not service.exists()
    assert box.system_calls() == ["systemctl reload avahi-daemon"] * 2


def test_mdns_service_takes_nothing_but_on_or_off(box):
    assert box.run("mdns-service", "on", "/tmp/x").returncode == 2
    assert box.run("mdns-service", "write").returncode == 2


def test_desktop_profile_takes_no_path_and_loads_only_its_own_text(box):
    assert box.run("desktop-profile", "load", "/tmp/evil").returncode == 2
    assert box.run("desktop-profile", "/tmp/evil").returncode == 2
    result = box.verb("desktop-profile")
    assert result.returncode == 0, result.stderr
    profile = box.path("etc/apparmor.d/ragon-desktop-dev")
    assert profile.read_text(encoding="utf-8") == PROFILE
    assert box.system_calls() == [f"apparmor_parser -r {profile}"]


def test_package_installs_only_a_package_on_the_pinned_list(box):
    assert box.verb("package", ["install", "socat"]).returncode == 0
    assert box.system_calls() == ["apt-get install -y socat"]
    refused = box.verb("package", ["install", "openssh-server"], job="job-2")
    assert refused.returncode == 1 and "not on the helper's package list" in refused.stderr
    assert box.run("package", "remove", "socat").returncode == 2
    assert box.run("package", "install", "socat; rm").returncode == 2
    assert len(box.system_calls()) == 1


def test_power_is_refused_while_a_job_runs_unless_the_ticket_names_force(box):
    marker = box.path("run/ragon-node-root/job")
    marker.parent.mkdir()
    marker.write_text("1\n", encoding="utf-8")
    blocked = box.verb("power", ["poweroff"])
    assert blocked.returncode == 1 and "a job is running" in blocked.stderr
    assert box.system_calls() == []
    # --force in the arguments only counts when the ticket was issued for those arguments.
    ticket_without = box.ticket("power", ["poweroff"], job="job-2")
    forged = box.run("power", "poweroff", "--force", stdin=ticket_without)
    assert forged.returncode == 1 and "other arguments" in forged.stderr
    forced = box.verb("power", ["poweroff", "--force"], job="job-3")
    assert forced.returncode == 0, forced.stderr
    assert box.system_calls() == ["systemctl poweroff"]


def test_power_runs_the_fixed_command_for_each_of_its_two_actions(box):
    assert box.verb("power", ["reboot"]).returncode == 0
    assert box.verb("power", ["poweroff"], job="job-2").returncode == 0
    assert box.system_calls() == ["systemctl reboot", "systemctl poweroff"]
    assert box.run("power", "suspend").returncode == 2


def test_overlay_client_refuses_a_ca_other_than_the_one_the_ticket_names(box):
    other = CA.replace("MIIBtest", "MIIBother")
    result = box.verb("overlay-client", payload=other)
    assert result.returncode == 1 and "not the one the ticket names" in result.stderr
    assert box.system_calls() == [] and not box.path("etc/netbird").exists()
    ok = box.verb("overlay-client", payload=CA, job="job-2")
    assert ok.returncode == 0, ok.stderr
    assert box.path("etc/netbird/ragon-ca.pem").read_text(encoding="utf-8") == CA
    assert box.system_calls() == ["apt-get install -y netbird"]
    # The system trust store is never touched.
    assert not any("ca-certificates" in line for line in box.logged())


def test_overlay_client_refuses_something_that_is_not_one_certificate(box):
    junk = "-----BEGIN PRIVATE KEY-----\nxx\n"
    args = ["install", hashlib.sha256(junk.encode()).hexdigest()]
    result = box.verb("overlay-client", args, payload=junk)
    assert result.returncode == 1 and "not one certificate" in result.stderr


# --- bridge-unit: the binary against a signed SHA256SUMS ---------------------------------------


def _release(box: Box, *, binary=b"bridge-binary", sums_key=None, sign=True, tamper_sums=False):
    bin_dir = box.home / ".local/share/dreamference/ragon/bin"
    rel_dir = box.home / ".local/share/dreamference/ragon/release"
    bin_dir.mkdir(parents=True, exist_ok=True)
    rel_dir.mkdir(parents=True, exist_ok=True)
    (bin_dir / "ragon-signal").write_bytes(binary)
    sums = f"{hashlib.sha256(b'bridge-binary').hexdigest()}  ragon-signal\n"
    signature = _sign(sums, sums_key or box.release_key, "ragon-release", box.root)
    if tamper_sums:
        sums = f"{hashlib.sha256(binary).hexdigest()}  ragon-signal\n"
    (rel_dir / "SHA256SUMS").write_text(sums, encoding="utf-8")
    sig = rel_dir / "SHA256SUMS.sig"
    sig.unlink(missing_ok=True)
    if sign:
        sig.write_text(signature, encoding="utf-8")


def test_bridge_unit_installs_a_binary_the_signed_sums_list(box):
    _release(box)
    result = box.verb("bridge-unit", ["install", "work"])
    assert result.returncode == 0, result.stderr
    assert box.path("usr/local/lib/ragon/ragon-signal").read_bytes() == b"bridge-binary"
    unit = box.path("etc/systemd/system/ragon-signal@.service").read_text(encoding="utf-8")
    assert unit == box.pinned("bridge_unit")
    assert box.system_calls() == [
        "systemctl daemon-reload",
        "systemctl enable --now ragon-signal@work.service",
    ]


@pytest.mark.parametrize(
    ("what", "kwargs", "reason"),
    [
        ("tampered binary", {"binary": b"changed"}, "not the one SHA256SUMS lists"),
        (
            "tampered sums",
            {"binary": b"changed", "tamper_sums": True},
            "not signed by the release key",
        ),
        ("missing signature", {"sign": False}, "is missing"),
        ("signed by another key", {"sums_key": "other"}, "not signed by the release key"),
    ],
)
def test_bridge_unit_refuses_a_binary_the_pinned_release_key_does_not_vouch_for(
    box, what, kwargs, reason
):
    if kwargs.get("sums_key") == "other":
        kwargs["sums_key"] = box.other_key
    _release(box, **kwargs)
    result = box.verb("bridge-unit", ["install", "work"])
    assert result.returncode == 1 and reason in result.stderr, (what, result.stderr)
    assert not box.path("usr/local/lib/ragon").exists() and box.system_calls() == []


def test_bridge_unit_remove_disables_only_the_named_instance_and_names_are_checked(box):
    assert box.verb("bridge-unit", ["remove", "work"]).returncode == 0
    assert box.system_calls() == ["systemctl disable --now ragon-signal@work.service"]
    for bad in ("../x", "Work", "a b", "x" * 40, "-x"):
        assert box.run("bridge-unit", "install", bad).returncode == 2, bad


# --- emergency-check: no ticket, match or no match, used once ----------------------------------


def _code_file(box: Box, code: str, *, expires=None) -> Path:
    path = box.path("var/lib/ragon-node-root/emergency-code")
    path.parent.mkdir(parents=True, exist_ok=True)
    when = int(time.time()) + 600 if expires is None else expires
    path.write_text(f"{hashlib.sha256(code.encode()).hexdigest()} {when}\n", encoding="utf-8")
    return path


def test_emergency_check_needs_no_ticket_and_uses_the_code_up(box):
    path = _code_file(box, "123456")
    wrong = box.run("emergency-check", stdin="000000\n")
    assert (wrong.returncode, wrong.stdout) == (1, "no match\n") and path.exists()
    right = box.run("emergency-check", stdin="123456\n")
    assert (right.returncode, right.stdout) == (0, "match\n")
    assert not path.exists()
    again = box.run("emergency-check", stdin="123456\n")
    assert (again.returncode, again.stdout) == (1, "no match\n")


def test_a_code_minted_by_the_emergency_page_backend_matches_the_real_helper_once(box):
    emergency = Emergency(
        helper_path=str(box.script_path),
        code_file=str(box.path("var/lib/ragon-node-root/emergency-code")),
        fails_file=str(box.path("var/lib/ragon-node-root/emergency-fails")),
        run=lambda argv, **kw: box.run(*argv[3:], stdin=kw.get("input", "")),
    )
    code = emergency.mint(euid=0)
    assert not emergency.code_matches("not-a-code")
    assert emergency.code_matches(code)
    assert not emergency.code_matches(code)


def test_five_wrong_emergency_codes_delete_the_file_even_for_the_right_one_after(box):
    path = _code_file(box, "123456")
    for _ in range(4):
        assert box.run("emergency-check", stdin="x\n").stdout == "no match\n"
        assert path.exists()
    assert box.run("emergency-check", stdin="x\n").stdout == "no match\n"
    assert not path.exists()
    assert box.run("emergency-check", stdin="123456\n").stdout == "no match\n"


def test_parallel_wrong_emergency_codes_still_stop_at_five(box):
    path = _code_file(box, "123456")
    env = {
        "LOG": str(box.log),
        "HOME_DIR": str(box.home),
        "SUDO_USER": "ragon",
        "PATH": f"{box.fakes}:/usr/bin:/bin",
    }
    procs = [
        subprocess.Popen(
            ["sh", str(box.script_path), "emergency-check"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            env=env,
        )
        for _ in range(12)
    ]
    outs = [p.communicate("x\n")[0] for p in procs]
    assert outs == ["no match\n"] * 12
    assert not path.exists()
    assert box.run("emergency-check", stdin="123456\n").stdout == "no match\n"


def test_an_emergency_count_that_cannot_be_written_refuses_even_the_right_code(box):
    path = _code_file(box, "123456")
    (path.parent / "emergency-fails.new").mkdir()
    out = box.run("emergency-check", stdin="123456\n")
    assert (out.returncode, out.stdout) == (1, "no match\n"), out.stderr
    assert path.exists()


def test_an_expired_or_missing_emergency_code_is_no_match(box):
    assert box.run("emergency-check", stdin="1\n").stdout == "no match\n"
    path = _code_file(box, "123456", expires=int(time.time()) - 5)
    assert box.run("emergency-check", stdin="123456\n").stdout == "no match\n"
    assert not path.exists()
    assert box.run("emergency-check", "extra").returncode == 2


# --- primary-key set: the pinned key is replaced only by a ticket the old key signed -----------


def test_primary_key_set_replaces_the_pin_and_the_old_key_stops_working(box):
    new_key = box.root / "keys" / "next"
    new_pub = _keygen(new_key, "next")
    result = box.verb("primary-key", ["set", new_pub])
    assert result.returncode == 0, result.stderr
    text = box.script_path.read_text(encoding="utf-8")
    assert box.pinned("ticket_key") == new_pub + "\n"
    # The rewritten copy is exactly what a fresh render with the new key gives, and is mode 0755.
    rendered = HostRootHelper.render(new_pub, PROFILE, NODE, HostRootHelper.mdns_service_text(NODE))
    assert text.replace(str(box.root), "") == _relocate(rendered, box.root, text)
    assert box.script_path.stat().st_mode & 0o777 == 0o755
    old = box.run("power", "reboot", stdin=box.ticket("power", ["reboot"], job="job-2"))
    assert old.returncode == 1 and "not signed by the pinned key" in old.stderr
    fresh = box.run(
        "power", "reboot", stdin=box.ticket("power", ["reboot"], job="job-3", key=new_key)
    )
    assert fresh.returncode == 0, fresh.stderr


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #6379: the helper refuses a default ticket when its clock is two seconds behind",
)
def test_root_ticket_accepted_when_helper_clock_lags_signer(box):
    signer_now = 1_800_000_000
    box._fake("date", f"#!/bin/sh\nprintf '%s\\n' {signer_now - 2}\n")
    args = ["set", box.other_pub]
    ticket = RootTicket.issue(
        str(box.ticket_key), "move-key", NODE, "primary-key", args, now=signer_now
    )

    result = box.run("primary-key", *args, stdin=ticket)

    assert result.returncode == 0, result.stderr
    assert box.pinned("ticket_key") == box.other_pub + "\n"


def _relocate(rendered: str, root: Path, text: str) -> str:
    for prefix in ("/etc/", "/var/lib/", "/run/", "/usr/local/lib/"):
        rendered = rendered.replace(prefix, f"{root}{prefix}")
    rendered = rendered.replace(
        "PATH=/usr/sbin:/usr/bin:/sbin:/bin", f"PATH={root}/fakes:/usr/bin:/bin"
    )
    return rendered.replace(str(root), "")


def test_primary_key_set_refuses_a_ticket_the_key_it_replaces_did_not_sign(box):
    new_pub = box.other_pub
    before = box.script_path.read_text(encoding="utf-8")
    result = box.verb("primary-key", ["set", new_pub], key=box.other_key)
    assert result.returncode == 1 and "not signed by the pinned key" in result.stderr
    assert box.script_path.read_text(encoding="utf-8") == before


def test_primary_key_set_takes_one_key_line_only(box):
    for bad in ("not a key", "ssh-rsa AAAA", "ssh-ed25519 AAAA\nssh-ed25519 BBBB", ""):
        assert box.run("primary-key", "set", bad).returncode == 2, bad
    assert box.run("primary-key", "put", box.other_pub).returncode == 2


def test_the_verbs_without_a_ticket_are_still_the_ones_of_the_first_section(box):
    # Host setup calls these without a ticket; the ticket check never sits in front of them.
    for verb in ("probe", "sysstat", "bubblewrap"):
        assert (
            "need_ticket"
            not in box.script_path.read_text(encoding="utf-8")
            .split(f"    {verb})")[1]
            .split(";;")[0]
        )
    assert box.run("probe").stdout == "ok\n"
    assert os.access(box.script_path, os.R_OK)


# --- the helper's own job marker: `power` refuses while it names a job other than the ticket's --


def _power(box, *args, job="job-1"):
    return box.run("power", *args, stdin=box.ticket("power", list(args), job=job))


def _job_marker(box, text):
    marker = box.path("run/ragon-node-root/job")
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text(text, encoding="utf-8")
    return marker


def test_power_refuses_while_the_marker_names_another_job_unless_forced(box):
    _job_marker(box, "job-other\n")
    refused = _power(box, "reboot", job="job-1")
    assert refused.returncode == 1 and "a job is running" in refused.stderr
    assert not box.system_calls()
    assert _power(box, "reboot", "--force", job="job-2").returncode == 0
    assert box.system_calls() == ["systemctl reboot"]


def test_power_is_not_refused_by_the_tickets_own_job_or_an_empty_marker(box):
    _job_marker(box, "job-1\n")
    assert _power(box, "reboot", job="job-1").returncode == 0
    _job_marker(box, "\n")
    assert _power(box, "reboot", job="job-2").returncode == 0


def test_power_passes_with_no_marker_and_refuses_a_marker_that_is_a_link(box):
    assert _power(box, "reboot", job="job-1").returncode == 0
    target = box.path("elsewhere")
    target.write_text("", encoding="utf-8")
    folder = box.path("run/ragon-node-root")
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "job").symlink_to(target)
    assert _power(box, "reboot", job="job-2").returncode == 1
    assert _power(box, "reboot", "--force", job="job-3").returncode == 0


def _user_units(box, text):
    (box.root / "user-units").write_text(text, encoding="utf-8")


UNIT = "ragon-admin-job@{}.service loaded active running Admin job\n"


def test_power_refuses_while_a_user_side_admin_job_unit_runs_unless_forced(box):
    _user_units(box, UNIT.format("other"))
    refused = _power(box, "reboot", job="job-1")
    assert refused.returncode == 1 and "a job is running" in refused.stderr
    assert not box.system_calls()
    assert _power(box, "reboot", "--force", job="job-2").returncode == 0
    assert box.system_calls() == ["systemctl reboot"]
    asked = (
        (box.root / "log.units").read_text(encoding="utf-8")
        if (box.root / "log.units").exists()
        else ""
    )
    assert "--user -M ragon@" in asked and "ragon-admin-job@*.service" in asked


def test_power_is_not_refused_by_its_own_job_unit_or_an_empty_answer(box):
    _user_units(box, UNIT.format("job-1"))
    assert _power(box, "reboot", job="job-1").returncode == 0
    _user_units(box, "")
    assert _power(box, "reboot", job="job-2").returncode == 0
    _user_units(box, UNIT.format("job-3") + UNIT.format("job-9"))
    assert _power(box, "reboot", job="job-3").returncode == 1


def test_power_counts_an_unreadable_user_manager_as_a_running_job(box):
    refused = box.run(
        "power",
        "reboot",
        stdin=box.ticket("power", ["reboot"], job="job-1"),
        extra_env={"USER_UNITS_FAIL": "1"},
    )
    assert refused.returncode == 1 and "a job is running" in refused.stderr
    assert not box.system_calls()


def test_power_without_a_valid_sudo_user_counts_as_a_running_job(box):
    refused = box.run(
        "power", "reboot", stdin=box.ticket("power", ["reboot"], job="job-1"), sudo_user="root"
    )
    assert refused.returncode == 1 and not box.system_calls()


def test_the_job_runner_writes_no_marker_the_helper_trusts(tmp_path):
    from dreamference.admin.jobs import AdminJobs

    assert not hasattr(AdminJobs, "mark_running")


# --- the helper writes the marker itself, around every ticket verb (row A22-job-marker) --------


def _watch_marker(box, verb_fake: str, *, fail=False):
    """Make the fake `verb_fake` program copy the marker (as it is while the verb runs)."""
    seen = box.path("seen")
    marker = box.path("run/ragon-node-root/job")
    tail = "exit 1" if fail else ""
    box._fake(verb_fake, f"#!/bin/sh\ncat {marker} > {seen}\n{tail}\n")
    return seen, marker


def test_the_marker_is_written_by_the_helper_before_the_verb_and_removed_on_success(box):
    seen, marker = _watch_marker(box, "apt-get")
    assert not marker.exists()
    assert box.verb("package", ["install", "socat"], job="job-9").returncode == 0
    fields = seen.read_text(encoding="utf-8").split()
    assert fields[0] == "job-9" and fields[1].isdigit() and fields[2].isdigit()
    assert not marker.exists()


def test_the_marker_is_removed_when_the_verb_fails_or_the_ticket_is_refused_late(box):
    seen, marker = _watch_marker(box, "apt-get", fail=True)
    failed = box.verb("package", ["install", "socat"], job="job-8")
    assert failed.returncode != 0 and seen.read_text(encoding="utf-8").split()[0] == "job-8"
    assert not marker.exists()
    refused = box.verb("package", ["install", "openssh-server"], job="job-7")
    assert refused.returncode == 1 and not marker.exists()


def test_a_ticket_that_is_refused_early_writes_no_marker(box):
    marker = box.path("run/ragon-node-root/job")
    assert box.run("package", "install", "socat", stdin="junk").returncode == 1
    assert not marker.exists()


def test_a_marker_line_of_another_live_job_stays_when_this_one_ends(box):
    _watch_marker(box, "apt-get")
    other = subprocess.Popen(["sleep", "30"])
    try:
        start = (
            Path(f"/proc/{other.pid}/stat")
            .read_text(encoding="utf-8")
            .rsplit(") ", 1)[1]
            .split()[19]
        )
        marker = _job_marker(box, f"job-live {other.pid} {start}\n")
        assert box.verb("package", ["install", "socat"], job="job-6").returncode == 0
        assert marker.read_text(encoding="utf-8") == f"job-live {other.pid} {start}\n"
        assert _power(box, "reboot", job="job-5").returncode == 1
    finally:
        other.kill()
        other.wait()


def test_a_stale_marker_of_a_dead_process_is_ignored(box):
    gone = subprocess.Popen(["true"])
    gone.wait()
    _job_marker(box, f"job-dead {gone.pid} 1\n")
    assert _power(box, "reboot", job="job-4").returncode == 0
    # a live pid with another start time (a reused pid) is stale too
    other = subprocess.Popen(["sleep", "30"])
    try:
        _job_marker(box, f"job-reused {other.pid} 1\n")
        assert _power(box, "reboot", job="job-3").returncode == 0
    finally:
        other.kill()
        other.wait()


def test_no_user_side_code_writes_the_marker():
    import dreamference.admin.jobs as jobs

    assert "ragon-node-root/job" not in Path(jobs.__file__).read_text(encoding="utf-8")


def test_the_rollback_verb_starts_the_named_version_in_a_unit_of_its_own(box):
    """Tracker #218: only the version of the ticket, and only where versions are kept."""
    missing = box.verb("update-rollback")
    assert missing.returncode == 1 and "keeps no previous version" in missing.stderr
    assert box.system_calls() == []

    rescue = box.path("usr/local/lib/ragon-generations/ragon-rescue")
    rescue.parent.mkdir(parents=True)
    rescue.write_text("#!/bin/sh\n", encoding="utf-8")
    rescue.chmod(0o755)
    other = box.ticket("update-rollback", ["0.9.11-z"], job="job-2")
    refused = box.run("update-rollback", "0.9.12-a", stdin=other)
    assert refused.returncode == 1 and "other arguments" in refused.stderr
    assert box.system_calls() == []

    started = box.verb("update-rollback", job="job-3")
    assert started.returncode == 0, started.stderr
    assert box.system_calls() == [
        f"systemd-run --quiet --collect --unit=ragon-update-rollback {rescue}"
        " --rollback --yes --to=0.9.12-a --job=job-3"
    ]
