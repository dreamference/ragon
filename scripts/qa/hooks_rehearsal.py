"""Run KW6's isolated Docker rehearsal via python -m scripts.qa.hooks_rehearsal.

Only the build needs package/network access. The three containers share an internal
network, publish no ports, mount no host paths, and are removed after the rehearsal.
"""

import contextlib
import secrets
import shlex
import subprocess
import tempfile
from pathlib import Path
from unittest.mock import patch

from dreamference.remote.hooks_certificate import HooksCertificate
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_hooks import RemoteHooks
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate
from dreamference.remote.remote_settings import BOX_TUNNEL_USER, HOOKS_PORT, RemoteSettings
from dreamference.remote.remote_tunnel import RemoteTunnel

BOX = "box.example.test"
HOOK = "hooks.example.test"
IMAGE = b"""FROM debian:bookworm-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends openssh-client openssh-server haproxy certbot curl ca-certificates && rm -rf /var/lib/apt/lists/*
"""
SERVER = """
import http.server, pathlib, ssl, sys
class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        size = self.headers.get("Content-Length")
        if self.path != pathlib.Path("/run/path").read_text() or size != "2" or self.rfile.read(2) != b"{}":
            self.send_error(404)
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"delivered")
    def log_message(self, *args):
        pass
server = http.server.HTTPServer(("localhost", int(sys.argv[1])), Handler)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain(sys.argv[2], sys.argv[3])
server.socket = tls.wrap_socket(server.socket, server_side=True)
server.serve_forever()
"""


def docker(*args, data=None, check=True):
    return subprocess.run(
        ["docker", *args], input=data, capture_output=True, check=check, timeout=600
    )


