"""The company network of `scripts/company_site.py` on a real kernel (tracker #5515).

Each test builds the site with its one command and runs `company_site_probe.py` in it. Where no
network namespace can be made the test skips; with `RAGON_REQUIRE_NETNS=1` it fails instead.
"""

import json
import os
import struct
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
from cryptography import x509

from scripts import company_site, company_site_proxy

ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "scripts" / "company_site.py"
PROBE = ROOT / "tests" / "company_site_probe.py"
REQUIRED = os.environ.get("RAGON_REQUIRE_NETNS") == "1"
CANNOT_BUILD = 75

XFAIL = pytest.mark.xfail(strict=True, reason="bug #5515: a lost or late program goes unseen")

pytestmark = pytest.mark.skipif(sys.platform != "linux" and not REQUIRED, reason="Linux namespaces")


def in_site(*command: str, site: Path = SITE) -> subprocess.CompletedProcess[str]:
    done = subprocess.run(
        [sys.executable, str(site), "run", "--", *command],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
        env={**os.environ, "PYTHONPATH": str(ROOT)},
    )
    if done.returncode == CANNOT_BUILD and not REQUIRED:
        pytest.skip(done.stderr.strip())
    return done


def probe(check: str) -> dict[str, Any]:
    done = in_site(sys.executable, str(PROBE), check)
    assert done.returncode == 0, done.stderr
    return json.loads(done.stdout.splitlines()[-1])


def drop(
    rule: str, source: str, target: str, port: int | None, protocol: str = "tcp"
) -> dict[str, Any]:
    return {"rule": rule, "from": source, "to": target, "protocol": protocol, "port": port}


def test_subnets_are_routed_and_the_firewall_logs_what_it_drops() -> None:
    seen = probe("subnets")
    at = seen["address"]

    assert seen["own_interfaces"] == ["lo"]
    # The named flows pass, and no address is rewritten on the way.
    assert seen["staff_to_staff"] == at["staff-1"]
    assert seen["staff_to_door"] == at["staff-1"]
    assert seen["primary_to_node"] == at["primary"]
    # Every other flow between two subnets, and to the router itself, is dropped and logged.
    for blocked in (
        "staff_to_node",
        "staff_to_primary_ssh",
        "primary_to_node_ssh",
        "node_to_staff",
        "staff_to_router",
    ):
        assert seen[blocked] is None, blocked
    expected = [
        drop("forward", at["staff-1"], at["node"], 18200),
        drop("forward", at["staff-1"], at["primary"], 22),
        drop("forward", at["primary"], at["node"], 22),
        drop("forward", at["node"], at["staff-1"], 22),
        drop("router", at["staff-1"], at["staff-1"].rsplit(".", 1)[0] + ".1", 22),
    ]
    assert sorted(seen["drops"], key=str) == sorted(expected, key=str)


def test_multicast_does_not_pass_between_two_computers_of_one_subnet() -> None:
    seen = probe("multicast")

    # The second datagram is the control: the same listener hears what is sent to it alone.
    assert seen["heard"] == ["to the computer"]
    assert {
        "rule": "multicast",
        "from": seen["address"]["staff-1"],
        "to": "224.0.0.251",
        "protocol": "udp",
        "port": 5353,
    } in seen["drops"]


def test_only_the_inspecting_proxy_goes_out_and_only_to_allowed_names() -> None:
    seen = probe("proxy")
    at = seen["address"]

    # The page comes from outside, under a certificate that the company's own authority signed.
    page = {"issuer": "Company inspection CA", "body": "hello from outside"}
    assert seen["allowed"] == {"staff-1": page, "primary": page, "node": page}
    assert seen["upstream"] == {"tls": "TLSv1.3"}
    assert "CERTIFICATE_VERIFY_FAILED" in seen["outside_ca_only"]["error"]
    assert "403" in seen["blocked"]["error"]
    # The proxy read the request itself, which only the end of a TLS connection can.
    request = {"host": "allowed.example.test", "allowed": True, "request": "GET /hello HTTP/1.1"}
    assert seen["log"].count(request) == 3
    assert {"host": "blocked.example.test", "allowed": False, "request": None} in seen["log"]
    # Nothing goes round the proxy, and the proxy itself goes to web servers only.
    assert set(seen["direct"].values()) == {None}
    for source, port in (("staff-1", 443), ("primary", 443), ("node", 443), ("proxy", 22)):
        assert drop("forward", at[source], at["outside"], port) in seen["drops"]


def test_both_authorities_write_certificates_that_strict_verification_asks_for(
    tmp_path: Path,
) -> None:
    company_site_proxy.write_authority(tmp_path, "any", "Any CA")
    (authority,) = x509.load_pem_x509_certificates((tmp_path / "any-ca.pem").read_bytes())
    (server,) = x509.load_pem_x509_certificates((tmp_path / "any.pem").read_bytes())

    usage = authority.extensions.get_extension_for_class(x509.KeyUsage)
    assert usage.critical and usage.value.key_cert_sign
    own = authority.extensions.get_extension_for_class(x509.SubjectKeyIdentifier).value
    signer = server.extensions.get_extension_for_class(x509.AuthorityKeyIdentifier).value
    assert signer.key_identifier == own.key_identifier
    assert server.extensions.get_extension_for_class(x509.SubjectKeyIdentifier)
    # A certificate without a subject has to mark its names as critical (RFC 5280, 4.1.2.6).
    names = server.extensions.get_extension_for_class(x509.SubjectAlternativeName)
    assert names.critical and not list(server.subject)


