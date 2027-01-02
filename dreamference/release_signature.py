"""Verification of the signed installer and fit companion for fleet node provisioning."""

import hashlib
import os
import re
import subprocess
import tempfile
from pathlib import Path
from typing import Final

from dreamference.hardware.adapter_signature import RELEASE_KEYS

KEY_TYPE: Final[str] = "ssh-ed25519"
WINDOWS_OS: Final[str] = "nt"
GIT_OPENSSH_KEYGEN: Final[str] = r"C:\Program Files\Git\usr\bin\ssh-keygen.exe"
KEY_FIELDS: Final[int] = 2
PRINCIPAL: Final[str] = "ragon-release"
MANIFEST: Final[str] = "SHA256SUMS"
TRANSITION: Final[str] = "release-key-transition.pub"
NODE_ASSETS: Final[tuple[str, ...]] = ("install.sh", "fit.sh")


class ReleaseSignature:
    """Authenticates the fleet node entry point using the installed release keys."""

    @classmethod
    def node_checksums(cls, bundle: Path) -> dict[str, str]:
        """Verify the manifest and mandatory node assets before an installer can run.

        Args:
            bundle: Directory containing the cached release assets.

        Returns:
            dict[str, str]: Digests of the verified files to check after transport.

        Raises:
            ValueError: A signature or digest is missing or invalid.
            OSError: An asset or the signature verifier could not be opened.
        """
        manifest = cls.verified_manifest(bundle)

        checksums = {MANIFEST: hashlib.sha256(manifest).hexdigest()}
        for name in NODE_ASSETS:
            entries = re.findall(
                rb"^(\S+)[ \t]+\*?" + re.escape(name.encode()) + rb"[ \t]*\r?$",
                manifest,
                re.MULTILINE,
            )
            if not entries:
                raise ValueError(f"{MANIFEST} does not list {name}")
            if len(entries) != 1 or not re.fullmatch(rb"[0-9a-f]{64}", entries[0]):
                raise ValueError(f"{MANIFEST} has an invalid or ambiguous digest for {name}")
            digest = entries[0].decode("ascii")
            if not (bundle / name).is_file():
                raise ValueError(f"the release bundle is missing {name}")
            if hashlib.sha256((bundle / name).read_bytes()).hexdigest() != digest:
                raise ValueError(f"{name} does not match signed {MANIFEST}")
            checksums[name] = digest
        return checksums

    @classmethod
    def verified_manifest(cls, bundle: Path, *, use_digest: bool = False) -> bytes:
        """Read the manifest after checking its signature and any release key endorsement.

        Args:
            bundle: Directory containing the release sums and signatures.
            use_digest: Allow the signed short digest for Windows OpenSSH.

        Returns:
            bytes: The authenticated manifest.
        """
        manifest = (bundle / MANIFEST).read_bytes()
        with tempfile.TemporaryDirectory(prefix="ragon-release-verify-") as work:
            signers = Path(work) / "allowed_signers"
            signers.write_text(cls._signer_lines(RELEASE_KEYS), encoding="utf-8")
            transition = bundle / TRANSITION
            endorsement = bundle / f"{TRANSITION}.sig"
            if transition.exists() or endorsement.exists():
                keys = transition.read_bytes()
                cls._verify(keys, endorsement, signers, "ragon-release-key")
                with signers.open("a", encoding="utf-8") as handle:
                    handle.write(cls._signer_lines(keys.decode().splitlines()))
            signature = bundle / f"{MANIFEST}.sig"
            digest = bundle / f"{MANIFEST}.digest"
            digest_sig = bundle / f"{MANIFEST}.digest.sig"
            if use_digest and (digest.exists() or digest_sig.exists()):
                data = digest.read_bytes()
                expected = f"{hashlib.sha256(manifest).hexdigest()}  {MANIFEST}\n".encode()
                if data != expected or not signature.is_file():
                    raise ValueError(f"{MANIFEST} does not match its signed digest")
                cls._verify(data, digest_sig, signers, "ragon-release-digest")
                return manifest
            cls._verify(manifest, signature, signers, PRINCIPAL)

        return manifest

    @staticmethod
    def _signer_lines(keys: list[str] | tuple[str, ...]) -> str:
        lines = []
        for key in keys:
            fields = key.split()
            if len(fields) >= KEY_FIELDS and fields[0] == KEY_TYPE:
                lines.append(f"{PRINCIPAL} {fields[0]} {fields[1]}\n")
        return "".join(lines)

    @staticmethod
    def _keygen_executable() -> str:
        if os.name == WINDOWS_OS and Path(GIT_OPENSSH_KEYGEN).is_file():
            return GIT_OPENSSH_KEYGEN
        return "ssh-keygen"

    @classmethod
    def _verify(cls, data: bytes, signature: Path, signers: Path, namespace: str) -> None:
        payload = signers.with_name("payload")
        payload.write_bytes(data)
        try:
            with payload.open("rb") as handle:
                result = subprocess.run(
                    [
                        cls._keygen_executable(),
                        "-Y",
                        "verify",
                        "-f",
                        str(signers),
                        "-I",
                        PRINCIPAL,
                        "-n",
                        namespace,
                        "-s",
                        str(signature),
                    ],
                    stdin=handle,
                    capture_output=True,
                    timeout=30,
                    check=False,
                )
        except FileNotFoundError as error:
            raise OSError("ssh-keygen (OpenSSH 8.1 or newer) is required") from error
        except subprocess.TimeoutExpired as error:
            raise OSError("ssh-keygen timed out checking the release signature") from error
        if result.returncode:
            raise ValueError(f"{signature.name} could not be verified with a trusted release key")
