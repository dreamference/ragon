#!/usr/bin/env python3
"""The launcher's `#[ignore]` tests that need a real machine, run by pinned name (docs/dev/testing.md,
"Tests that need a real machine").

    python scripts/qa/box_proofs.py windows   the remote join's service proofs, then LAN discovery
    python scripts/qa/box_proofs.py lan       LAN discovery alone, against an advert made here
    python scripts/qa/box_proofs.py mac       the memory guard's host readings

Run in the Codex export ($RAGON_EXPORT, or --tree DIR), where `-p ragon-launcher` builds. A name
counts only when its own line says `ok` and the summary says one test passed: a test that was
renamed, compiled out, no longer ignored or skipped makes cargo exit 0 with nothing run, so the exit
code alone proves nothing. Exit 0 when every pinned name passed, 1 otherwise.

`windows` installs, breaks and removes a real NetBird service. It needs an administrator and a
machine with no NetBird on it, and stops before touching anything where it finds one: a throwaway
runner, never the self-hosted one.

Standard library only, except `lan`, which needs `zeroconf` for the advert.
"""

import argparse
import contextlib
import hashlib
import os
import re
import shutil
import socket
import subprocess
import sys
import time
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REMOTE_JOIN_RS = ROOT / "ragon-rs" / "src" / "remote_join.rs"

# In the order the sequence below needs them.
REMOTE_JOIN = [
    "remote_join::box_proof::" + name
    for name in (
        "w7b_0_with_nothing_registered_a_join_installs_ragons_client",
        "w7b_1_a_fresh_install_places_ragons_client_with_the_pinned_wintun",
        "w7b_2_a_retry_repairs_ragons_wintun_and_leaves_its_running_service",
        "w7b_3_a_stopped_service_of_ragons_client_is_only_started",
        "w7b_3b_a_state_the_service_manager_refuses_is_an_error_not_missing",
        "w7b_4_another_registered_client_is_neither_repaired_nor_started",
        "w7b_5_an_expandable_image_path_resolves_to_its_program",
        "w7b_6_an_unresolved_service_record_repairs_nothing",
    )
]
LAN_DISCOVERY = "node::tests::live_browse_finds_an_advertised_node"
HOST_READINGS = "host_safety_macos::tests::real_host_readings"

TEST_LIMIT_S = 2700  # the first name may compile


class ProofFailed(Exception):
    """A step or a pinned test that did not do what it must."""


def verdict(name, code, output):
    """None when `output` shows exactly this test run and passed, else what is wrong."""
    line = re.search(rf"^test {re.escape(name)} \.\.\. (\w+)", output, re.M)
    summary = re.search(
        r"^test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored;", output, re.M
    )
    if line is None:
        if summary is None:
            return f"no test result (cargo exit {code})"
        return "missing: no ignored test of that name ran"
    if line.group(1) == "ignored":
        return "skipped"
    if line.group(1) != "ok":
        return "red"
    if summary is None or summary.groups() != ("ok", "1", "0", "0"):
        return "no summary of one passed test"
    if code != 0:
        return f"cargo exit {code}"
    return None


def run_named(name, tree, cargo=("cargo",)):
    """Run one pinned test. Raises ProofFailed unless it ran and passed."""
    argv = [
        *cargo,
        "test",
        "--release",
        "-p",
        "ragon-launcher",
        "--lib",
        "--",
        "--ignored",
        "--exact",
        name,
    ]
    print(f"== {name}", flush=True)
    try:
        done = subprocess.run(
            argv, cwd=tree, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=TEST_LIMIT_S
        )
        code, output = done.returncode, done.stdout.decode("utf-8", "replace").replace("\r\n", "\n")
    except subprocess.TimeoutExpired:
        code, output = "timeout", ""
    except OSError as error:
        code, output = str(error), ""
    print(output, flush=True)
    problem = verdict(name, code, output)
    if problem:
        # `error:` is the line the nightly Mac report quotes.
        print(f"error: box proof {name}: {problem}", flush=True)
        raise ProofFailed(f"{name}: {problem}")
    print(f"box proof ok: {name}", flush=True)


# -- the remote join's proofs: real registry, service manager and files -------------------------------


