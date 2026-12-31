"""The fleet file (Admin row A41): the setup of a fleet in one file, encrypted with a passphrase.

``fleet.export`` collects the settings, the node list, the placement rules and, when asked, the
accounts; ``fleet.import`` rebuilds them on a fresh primary (RQ-54.1, RQ-54.2). The file is AES-256-GCM
under a key scrypt derives from the passphrase the admin types; nothing in it is readable without
the passphrase and a wrong one is refused before anything is applied. The passphrase is never kept.

The sections are read and written through callables the caller passes in, so this module touches no
machine state itself. User-facing text is in ``MESSAGES`` (English source; the keys move to the
translation table in one step).
"""

import base64
import contextlib
import json
import logging
import os
import unicodedata
from collections.abc import Callable, Mapping
from datetime import UTC, datetime
from typing import Any, Final

FORMAT: Final[str] = "ragon-fleet"
VERSION: Final[int] = 1
MAX_BYTES: Final[int] = 16 * 1024 * 1024
SALT_BYTES: Final[int] = 16
NONCE_BYTES: Final[int] = 12
MIN_SCRYPT_N: Final[int] = 2**15
SCRYPT_N: Final[int] = 2**15
MAX_SCRYPT_N: Final[int] = 2**17
SCRYPT_R: Final[int] = 8
SCRYPT_P: Final[int] = 1
MIN_PASSPHRASE: Final[int] = 8
KDF: Final[str] = "scrypt"
LOG: Final[logging.Logger] = logging.getLogger(__name__)

SECTIONS: Final[tuple[str, ...]] = ("settings", "nodes", "placement")
ACCOUNTS: Final[str] = "accounts"
# Applied in this order: the node list before the rules that name its nodes, accounts last.
APPLY_ORDER: Final[tuple[str, ...]] = ("settings", "nodes", "placement", ACCOUNTS)

MESSAGES: Final[dict[str, str]] = {
    "fleet.file.passphrase_short": "The passphrase must be at least 8 characters.",
    "fleet.file.not_a_fleet_file": "This is not a fleet file.",
    "fleet.file.too_large": "The file is larger than 16 MB.",
    "fleet.file.version": "This fleet file has a version this primary cannot read.",
    "fleet.file.wrong_passphrase": "The passphrase is wrong or the file was changed.",
    "fleet.file.unknown_section": "The file holds a section this primary does not know.",
    "fleet.file.cannot_apply": "This primary cannot rebuild every section of the file; nothing was changed.",
}

Collector = Callable[[], Any]
Applier = Callable[[Any], None]


