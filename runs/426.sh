#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# covers: the subdomain name service serves HTTPS to the node's name command, and the running public page takes a renewed tunnel credential without a restart.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 426 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# These leaf crates build outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# A compiler cache would keep a server in the fixture's temporary folder after this run.
export RUSTC_WRAPPER=
# The shipped `ragon web` command line with the fixture's home.
cat > "$fixture/source/ragon-rs/web/examples/run_426.rs" <<'RS'
use ragon_web_server::cli::{Environment, run_cli};

#[tokio::main]
async fn main() {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let ragon = std::env::current_exe().expect("current_exe");
    let environment = Environment { codex_home: home.join("profile"), home, ragon, child_env: Vec::new() };
    std::process::exit(run_cli(&std::env::args().skip(1).collect::<Vec<_>>(), environment).await);
}
RS

(
    cd "$fixture/source/ragon-rs"
    cargo build --manifest-path names/Cargo.toml --bins
) 2>&1 | tee "$RUN_EVIDENCE/names-build.log"

cat > "$fixture/checks.py" <<'PY'
"""Drive the built programs from outside, as a node, a visitor and the relay box do."""

import contextlib
import fcntl
import http.client
import os
import re
import secrets
import signal
import socket
import ssl
import subprocess
import sys
import time
from pathlib import Path

LOCAL = "127.0.0.1"
PAGE = "page.example.test"
# Any public address: the name service only records it.
VISITOR_ADDRESS = "1.1.1.1"
RELOAD_SECONDS = 60

mode, fixture, evidence, built = sys.argv[1], *map(Path, sys.argv[2:5])
home = fixture / f"home-{mode}"
home.mkdir()


def say(line):
    print(line, flush=True)


def need(what, ok):
    say(f"{'ok  ' if ok else 'FAIL'} {what}")
    if not ok:
        sys.exit(1)


def openssl(*args):
    subprocess.run(["openssl", *map(str, args)], check=True, capture_output=True, cwd=home)


def certificate(name):
    """A private authority and a server pair for `name`."""
    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
            "-days", "2", "-subj", "/CN=run authority", "-keyout", "ca.key", "-out", "ca.pem")
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
            "-subj", f"/CN={name}", "-keyout", "server.key", "-out", "server.csr")
    (home / "ext").write_text(
        f"subjectAltName=DNS:{name}\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"
    )
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-days", "2", "-extfile", "ext", "-out", "server.pem")


def free_port():
    with socket.socket() as probe:
        probe.bind((LOCAL, 0))
        return probe.getsockname()[1]


