"""What a first sign-in must not leave in any log (specs/DREAMFERENCE_AUTH.md section 18.1, step 4)."""

from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.accounts.accounts_oauth import Answer

# What an answer's fields hold, by the name a person knows it by.
KINDS: Final = {
    "access_token": "access token",
    "refresh_token": "refresh token",
    "id_token": "identity token",
    "user_code": "sign-in code",
    "usercode": "sign-in code",
    "device_code": "device code",
    "device_auth_id": "device code",
    "code": "authorization code",
    "authorization_code": "authorization code",
    "code_verifier": "code verifier",
}
# What a company row issues at least (the specification's list). A row that learned less looked for less.
COMPANY_KINDS: Final = frozenset(
    (
        "access token",
        "refresh token",
        "identity token",
        "sign-in code",
        "authorization code",
        "cookie",
    )
)
# Shorter words are error codes ("denied"), never a secret.
LEAST: Final = 8
HIDDEN: Final = "[redacted]"


class Secrets:
    """Every password, code, cookie and token of one run, and where one of them was found."""

    def __init__(self, file: Path) -> None:
        """`file` is private to the run; the window's test adds to it and reads it too."""
        self.file = file
        self.found: set[tuple[str, str]] = set()
        file.touch(mode=0o600)

    def add(self, kind: str, value: object) -> None:
        """Remember one secret."""
        if isinstance(value, str) and len(value) >= LEAST:
            with self.file.open("a", encoding="utf-8") as out:
                out.write(json.dumps({"kind": kind, "value": value}) + "\n")

    def learn(self, answer: object) -> None:
        """Remember what an answer hands out, at any depth."""
        if isinstance(answer, dict):
            for key, value in answer.items():
                if kind := KINDS.get(key):
                    self.add(kind, value)
                self.learn(value)
        elif isinstance(answer, list):
            for value in answer:
                self.learn(value)

    def watch(self, handle: Callable[..., Answer]) -> Callable[..., Answer]:
        """`handle` of the accounts service, with everything that it issues remembered."""

        def watched(*asked: object) -> Answer:
            answer = handle(*asked)
            self.learn(answer[2])
            return answer

        return watched

    def known(self) -> dict[str, str]:
        """Each secret with its kind."""
        lines = self.file.read_text(encoding="utf-8").splitlines()
        return {entry["value"]: entry["kind"] for entry in map(json.loads, lines)}

    def clean(self, artifact: str, text: str) -> str:
        """`text` without the secrets; each one it held is noted against `artifact`."""
        known = self.known()
        for value in sorted(known, key=len, reverse=True):
            if value in text:
                self.found.add((artifact, known[value]))
                text = text.replace(value, HIDDEN)
        return text

    def scan(self, artifact: str, folder: Path) -> None:
        """Note every secret in the files below `folder`."""
        for file in folder.rglob("*"):
            if file.is_file():
                self.clean(artifact, file.read_bytes().decode("latin-1"))