class FleetFile:
    """Builds and reads the encrypted fleet file; stateless."""

    @classmethod
    def _key(
        cls, passphrase: str, salt: bytes, n: int, r: int, p: int, normalise: bool = True
    ) -> bytes:
        """Derive the 256-bit key from the passphrase by scrypt.

        Args:
            passphrase: What the admin typed.
            salt: The file's random salt.
            n: scrypt cost.
            r: scrypt block size.
            p: scrypt parallelism.
            normalise: Fold the passphrase to NFC first (files before 0.9.11 did not).

        Returns:
            The 32-byte key.
        """
        from cryptography.hazmat.primitives.kdf.scrypt import Scrypt

        typed = unicodedata.normalize("NFC", passphrase) if normalise else passphrase
        return Scrypt(salt=salt, length=32, n=n, r=r, p=p).derive(typed.encode("utf-8"))

    @classmethod
    def _header(cls, salt: bytes, nonce: bytes) -> dict[str, Any]:
        return {
            "format": FORMAT,
            "version": VERSION,
            "kdf": KDF,
            "n": SCRYPT_N,
            "r": SCRYPT_R,
            "p": SCRYPT_P,
            "salt": base64.b64encode(salt).decode("ascii"),
            "nonce": base64.b64encode(nonce).decode("ascii"),
        }

    @classmethod
    def _aad(cls, header: Mapping[str, Any]) -> bytes:
        return json.dumps(dict(header), sort_keys=True, separators=(",", ":")).encode("ascii")

    @classmethod
    def seal(cls, sections: Mapping[str, Any], passphrase: str) -> bytes:
        """Encrypt the sections into the file's bytes.

        Args:
            sections: Section name to its JSON-able content.
            passphrase: The admin's passphrase.

        Returns:
            The file: a JSON envelope whose body is AES-256-GCM ciphertext.

        Raises:
            ValueError: Short passphrase, an unknown section or a file over the size cap.
        """
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        if len(unicodedata.normalize("NFC", passphrase)) < MIN_PASSPHRASE:
            raise ValueError(MESSAGES["fleet.file.passphrase_short"])
        if set(sections) - set(APPLY_ORDER):
            raise ValueError(MESSAGES["fleet.file.unknown_section"])
        plain = json.dumps(
            {"createdAt": datetime.now(UTC).isoformat(), "sections": dict(sections)},
            sort_keys=True,
        ).encode("utf-8")
        salt, nonce = os.urandom(SALT_BYTES), os.urandom(NONCE_BYTES)
        header = cls._header(salt, nonce)
        key = cls._key(passphrase, salt, SCRYPT_N, SCRYPT_R, SCRYPT_P)
        body = AESGCM(key).encrypt(nonce, plain, cls._aad(header))
        out = json.dumps({**header, "data": base64.b64encode(body).decode("ascii")}).encode("ascii")
        if len(out) > MAX_BYTES:
            raise ValueError(MESSAGES["fleet.file.too_large"])
        return out

    @classmethod
    def _decrypt(
        cls,
        passphrase: str,
        salt: bytes,
        cost: tuple[int, int, int],
        nonce: bytes,
        body: bytes,
        header: Mapping[str, Any],
    ) -> bytes:
        """Decrypts the body; a 0.9.10 file's key came from the passphrase as typed.

        Raises:
            ValueError: Neither the normalised nor the typed passphrase opens the file.
        """
        from cryptography.exceptions import InvalidTag
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        folded = unicodedata.normalize("NFC", passphrase) != passphrase
        for normalise in (True, False) if folded else (True,):
            key = cls._key(passphrase, salt, *cost, normalise)
            try:
                return AESGCM(key).decrypt(nonce, body, cls._aad(header))
            except InvalidTag:
                continue
        raise ValueError(MESSAGES["fleet.file.wrong_passphrase"])

    @classmethod
    def open(cls, blob: bytes, passphrase: str) -> dict[str, Any]:
        """Decrypt a fleet file and return its sections.

        Args:
            blob: The file's bytes.
            passphrase: The admin's passphrase.

        Returns:
            Section name to content.

        Raises:
            ValueError: Not a fleet file, too large, another version, an unknown section, or a
                wrong passphrase or changed file (the two are not told apart).
        """
        if len(blob) > MAX_BYTES:
            raise ValueError(MESSAGES["fleet.file.too_large"])
        try:
            doc = json.loads(blob)
            if doc["format"] != FORMAT:
                raise KeyError("format")
            version = doc["version"]
            header = {
                k: doc[k] for k in ("format", "version", "kdf", "n", "r", "p", "salt", "nonce")
            }
            salt = base64.b64decode(doc["salt"], validate=True)
            nonce = base64.b64decode(doc["nonce"], validate=True)
            body = base64.b64decode(doc["data"], validate=True)
        except (ValueError, KeyError, TypeError, RecursionError) as exc:
            raise ValueError(MESSAGES["fleet.file.not_a_fleet_file"]) from exc
        if version != VERSION or header["kdf"] != KDF:
            raise ValueError(MESSAGES["fleet.file.version"])
        # Bound cost parameters from the file header (`MIN_SCRYPT_N..MAX_SCRYPT_N`, power of two).
        n_cost, r_cost, p_cost = header["n"], header["r"], header["p"]
        if not all(
            isinstance(v, int) and not isinstance(v, bool) for v in (n_cost, r_cost, p_cost)
        ):
            raise ValueError(MESSAGES["fleet.file.not_a_fleet_file"])
        if (
            not (MIN_SCRYPT_N <= n_cost <= MAX_SCRYPT_N)
            or (n_cost & (n_cost - 1)) != 0
            or (r_cost, p_cost) != (SCRYPT_R, SCRYPT_P)
        ):
            raise ValueError(MESSAGES["fleet.file.not_a_fleet_file"])
        if len(salt) != SALT_BYTES or len(nonce) != NONCE_BYTES:
            raise ValueError(MESSAGES["fleet.file.not_a_fleet_file"])
        plain = cls._decrypt(passphrase, salt, (n_cost, r_cost, p_cost), nonce, body, header)
        try:
            sections = json.loads(plain)["sections"]
        except (ValueError, KeyError, TypeError) as exc:
            raise ValueError(MESSAGES["fleet.file.wrong_passphrase"]) from exc
        if not isinstance(sections, dict) or set(sections) - set(APPLY_ORDER):
            raise ValueError(MESSAGES["fleet.file.unknown_section"])
        return sections

    @classmethod
    def export(
        cls,
        passphrase: str,
        collectors: Mapping[str, Collector],
        *,
        accounts: bool = False,
    ) -> bytes:
        """Collect the fleet setup and seal it (``fleet.export``, RQ-54.1).

        Args:
            passphrase: The admin's passphrase.
            collectors: Section name to a callable returning its content.
            accounts: Also include the accounts (their hashes are in the file, so it is encrypted).

        Returns:
            The encrypted file's bytes.
        """
        if len(unicodedata.normalize("NFC", passphrase)) < MIN_PASSPHRASE:
            raise ValueError(MESSAGES["fleet.file.passphrase_short"])
        names = list(SECTIONS) + ([ACCOUNTS] if accounts else [])
        return cls.seal({name: collectors[name]() for name in names}, passphrase)

    @classmethod
    def restore(
        cls,
        blob: bytes,
        passphrase: str,
        appliers: Mapping[str, Applier],
        checkers: Mapping[str, Applier] | None = None,
        savers: Mapping[str, Callable[[], Callable[[], None]]] | None = None,
    ) -> list[str]:
        """Rebuild the setup from a file (``fleet.import``, RQ-54.2).

        The file is decrypted and checked whole, and every section passes its checker, before the
        first section is applied, so a wrong passphrase, a damaged file or a section that would be
        refused changes nothing. A section that fails all the same while it is applied has what was
        applied put back by the savers.

        Args:
            blob: The file's bytes.
            passphrase: The admin's passphrase.
            appliers: Section name to a callable that writes its content.
            checkers: Section name to a callable that raises `ValueError`, writing nothing, when
                its applier would refuse the content.
            savers: Section name to a callable that notes what its applier will write and returns
                the callable that puts it back.

        Returns:
            The sections applied, in order.
        """
        sections = cls.open(blob, passphrase)
        if set(sections) - set(appliers):
            raise ValueError(MESSAGES["fleet.file.cannot_apply"])
        for name in APPLY_ORDER:
            if name in sections and checkers and name in checkers:
                checkers[name](sections[name])
        return cls._apply(sections, appliers, savers or {})

    @classmethod
    def _apply(
        cls,
        sections: Mapping[str, object],
        appliers: Mapping[str, Applier],
        savers: Mapping[str, Callable[[], Callable[[], None]]],
    ) -> list[str]:
        """Applies the sections in order; a failure puts back what was applied, newest first."""
        done: list[str] = []
        undo: list[Callable[[], None]] = []
        try:
            for name in (n for n in APPLY_ORDER if n in sections):
                put_back = savers[name]() if name in savers else None
                if put_back:
                    undo.append(put_back)
                cls._apply_noted(appliers[name], sections[name], put_back)
                done.append(name)
        except BaseException:
            for put_back in reversed(undo):
                cls._put_back(put_back)
            raise
        finally:
            cls._release(undo)
        return done

    @staticmethod
    def _release(undo: list[Callable[[], None]]) -> None:
        """Lets each saver drop what it kept for putting back."""
        for put_back in undo:
            release = getattr(put_back, "done", None)
            if release:
                with contextlib.suppress(OSError):
                    release()

    @staticmethod
    def _apply_noted(
        applier: Applier, payload: object, put_back: Callable[[], None] | None
    ) -> None:
        """Applies one section; a saver that can tell another writer's change notes what was left."""
        try:
            applier(payload)
        finally:
            wrote = getattr(put_back, "wrote", None)
            if wrote:
                wrote()

    @staticmethod
    def _put_back(put_back: Callable[[], None]) -> None:
        """Runs one saver's result; what cannot be put back is logged and does not stop the rest."""
        try:
            put_back()
        except (OSError, ValueError):
            LOG.warning("A section of the fleet file could not be put back.", exc_info=True)