def environment(**more):
    # Without the session bus the programs cannot reach the box's own user services and timers.
    drop = ("RAGON", "DREAMFERENCE", "SSL_CERT", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR")
    keep = {k: v for k, v in os.environ.items() if not k.startswith(drop)}
    return {**keep, "HOME": str(home), "XDG_CONFIG_HOME": str(home / ".config"), **more}


@contextlib.contextmanager
def running(command, log):
    with (evidence / log).open("wb") as out:
        child = subprocess.Popen(command, env=environment(), cwd=home, stdout=out, stderr=out)
        try:
            yield child
        finally:
            if child.poll() is None:
                child.send_signal(signal.SIGTERM)
                try:
                    child.wait(15)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


def until(what, seconds, probe, child):
    end = time.monotonic() + seconds
    while child.poll() is None and time.monotonic() < end:
        if probe():
            return need(what, True)
        time.sleep(0.5)
    need(f"{what} (program {'ended ' + str(child.returncode) if child.poll() is not None else 'still running'})", False)


def names():
    certificate("localhost")
    service, client, data = built / "ragon-names-service", built / "ragon-name", home / "data"
    port = free_port()
    command = [service, "--listen", f"{LOCAL}:{port}", "--zone", "names.test", "--data", data]

    def health(version):
        trust = ssl.create_default_context(cafile=home / "ca.pem")
        trust.minimum_version = trust.maximum_version = version
        try:
            link = http.client.HTTPSConnection("localhost", port, timeout=5, context=trust)
            link.request("GET", "/v1/health")
            return link.getresponse().status == 200
        except OSError:
            return False

    def claim(**env):
        words = ["--airgapped", "off", "--service", f"https://localhost:{port}", "--state", home / "state",
                 "claim", "run-426", "--address", VISITOR_ADDRESS]
        done = subprocess.run([client, *words], env=environment(**env), cwd=home, capture_output=True, text=True, timeout=60)
        say(f"     claim: exit {done.returncode}: {(done.stdout + done.stderr).strip().splitlines()[-1:]}")
        return done.returncode

    with running([*command, "--tls-cert", home / "server.pem", "--tls-key", home / "server.key"], "names.log") as child:
        until("the name service answers over HTTPS (TLS 1.3)", 20, lambda: health(ssl.TLSVersion.TLSv1_3), child)
        need("and over TLS 1.2", health(ssl.TLSVersion.TLSv1_2))
        plain = http.client.HTTPConnection(LOCAL, port, timeout=5)
        try:
            plain.request("GET", "/v1/health")
            answered = plain.getresponse().status
        except (OSError, http.client.HTTPException):
            answered = None
        need("it answers nothing in plain HTTP", answered is None)
        zone = data / "zone.inc"
        need("the node's command refuses a service whose certificate it does not trust", claim() != 0)
        need("and nothing was recorded", not zone.exists() or "run-426" not in zone.read_text())
        need("with the authority trusted the node claims its name over HTTPS", claim(SSL_CERT_FILE=str(home / "ca.pem")) == 0)
        need("the zone has the name", bool(re.search(rf"run-426\S*\s.*{re.escape(VISITOR_ADDRESS)}", zone.read_text())))

    for what, more in {
        "a certificate without its key stops the start": ["--tls-cert", home / "server.pem"],
        "a missing certificate file stops the start": ["--tls-cert", home / "none.pem", "--tls-key", home / "server.key"],
    }.items():
        try:
            code = subprocess.run([*command, *more], env=environment(), cwd=home, capture_output=True, timeout=10).returncode
        except subprocess.TimeoutExpired:
            code = 0
        need(what, code != 0)


def page():
    certificate(PAGE)
    source = Path(__file__).parent / "source/ragon-rs/web/src/public.rs"
    route_tag = int(re.search(r"pub const ROUTE_TLV: u8 = (0x[0-9a-f]+);", source.read_text())[1], 16)
    wiring = (source.parent / "public_wiring.rs").read_text()
    tls_port, http_port = (int(re.search(rf"pub const {n}: u16 = (\d+);", wiring)[1]) for n in ("TLS_PORT", "HTTP_PORT"))
    # The product's own ports. Runs and test suites on one machine take turns with these locks.
    turns = [open(f"/tmp/ragon-fixed-port-{port}.lock", "a") for port in sorted((tls_port, http_port))]
    for turn in turns:
        fcntl.flock(turn, fcntl.LOCK_EX)
    for port in (tls_port, http_port):
        with socket.socket() as probe:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            probe.bind((LOCAL, port))

    config = home / ".config/dreamference"
    secret = config / "remote/public/route-secret"
    pair = config / "web-public/staging" / PAGE / "serving.pem"
    present, renewed = secrets.token_hex(32), secrets.token_hex(32)

    def private(path, text):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch(0o600)
        path.write_text(text)

    private(secret, present + "\n")
    private(pair, (home / "server.key").read_text() + (home / "server.pem").read_text())
    private(config / "web-public.toml", f'enabled = true\nname = "{PAGE}"\nstaging = true\n')
    private(config / "web-public.resume", "1")

    def dial(port, credential):
        """Connect as the box's route does: a PROXY v2 header with its credential first."""
        body = socket.inet_aton(VISITOR_ADDRESS) + socket.inet_aton(LOCAL) + (4000).to_bytes(2, "big") + port.to_bytes(2, "big")
        body += bytes([route_tag]) + len(credential).to_bytes(2, "big") + credential.encode()
        link = socket.create_connection((LOCAL, port), 10)
        link.sendall(b"\r\n\r\n\0\r\nQUIT\n\x21\x11" + len(body).to_bytes(2, "big") + body)
        return link

    def plain(credential):
        try:
            with dial(http_port, credential) as link:
                link.sendall(f"GET / HTTP/1.1\r\nHost: {PAGE}\r\nConnection: close\r\n\r\n".encode())
                return link.recv(16).startswith(b"HTTP/1.1 ")
        except OSError:
            return False

    trust = ssl.create_default_context(cafile=home / "ca.pem")

    def secure(credential):
        try:
            with dial(tls_port, credential) as link, trust.wrap_socket(link, server_hostname=PAGE) as wrapped:
                wrapped.sendall(f"GET /signin HTTP/1.1\r\nHost: {PAGE}\r\nConnection: close\r\n\r\n".encode())
                return wrapped.recv(16).startswith(b"HTTP/1.1 ")
        except OSError:
            return False

    def only(good, bad):
        return plain(good) and secure(good) and not plain(bad) and not secure(bad)

    with running([built / "examples/run_426", "serve", "--port", str(free_port())], "web.log") as child:
        until("the public page answers the tunnel's credential on both ports, and no other", 60, lambda: only(present, renewed), child)
        # The route set up again: a new credential on the node and on the box.
        secret.write_text(renewed + "\n")
        until("the running page takes the renewed credential on both ports, and the old one stops working",
              RELOAD_SECONDS + 25, lambda: only(renewed, present), child)
        need("the same process still serves", child.poll() is None)


{"names": names, "page": page}[mode]()
PY

# Both parts run, so one report shows each of them.
failed=0
python3 "$fixture/checks.py" names "$fixture" "$RUN_EVIDENCE" "$CARGO_TARGET_DIR/debug" 2>&1 | tee "$RUN_EVIDENCE/names-checks.log" || failed=1
(
    cd "$fixture/source/ragon-rs"
    cargo build --manifest-path web/Cargo.toml --example run_426
) 2>&1 | tee "$RUN_EVIDENCE/web-build.log"
python3 "$fixture/checks.py" page "$fixture" "$RUN_EVIDENCE" "$CARGO_TARGET_DIR/debug" 2>&1 | tee "$RUN_EVIDENCE/page-checks.log" || failed=1
[[ $failed == 0 ]] || exit 1
finish_run