def pinned_downloads(source):
    """[(file name, URL, sha256)] of the two archives, from remote_join.rs's own pins."""

    def one(pattern):
        found = re.search(pattern, source)
        if not found:
            raise ProofFailed(f"remote_join.rs has no {pattern}")
        return found.group(1)

    version = one(r'NETBIRD_VERSION: &str = "([^"]+)"')
    client = f"netbird_{version}_windows_amd64.tar.gz"
    wintun = one(r'WINTUN_URL: &str = "([^"]+)"')
    return [
        (
            client,
            f"https://github.com/netbirdio/netbird/releases/download/v{version}/{client}",
            one(r'\("windows", "amd64", "([0-9a-f]{64})"\)'),
        ),
        (wintun.rsplit("/", 1)[1], wintun, one(r'WINTUN_SHA256: &str = "([0-9a-f]{64})"')),
    ]


class WindowsBox:
    """What the sequence does to the machine; the tests put a stand-in here."""

    stage = r"C:\rfp\w7b"
    programs = r"C:\Program Files\Ragon"
    ours = r"C:\Program Files\Ragon\NetBird"
    data = r"C:\ProgramData\Netbird"
    record = r"SYSTEM\CurrentControlSet\Services\Netbird"

    def elevated(self):
        import ctypes

        return bool(ctypes.windll.shell32.IsUserAnAdmin())

    def run(self, *argv, check=True):
        done = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
        output = done.stdout.decode("utf-8", "replace")
        print(
            "$",
            subprocess.list2cmdline(argv),
            f"-> {done.returncode}\n{output.strip()}",
            flush=True,
        )
        if check and done.returncode:
            raise ProofFailed(f"{argv[0]} {argv[1]}: exit {done.returncode}")
        return output

    def exists(self, path):
        return Path(path).exists()

    def download(self, url, path):
        for attempt in range(3):
            try:
                with urllib.request.urlopen(url, timeout=120) as reply:
                    body = reply.read()
                break
            except OSError as error:
                print(f"{url}: {error}", flush=True)
                if attempt == 2:
                    raise ProofFailed(f"cannot download {url}") from error
                time.sleep(10)
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        Path(path).write_bytes(body)
        return hashlib.sha256(body).hexdigest()

    def write(self, path, body):
        Path(path).write_bytes(body)

    def copy(self, source, target):
        Path(target).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)

    def rename(self, source, target):
        Path(source).rename(target)

    def remove(self, path):
        shutil.rmtree(path, ignore_errors=True)

    def remove_if_empty(self, path):
        with contextlib.suppress(OSError):
            Path(path).rmdir()

    def set_image_path(self, value):
        import winreg

        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, self.record, 0, winreg.KEY_SET_VALUE) as key:
            winreg.SetValueEx(key, "ImagePath", 0, winreg.REG_EXPAND_SZ, value)

    def prepend_path(self, folder):
        os.environ["PATH"] = folder + os.pathsep + os.environ.get("PATH", "")

    def pause(self):
        time.sleep(1)


BROKEN_DLL = b"MZ"


def service_is(box, word):
    # 1060 is the service manager's "no such service".
    return word in box.run("sc.exe", "query", "Netbird", check=False)


def wait_service(box, word):
    for _ in range(30):
        if service_is(box, word):
            return
        box.pause()
    raise ProofFailed(f"the Netbird service did not reach {word} in 30 s")


def remote_join_proofs(box, proof, downloads):
    """The eight proofs in order, each after the machine step it needs. `proof(name)` raises when the
    named test did not pass. Nothing is touched, cleanup included, on a machine that already has a
    NetBird: what is there is not ours to remove.
    """
    if not box.elevated():
        raise ProofFailed("the remote join's proofs need an administrator")
    if not service_is(box, "1060"):
        raise ProofFailed("a Netbird service is already registered here")
    for path in (box.ours, box.data, box.stage):
        if box.exists(path):
            raise ProofFailed(f"{path} is already here")
    try:
        _remote_join_steps(box, proof, downloads)
    finally:
        _remote_join_cleanup(box)


