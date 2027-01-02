"""The primary's certificate authority, as its services see it (FRONTDOOR R35, R37).

The authority's key is in a folder only root can enter. The services run as the user, so they
never open it: they hand a certificate request to the root helper through `sudo -n` and get the
certificate back (`ragon-node-root cluster-ca ...`, host_root_helper.py). The helper fixes what a
node's and the primary's certificate may do, and takes nothing but the public key from a request.
That protects the key from being copied. It does not stop the primary's own account from asking
for a certificate, which it must be able to do.
"""

import subprocess
from collections.abc import Sequence
from typing import Final, Self

from dreamference.config.file_lock import FileLock
from dreamference.node.cluster_authority_error import ClusterAuthorityError
from dreamference.node.cluster_generations import ClusterGenerations
from dreamference.node.cluster_tls import PRIMARY_FILE, TRUST_FILE, ClusterTls
from dreamference.vllm_server.host_root_helper import HELPER_PATH

VERB: Final[str] = "cluster-ca"
TIMEOUT_S: Final[int] = 60
USAGE_EXIT: Final[int] = 2
HELPER_VOICE: Final[str] = "ragon-node-root:"  # how each refusal of the helper itself begins
BEGIN: Final[str] = "-----BEGIN CERTIFICATE-----"
INSTALL_HINT: Final[str] = "run `sudo ragon-admin host root-helper install` on the primary"


class HelperAnswer(str):
    """What the helper answered, with what it warned about in that very answer."""

    warning: str

    def __new__(cls, text: str, warning: str = "") -> Self:
        """Makes it from the helper's two outputs."""
        made = super().__new__(cls, text)
        made.warning = warning
        return made


class ClusterAuthority:
    """Asks the root helper to make the authority, to sign and to revoke."""

    helper: tuple[str, ...] = ("sudo", "-n", HELPER_PATH)

    @classmethod
    def ensure(cls) -> str:
        """Makes the authority when there is none, and keeps this machine's trust file current.

        Returns:
            str: The authority's certificate and its revocation list (PEM).

        Raises:
            ClusterAuthorityError: When the helper is missing, too old or fails.
        """
        return cls._trust("init")

    @classmethod
    def trust(cls) -> str:
        """Returns the authority's certificate and its current revocation list (PEM)."""
        return cls._trust("trust")

    @classmethod
    def sign_node(cls, node_id: str, request: str) -> str:
        """Signs a node's certificate: good for a server only, under `ClusterTls.node_name`.

        Args:
            node_id: The paired node's id.
            request: Its certificate request (PEM, EC P-256); only the public key is used.
        """
        return cls._ask("sign-node", node_id, request=request)

    @classmethod
    def sign_primary(cls, names: Sequence[str], request: str) -> str:
        """Signs the primary's certificate, for its nodes and for the clients at its door.

        Args:
            names: The door's DNS names, lower-case; the primary's own node name may follow them.
            request: The certificate request (PEM, EC P-256); only the public key is used.
        """
        return cls._ask("sign-primary", *names, request=request)

    @classmethod
    def revoke_node(cls, node_id: str) -> str:
        """Revokes every certificate of a node. The primary refuses it from its next connection.

        Returns:
            str: The new trust (PEM), already written on this machine.
        """
        return cls._trust("revoke-node", node_id)

    @classmethod
    def revoke_primary(cls) -> str:
        """Revokes every certificate of the primary; `NodeCertificate.replace_primary` uses it.

        Returns:
            str: The new trust (PEM). A node refuses the old certificate once it holds this.
        """
        return cls._trust("revoke-primary")

    @classmethod
    def backup_key(cls, certificate: str = "") -> list[str]:
        """Sets the key the authority is sealed to in a backup; the first one set stays.

        Args:
            certificate: A certificate (PEM) of that key's public half; empty only asks.

        Returns:
            list[str]: The authority's certificate, then the backup key's when one is set.
        """
        answer = cls._ask("backup-key", request=certificate)
        return [BEGIN + part for part in answer.split(BEGIN)[1:]]

    @classmethod
    def export(cls) -> str:
        """Returns the authority for a backup: two certificates, and all of it sealed (PEM).

        Only the backup passphrase opens the sealed part, so this account cannot read it.
        """
        return cls._ask("export")

    @classmethod
    def check_import(cls, opener: str, sealed: str) -> str:
        """Checks that a backed-up authority opens and may be put here; changes nothing.

        Args:
            opener: The backup key's private half (PEM), handed over on standard input only.
            sealed: What `export` returned.

        Returns:
            str: The certificate of the authority in the backup (PEM).
        """
        return cls._ask("check-import", request=opener + sealed)

    @classmethod
    def restore(cls, opener: str, sealed: str) -> str:
        """Puts a backed-up authority on this machine; arguments as `check_import`.

        The same authority is left as it is, since it knows later revocations. One that has
        given certificates to nodes is never replaced.

        Returns:
            str: The new trust (PEM), already written on this machine.
        """
        return cls._trust("import", request=opener + sealed)

    @classmethod
    def _trust(cls, *arguments: str, request: str | None = None) -> str:
        path = ClusterTls.directory() / TRUST_FILE
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            # Asked and written under one lock: an older list never replaces a newer one.
            with path.with_suffix(".lock").open("a+b") as lock:
                FileLock.lock(lock)
                trust = cls._ask(*arguments, request=request)
                # Beside a certificate of another authority or a revoked one it would stop the
                # primary: `NodeCertificate` then writes it together with the new certificate.
                if arguments[0] == "revoke-node" or ClusterGenerations.serves(
                    path.parent, PRIMARY_FILE, trust
                ):
                    ClusterGenerations.publish(path.parent, trust)
        except OSError as error:
            raise ClusterAuthorityError(f"could not write {path.name}: {error}") from error
        return trust

    @classmethod
    def _ask(cls, *arguments: str, request: str | None = None) -> str:
        command = [*cls.helper, VERB, *arguments]
        try:
            answer = subprocess.run(
                command,
                input=request or "",
                capture_output=True,
                text=True,
                timeout=TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as error:
            raise ClusterAuthorityError(f"the root helper did not run: {error}") from error
        if answer.returncode == 0 and answer.stdout.startswith(BEGIN):
            voiced = [
                line.removeprefix(HELPER_VOICE).strip()
                for line in answer.stderr.splitlines()
                if line.startswith(HELPER_VOICE)
            ]
            return HelperAnswer(answer.stdout, "; ".join(voiced))
        reason = answer.stderr.strip()[-300:] or f"exit {answer.returncode}"
        # sudo itself refusing, or a helper of an older release: the same step mends both.
        if answer.returncode == USAGE_EXIT or HELPER_VOICE not in answer.stderr:
            raise ClusterAuthorityError(
                f"the root helper is missing or from an older release; {INSTALL_HINT} ({reason})"
            )
        raise ClusterAuthorityError(reason)


__all__ = [
    "BEGIN",
    "HELPER_VOICE",
    "INSTALL_HINT",
    "TIMEOUT_S",
    "USAGE_EXIT",
    "VERB",
    "ClusterAuthority",
    "ClusterAuthorityError",
    "HelperAnswer",
]
