"""The two stand-ins .github/scripts/release_check_machine.sh needs beside the candidate's own programs.

release_check_primary.py stub PORT             a node without accounts that only says it is up (loopback)
release_check_primary.py accounts|local CREDS  one disposable primary in HOME, made with the product's classes

`accounts` writes a store whose one account is the admin; its random password goes to CREDS/pass (0600).
Company sign-in is on with a provider that does not exist: the release check approves with the password.
"""

import json
import secrets
import shutil
import sys
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MODEL = {"id": "stub-model", "object": "model", "owned_by": "ci", "max_model_len": 32768}
NODE = {
    "node_id": "node-1",
    "node_name": "node-1",
    "primary_id": "node-1",
    "primary_name": "node-1",
}
ACCOUNTS = "accounts"
ANSWERS = {
    "/health": {},
    "/v1/models": {"object": "list", "data": [MODEL]},
    "/ragon/v1/info": {**NODE, "accounts": False},
}


class Stub(BaseHTTPRequestHandler):
    """Health, models and node info; anything else is 404, which the launcher reads as "not offered"."""

    def do_GET(self) -> None:
        """Answer one of ANSWERS."""
        answer = ANSWERS.get(self.path.split("?")[0])
        body = json.dumps({"error": "none"} if answer is None else answer).encode()
        self.send_response(404 if answer is None else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args) -> None:  # noqa: A002 (the stdlib's name)
        """Say nothing."""


def accounts(creds: Path) -> None:
    """The account store: one admin, and company sign-in offered but never reachable."""
    from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
    from dreamference.accounts.accounts_store import AccountsStore

    store = AccountsStore(primary_name="gatebox", audit_sink=lambda _line: None)
    password = secrets.token_urlsafe(18)
    store.create_user("alice", password)
    company = AccountsEnterpriseStore(store)
    provider = "https://idp.invalid"
    row = company.edit(
        secrets.token_urlsafe(24),
        issuer=provider,
        client_id="ragon-test",
        label="Test",
        web_origin="https://gatebox.local:3100",
        approved=True,
        endpoints={
            "authorization_endpoint": f"{provider}/a",
            "token_endpoint": f"{provider}/t",
            "jwks_uri": f"{provider}/k",
        },
    )
    if not company.activate(row):
        raise SystemExit("company sign-in could not be switched on")
    company.set_state("mode", "optional")
    creds.mkdir(mode=0o700, parents=True)
    for name, value in (("user", "alice"), ("pass", password)):
        file = creds / name
        file.touch(0o600)
        file.write_text(value + "\n", encoding="utf-8")


def primary(kind: str, creds: Path) -> None:
    """Node id, settings, accounts, TLS and the gate's state folder."""
    config = Path.home() / ".config/dreamference"
    config.mkdir(parents=True, mode=0o700)
    (config / "node-id").write_text(f"{uuid.uuid4()}\n", encoding="utf-8")
    enabled = "true" if kind == ACCOUNTS else "false"
    (config / "config.toml").write_text(f"[accounts]\nenabled = {enabled}\n", encoding="utf-8")
    (config / "node-advertise.json").write_text(json.dumps({"advertise": True, "web": True}))
    from dreamference.vllm_server import model_gate as gate

    if kind == ACCOUNTS:
        accounts(creds)
    gate.GATE_DIR.mkdir(parents=True)
    # What ModelGate.start copies beside the service.
    sources = (
        gate.SERVICE_SOURCE,
        gate.ADAPTERS_SOURCE,
        gate.GUARD_SOURCE,
        gate.TLS_SOURCE,
        gate.LISTENER_SOURCE,
        gate.DOOR_SOURCE,
        *gate.PORT_SOURCES,
        gate.AUTH_SOURCE,
        gate.COMPAT_SOURCE,
        gate.PLACEMENT_SOURCE,
        *gate.CONTROL_SOURCES,
        gate.PAUSE_SOURCE,
        gate.MANAGED_SOURCE,
        *gate.TURNS_SOURCES,
        gate.CLOUD_SOURCE,
        *gate.EXEC_REGISTRY_SOURCES,
        *gate.CLAUDE_SOURCES,
        *gate.REPORT_SOURCES,
        *gate.TELEMETRY_SOURCES,
    )
    for source in sources:
        shutil.copyfile(source, gate.GATE_DIR / source.name)
    gate.ModelGate.copy_front_door()
    if not gate.ModelGateTls.stage(gate.ModelGateTls.ensure(), gate.GATE_DIR):
        raise SystemExit("the gate has no certificate")
    gate.ModelGate.write_node_info()
    gate.ModelGate.write_auth_settings()


def main(argv: list[str]) -> None:
    """Run the stand-in the command line names."""
    match argv:
        case ["stub", port]:
            ThreadingHTTPServer(("127.0.0.1", int(port)), Stub).serve_forever()
        case ["accounts" | "local" as kind, creds]:
            primary(kind, Path(creds))
        case _:
            raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