def test_the_proxy_leaves_no_connection_outside_when_the_client_fails() -> None:
    seen = probe("cleanup")

    # Neither client sent a request, so the web server outside still waits for one.
    assert seen == {"log": [], "certificate_refused": 0, "left_without_request": 0}


def test_an_incomplete_packet_is_logged_and_the_log_goes_on() -> None:
    seen = probe("incomplete")
    at = seen["address"]

    half = drop("forward", at["staff-1"], at["node"], None, "udp")
    whole = drop("forward", at["staff-1"], at["node"], 5353, "udp")
    assert sorted(seen["drops"], key=str) == sorted([half, whole], key=str)


def attribute(kind: int, value: bytes) -> bytes:
    return struct.pack("HH", 4 + len(value), kind) + value + bytes(-len(value) % 4)


@pytest.mark.parametrize(
    ("record", "rule"),
    [
        (b"", None),
        (bytes(8), None),
        (attribute(10, b"forward\0"), "forward"),
        (attribute(10, b"forward\0") + attribute(9, b"\x45" + bytes(18)), "forward"),
    ],
    ids=["empty", "attribute-of-no-length", "no-packet", "packet-shorter-than-its-header"],
)
def test_a_record_that_lacks_something_is_still_a_drop(record: bytes, rule: str | None) -> None:
    nothing = {"from": None, "to": None, "protocol": None, "port": None}
    assert company_site.drop_line(bytes(4) + record) == {"rule": rule, **nothing}


@pytest.mark.parametrize(
    ("part", "program"), [("router", "log-drops"), ("outside", "outside"), ("proxy", "proxy")]
)
def test_the_site_fails_at_once_when_one_of_its_own_programs_ends(part: str, program: str) -> None:
    # The command's own exit code would be 0. Its process numbers are the site's own.
    done = in_site("sh", "-c", f"kill $(ip netns pids {part}) && sleep 5 && echo went on")

    assert done.returncode == 1, done.stderr
    assert f"company_site: {program} ended while the command ran" in done.stderr
    assert "went on" not in done.stdout


def site_with(change: str, folder: Path) -> Path:
    """The site's own program with one thing changed in it, here and in the sandbox."""
    program = folder / "changed_site.py"
    program.write_text(
        "import os, signal, sys\nfrom pathlib import Path\nfrom scripts import company_site\n"
        f"company_site.__file__ = __file__\n{change}\n"
        "sys.exit(company_site.main(sys.argv[1:]))\n"
    )
    return program


# When two children have ended, os.wait may collect either one. Linux takes the oldest, which is never
# the command; this one takes the newest, which always is.
NEWEST_FIRST = """
def newest_first():
    children = Path("/proc/thread-self/children").read_text().split()
    return os.waitpid(int(children[-1]), 0)
os.wait = newest_first
"""


@XFAIL
def test_the_site_fails_when_the_command_and_a_program_have_both_ended(tmp_path: Path) -> None:
    # The command ends with 0, and only after the log's program is a zombie.
    command = (
        "lost=$(ip netns pids router) && kill $lost && "
        "until grep -q '^State:.Z' /proc/$lost/status; do sleep 0.05; done && echo both ended"
    )
    done = in_site("sh", "-c", command, site=site_with(NEWEST_FIRST, tmp_path))

    assert "both ended" in done.stdout, done.stderr
    assert done.returncode == 1, done.stderr
    assert "company_site: log-drops ended while the command ran" in done.stderr


ENDS_ONCE_READY = """
start = company_site.start
def start_and_end(part, program, *args):
    process = start(part, program, *args)
    if args == ("log-drops",):
        process.send_signal(signal.SIGKILL)
        os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
    return process
company_site.start = start_and_end
"""


@XFAIL
def test_the_command_does_not_start_when_a_program_has_ended_by_then(tmp_path: Path) -> None:
    done = in_site("sh", "-c", "echo started", site=site_with(ENDS_ONCE_READY, tmp_path))

    assert done.returncode == 1, done.stderr
    assert "company_site: log-drops ended before the command started" in done.stderr
    assert "started" not in done.stdout


@XFAIL
@pytest.mark.parametrize("written", ["", "rea"], ids=["silent", "half-a-line"])
def test_a_program_that_is_not_ready_in_time_fails_the_site(tmp_path: Path, written: str) -> None:
    # It is ready after all, much later than the limit: a site without a limit goes on then.
    late = tmp_path / "late.py"
    late.write_text(
        f"import time\nprint({written!r}, end='', flush=True)\ntime.sleep(20)\n"
        f"print({'ready'.removeprefix(written)!r}, flush=True)\ntime.sleep(60)\n"
    )
    change = f"company_site.READY_SECONDS = 5\ncompany_site.PROXY_PROGRAM = Path({str(late)!r})"
    done = in_site("sh", "-c", "echo started", site=site_with(change, tmp_path))

    assert done.returncode == 1, done.stderr
    assert "company_site: outside /run/site did not start" in done.stderr
    assert "started" not in done.stdout


def test_the_exit_code_of_the_command_is_passed_on() -> None:
    assert in_site("sh", "-c", "exit 7").returncode == 7
