"""A throwaway home that is signed in to one primary: Codex's plain file and the record beside it."""

import base64
import hashlib
import json
import ssl
import time
from pathlib import Path

ACCOUNT = "fixture"


def _part(value: dict) -> str:
    return base64.urlsafe_b64encode(json.dumps(value).encode()).decode().rstrip("=")


def id_token(primary_id: str) -> str:
    """An unsigned id token of the account at `primary_id`; a client only parses it."""
    claims = {
        "sub": ACCOUNT,
        "exp": int(time.time()) + 86400,
        "https://api.openai.com/auth": {"chatgpt_account_id": ACCOUNT},
        "https://ragon.dev/auth": {"org": primary_id},
    }
    return f"{_part({'alg': 'none', 'typ': 'JWT'})}.{_part(claims)}.fixture"


def bind(
    home: Path, primary_id: str, authority: Path | None = None, kind: str | None = None
) -> None:
    """Bind `home` to `primary_id`, which proves itself by the certificate in `authority`."""
    home.mkdir(parents=True, exist_ok=True)
    certificate = ssl.PEM_cert_to_DER_cert(authority.read_text()) if authority else b""
    fingerprint = hashlib.sha256(certificate).hexdigest()
    if authority:
        for file in (
            home / "authorities" / f"{fingerprint}.pem",
            home / "nodes" / primary_id / "ca.pem",
        ):
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(authority.read_bytes())
    record = {
        "primary_id": primary_id,
        "primary_name": primary_id,
        "authority_sha256": fingerprint,
        **({"kind": kind} if kind else {}),
    }
    (home / "primary.json").write_text(json.dumps(record), encoding="utf-8")


def sign_in(home: Path, access_token: str, primary_id: str, authority: Path | None = None) -> None:
    """Sign `home` in at `primary_id` with a made-up account that only its access token names."""
    document = {
        "auth_mode": "chatgpt",
        "tokens": {
            "id_token": id_token(primary_id),
            "access_token": access_token,
            "refresh_token": "fixture",
            "account_id": ACCOUNT,
        },
        "last_refresh": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    keep(home, document, primary_id, authority)


def keep(home: Path, document: dict, primary_id: str, authority: Path | None = None) -> None:
    """Sign `home` in at `primary_id` with the account sign-in `document` that it gave."""
    bind(home, primary_id, authority, "account")
    (home / "auth.json").write_text(json.dumps(document), encoding="utf-8")
