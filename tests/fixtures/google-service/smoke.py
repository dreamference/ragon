"""Run the staged Google image and the installed Gmail CLI against a disposable mailbox."""

import ipaddress
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.request
from contextlib import ExitStack
from pathlib import Path
from typing import Any, Final
from unittest.mock import patch
from uuid import uuid4

from imap_peer import ACCESS, ACCOUNT, BODY, MESSAGE_ID, QUERY, SUBJECT

FIXTURE: Final[Path] = Path(__file__).resolve().parent
CLI: Final[str] = """\
import runpy
import sys
import urllib.request
from dreamference.chat import gmail_client


class FixtureHTTPHandler(urllib.request.HTTPHandler):
    def http_request(self, request):
        # The TCP connection uses the bridge address, but the service expects a loopback Host.
        request.add_unredirected_header("Host", "localhost")
        return super().http_request(request)


urllib.request.install_opener(urllib.request.build_opener(FixtureHTTPHandler()))
gmail_client.GMAIL_SERVICE_URL = sys.argv.pop(1)
sys.argv.pop(0)
runpy.run_path(sys.argv[0], run_name="__main__")
"""


def docker(*args: str, check: bool = True) -> str:
    """Run a bounded Docker command and return its output."""
    result = subprocess.run(
        ["docker", *args], capture_output=True, text=True, timeout=120, check=False
    )
    if check and result.returncode:
        raise RuntimeError(f"docker {args[0]} failed: {result.stderr.strip()}")
    return result.stdout.strip()


def wait_for_service(url: str) -> None:
    """Wait for the real HTTP listener to answer, with a bounded startup deadline."""
    request = urllib.request.Request(f"{url}/status", headers={"Host": "localhost"})
    deadline = time.monotonic() + 15
    while True:
        try:
            with urllib.request.urlopen(request, timeout=1):
                pass
        except OSError as exc:
            if time.monotonic() >= deadline:
                raise RuntimeError("Staged Google container did not answer /status") from exc
        else:
            return
        time.sleep(0.25)


def gmail(url: str, *args: str) -> Any:
    """Run the actual console script using the fixture's private HTTP origin."""
    admin = Path(sys.executable).with_name("ragon-admin")
    result = subprocess.run(
        [sys.executable, "-c", CLI, url, str(admin), "gmail", *args, "--json"],
        capture_output=True,
        text=True,
        timeout=40,
        check=False,
    )
    assert result.returncode == 0, (args[0], result.stdout, result.stderr)
    return json.loads(result.stdout)


def verify_mailbox(url: str, scope: str) -> None:
    """Check that the CLI reports the seeded account and retrieves the message over IMAP."""
    status = gmail(url, "status")
    assert status["connected"] is True, status
    assert status["accounts"] == [{"email": ACCOUNT, "scopes": [scope]}], status
    matches = gmail(url, "search", QUERY)
    assert matches == {
        "messages": [
            {
                "id": f"{ACCOUNT}|{MESSAGE_ID}",
                "from": "sender@example.invalid",
                "subject": SUBJECT,
                "date": "Tue, 1 Dec 2026 12:00:00 +0000",
            }
        ]
    }, matches
    assert gmail(url, "search", "subject:missing") == {"messages": []}
    message = gmail(url, "read", matches["messages"][0]["id"])
    assert message["id"] == MESSAGE_ID, message
    assert message["subject"] == SUBJECT, message
    assert message["body"].strip() == BODY, message


def run_smoke(home: Path) -> None:
    """Create isolated Docker resources and exercise the real GoogleService lifecycle."""
    # These imports resolve the credentials path using the disposable HOME.
    from dreamference.chat import gmail_credentials, google_service, sidecar_network
    from dreamference.chat.gmail_search_service import GMAIL_SCOPE, GmailSearchService

    network = f"ragon-google-test-{uuid4().hex}"
    service = f"{network}-service"
    imap = f"{network}-imap"
    image = google_service.GOOGLE_SERVICE_IMAGE
    folder = Path(gmail_credentials.CREDENTIALS_DIR)
    folder.mkdir(mode=0o700, parents=True)
    assert GmailSearchService.save_token(ACCOUNT, ACCESS, 3600, str(folder), scopes=[GMAIL_SCOPE])

    tls = home / "tls"
    tls.mkdir()
    cert, key = tls / "cert.pem", tls / "key.pem"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=imap.gmail.com",
            "-out",
            str(cert),
            "-keyout",
            str(key),
        ],
        capture_output=True,
        check=True,
        timeout=15,
    )
    if not docker("image", "inspect", "--format", "{{.Id}}", image, check=False):
        docker("pull", image)

    with (
        patch.object(google_service, "GOOGLE_CONTAINER_NAME", service),
        patch.object(google_service, "SIDECAR_NETWORK", network),
        patch.object(sidecar_network, "SIDECAR_NETWORK", network),
        patch.object(
            google_service, "GOOGLE_HOST_PORT", 0
        ),  # Docker allocates a free loopback port.
        ExitStack() as cleanup,
    ):
        docker("network", "create", "--internal", network)
        cleanup.callback(docker, "network", "rm", network)
        cleanup.callback(docker, "rm", "-f", imap, check=False)
        docker(
            "run",
            "-d",
            "--name",
            imap,
            "--network",
            network,
            "--network-alias",
            "imap.gmail.com",
            "--mount",
            f"type=bind,src={FIXTURE / 'imap_peer.py'},dst=/imap_peer.py,readonly",
            "--mount",
            f"type=bind,src={tls},dst=/tls,readonly",
            image,
            "python3",
            "/imap_peer.py",
            "/tls/cert.pem",
            "/tls/key.pem",
        )
        cleanup.callback(docker, "rm", "-f", service, check=False)
        try:
            assert google_service.GoogleService.start(), google_service.GoogleService.problem
            # Docker internal bridges allow the host to reach the container directly.
            # Some daemon configurations omit published ports on internal networks.
            networks = json.loads(
                docker("inspect", "--format", "{{json .NetworkSettings.Networks}}", service)
            )
            assert set(networks) == {network}, "Google container left the isolated fixture network"
            address = ipaddress.IPv4Address(networks[network]["IPAddress"])
            url = f"http://{address}:8000"
            wait_for_service(url)
            verify_mailbox(url, GMAIL_SCOPE)
        except Exception:
            for name in (service, imap):
                # `docker logs` keeps the streams apart, and a Python traceback is on stderr.
                subprocess.run(
                    ["docker", "logs", "--tail", "20", name],
                    stdout=sys.stderr,
                    timeout=120,
                    check=False,
                )
            raise
        assert google_service.GoogleService.stop(), "GoogleService.stop() failed"
        assert not docker("inspect", service, check=False).strip("[]"), "Container was left behind"


def main() -> None:
    """Use a fresh home and bypass ambient HTTP proxies for the loopback client."""
    with (
        tempfile.TemporaryDirectory(prefix="ragon-google-test-") as directory,
        patch.dict(os.environ, {"HOME": directory, "no_proxy": "*"}),
    ):
        run_smoke(Path(directory))
    print("Google service container smoke passed (Gmail status, search, read, stop)")


if __name__ == "__main__":
    main()