def main():
    job = "hooks-test-" + secrets.token_hex(6)
    box, node, pebble = (job + suffix for suffix in ("-box", "-node", "-ca"))
    image = job + "-tools"
    with contextlib.ExitStack() as stack:
        folder = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        docker("build", "-t", image, "-", data=IMAGE)
        stack.callback(docker, "image", "rm", image, check=False)
        docker("network", "create", "--internal", job)
        stack.callback(docker, "network", "rm", job, check=False)

        def start(name, alias, *args):
            docker("run", "-d", "--name", name, "--network", job, "--network-alias", alias, *args)
            stack.callback(docker, "rm", "-f", name, check=False)

        start(
            pebble,
            "pebble",
            "-e",
            "PEBBLE_VA_NOSLEEP=1",
            "ghcr.io/letsencrypt/pebble@sha256:0c81f05db371f436c97fb894bd6d2ab8fc9c8e2ce40f8bef8a8e15941bcd75ef",
            "-config",
            "test/config/pebble-config.json",
        )
        start(box, BOX, image, "sleep", "infinity")
        start(node, HOOK, image, "sleep", "infinity")

        def inside(name, *args, **kw):
            return docker("exec", "-i", name, *args, **kw)

        inside(
            box,
            "sh",
            "-ec",
            f"""
            ssh-keygen -A; mkdir -p /run/sshd
            useradd -m -d /var/lib/{BOX_TUNNEL_USER} {BOX_TUNNEL_USER}
            install -d -m 700 -o {BOX_TUNNEL_USER} /var/lib/{BOX_TUNNEL_USER}/.ssh
            /usr/sbin/sshd
        """,
        )
        # Use the generated box script verbatim. Only its init system is a stand-in.
        inside(
            box,
            "sh",
            "-ec",
            "cat >/usr/local/bin/systemctl && chmod +x /usr/local/bin/systemctl",
            data=b"""#!/bin/sh
set -eu
case "$1" in
reload|restart)
    if test -s /run/proxy.pid; then
        haproxy -D -f /etc/haproxy/haproxy.cfg -p /run/proxy.pid -sf "$(cat /run/proxy.pid)"
    else
        haproxy -D -f /etc/haproxy/haproxy.cfg -p /run/proxy.pid
    fi ;;
is-active) kill -0 "$(cat /run/proxy.pid)" ;;
*) exit 1 ;;
esac
""",
        )
        inside(
            node,
            "ssh-keygen",
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "rehearsal",
            "-f",
            "/run/tunnel",
        )
        pub = inside(node, "cat", "/run/tunnel.pub").stdout.decode().strip()
        hostkey = inside(box, "cat", "/etc/ssh/ssh_host_ed25519_key.pub").stdout.split()[:2]
        inside(
            node, "sh", "-ec", "cat >/run/hosts", data=b" ".join([BOX.encode(), *hostkey]) + b"\n"
        )
        live = f"/etc/letsencrypt/live/{HOOK}"

        def issue(name, **_):
            inside(
                node,
                "certbot",
                "certonly",
                "--standalone",
                "--http-01-port",
                "5002",
                "-d",
                name,
                "--server",
                "https://pebble:14000/dir",
                "--no-verify-ssl",
                "--non-interactive",
                "--agree-tos",
                "--register-unsafely-without-email",
            )
            crt, key = RemotePublicCertificate.files(name)
            crt.parent.mkdir(parents=True, exist_ok=True)
            for path, leaf in [(crt, "fullchain.pem"), (key, "privkey.pem")]:
                path.write_bytes(inside(node, "cat", f"{live}/{leaf}").stdout)
            return True

        def box_command(argv, input_bytes=None, **_):
            result = inside(box, "sh", "-c", argv[-1], data=input_bytes, check=False)
            return subprocess.CompletedProcess(
                argv, result.returncode, result.stdout.decode(), result.stderr.decode()
            )

        def tunnel(name, hooks=False):
            if inside(node, "test", "-S", "/run/master", check=False).returncode == 0:
                inside(node, "ssh", "-S", "/run/master", "-O", "exit", name)
            unit = RemoteTunnel.render_unit(name, hooks)
            line = next(line for line in unit.splitlines() if line.startswith("ExecStart="))
            argv = shlex.split(line.removeprefix("ExecStart="))
            inside(node, argv[0], "-f", "-M", "-S", "/run/master", *argv[1:])
            return True

        def replace(target, name, value):
            stack.enter_context(patch.object(target, name, value))

        replace(RemoteSettings, "folder", lambda: folder)
        replace(RemoteRelayCertificate, "ensure_addresses", lambda *_: True)
        replace(HooksCertificate, "restore", lambda *_: True)
        replace(HooksCertificate, "obtain", issue)
        replace(RemotePublicCertificate, "install_timer", lambda: True)
        replace(RemoteHooks, "restart_listener", lambda: None)
        replace(RemoteHooks, "_check", lambda _: 2)
        replace(RemoteBox, "_run", box_command)
        replace(RemoteTunnel, "public_key", lambda: pub)
        replace(RemoteTunnel, "install", tunnel)
        replace(RemoteTunnel, "key", lambda: Path("/run/tunnel"))
        replace(RemoteTunnel, "known_hosts", lambda: Path("/run/hosts"))
        RemoteSettings.write({"dns_name": BOX})
        assert RemoteHooks.on(HOOK) == 0
        path = "/kakao/" + RemoteSettings.read_private("hooks_secret")
        inside(node, "sh", "-ec", "cat >/run/path", data=path.encode())
        docker(
            "exec",
            "-d",
            node,
            "python3",
            "-c",
            SERVER,
            str(HOOKS_PORT),
            f"{live}/fullchain.pem",
            f"{live}/privkey.pem",
        )
        inside(node, "sh", "-ec", "curl -fsSk https://pebble:15000/roots/0 >/run/root.pem")

        def post(destination, port, retry=False):
            return inside(
                node,
                "curl",
                "--max-time",
                "3",
                *(["--retry", "4", "--retry-connrefused"] if retry else []),
                "--silent",
                "--fail",
                "--cacert",
                "/run/root.pem",
                "--connect-to",
                f"{HOOK}:443:{destination}:{port}",
                "--data",
                "{}",
                "--config",
                "-",
                data=f'url = "https://{HOOK}{path}"\n'.encode(),
                check=False,
            )

        assert post("localhost", HOOKS_PORT, retry=True).stdout == b"delivered"
        assert post(BOX, 443).stdout == b"delivered", (
            "POST did not reach the listener through the tunnel"
        )
        assert RemoteHooks.off() == 0
        assert post("localhost", HOOKS_PORT).stdout == b"delivered", "listener control failed"
        closed = post(BOX, 443)
        assert closed.returncode != 0 and not closed.stdout, "the hooks name is still open"
        print(
            "PASS: Pebble issuance, direct listener, tunneled POST, hooks off, listener control, closed name"
        )


if __name__ == "__main__":
    main()