def _remote_join_steps(box, proof, downloads):
    client = box.ours + r"\netbird.exe"
    our_dll = box.ours + r"\wintun.dll"
    other = box.stage + r"\other\netbird.exe"
    fresh, install, retry, stopped, refused, another, expandable, unresolved = REMOTE_JOIN
    for name, url, sha256 in downloads:
        got = box.download(url, rf"{box.stage}\dl\{name}")
        if got != sha256:
            raise ProofFailed(f"{name}: SHA-256 {got}, pinned {sha256}")

    proof(fresh)
    proof(install)
    box.run(client, "service", "install")
    box.run(client, "service", "start")
    wait_service(box, "RUNNING")
    box.write(our_dll, BROKEN_DLL)
    proof(retry)
    box.run(client, "service", "stop")
    wait_service(box, "STOPPED")
    proof(stopped)

    # Nobody may ask for the service's status, until the restore below.
    descriptor = "".join(box.run("sc.exe", "sdshow", "Netbird").split())
    if not descriptor.startswith("D:"):
        raise ProofFailed(f"unexpected security descriptor {descriptor}")
    box.run("sc.exe", "sdset", "Netbird", "D:(D;;LC;;;WD)" + descriptor[2:])
    try:
        proof(refused)
    finally:
        box.run("sc.exe", "sdset", "Netbird", descriptor)
    wait_service(box, "STOPPED")

    # Another install's client is the registered one, a third is first on PATH; both have a broken DLL.
    box.run(client, "service", "uninstall")
    wait_service(box, "1060")
    for folder in ("other", "pathnb"):
        box.copy(client, rf"{box.stage}\{folder}\netbird.exe")
        box.write(rf"{box.stage}\{folder}\wintun.dll", BROKEN_DLL)
    box.run(other, "service", "install")
    box.prepend_path(box.stage + r"\pathnb")
    proof(another)
    box.set_image_path(r'"%SystemRoot%\..\rfp\w7b\other\netbird.exe" service run')
    proof(expandable)
    box.rename(other, box.stage + r"\other\netbird.away")
    box.write(our_dll, BROKEN_DLL)
    proof(unresolved)


def _remote_join_cleanup(box):
    box.run("sc.exe", "stop", "Netbird", check=False)
    box.run("sc.exe", "delete", "Netbird", check=False)
    for path in (box.ours, box.data, box.stage):
        box.remove(path)
    box.remove_if_empty(box.programs)
    wait_service(box, "1060")
    left = [path for path in (box.ours, box.data, box.stage) if box.exists(path)]
    if left:
        raise ProofFailed(f"the cleanup left {', '.join(left)}")


# -- LAN discovery -----------------------------------------------------------------------------------


def lan_address():
    """This machine's own LAN address. Nothing is sent: connecting a UDP socket picks a route."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect(("192.0.2.1", 9))
        return probe.getsockname()[0]


@contextlib.contextmanager
def advertised_node():
    """A node's advert on this network for the length of the block; yields its id. The address is this
    machine's own: the browse drops loopback ones.
    """
    from zeroconf import IPVersion, ServiceInfo, Zeroconf

    node = f"boxproof{uuid.uuid4().hex[:12]}"
    kind = "_ragon-node._tcp.local."
    info = ServiceInfo(
        kind,
        f"{node}.{kind}",
        port=8000,
        addresses=[socket.inet_aton(lan_address())],
        properties={"proto": "1", "node": node},
        server=f"{node}.local.",
    )
    responder = Zeroconf(ip_version=IPVersion.V4Only)
    try:
        responder.register_service(info)
        yield node
    finally:
        responder.unregister_all_services()
        responder.close()


def lan_proof(proof, advert=advertised_node):
    with advert() as node:
        os.environ["RAGON_TEST_NODE_ID"] = node
        try:
            proof(LAN_DISCOVERY)
        finally:
            del os.environ["RAGON_TEST_NODE_ID"]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("which", choices=["windows", "lan", "mac"])
    parser.add_argument(
        "--tree", default=os.environ.get("RAGON_EXPORT", "."), help="the export's codex-rs"
    )
    args = parser.parse_args(argv)
    # The full path: Windows looks a bare name up beside this Python first.
    cargo = shutil.which("cargo") or "cargo"

    def proof(name):
        run_named(name, args.tree, (cargo,))

    parts = {
        "windows": [
            lambda: remote_join_proofs(
                WindowsBox(), proof, pinned_downloads(REMOTE_JOIN_RS.read_text(encoding="utf-8"))
            ),
            lambda: lan_proof(proof),
        ],
        "lan": [lambda: lan_proof(proof)],
        "mac": [lambda: proof(HOST_READINGS)],
    }[args.which]
    failures = []
    for part in parts:
        try:
            part()
        except Exception as error:  # the other part still runs, and the run is red
            failures.append(f"{type(error).__name__}: {error}")
    for failure in failures:
        print(f"error: {failure}", flush=True)
    print(f"box proofs ({args.which}): {'FAILED' if failures else 'all passed'}", flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
