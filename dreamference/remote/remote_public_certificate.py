"""The control plane's public certificate (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §15).

Android's NetBird app trusts only the system store, which a user cannot add the node's CA to, so the
box's public name (`remote.dreamference.ai`) gets a Let's Encrypt certificate for the control plane
alone (the owner's decision). It is issued and renewed **on the node**, by lego (pinned
by release and SHA-256) run as the user, with a DNS-01 challenge in the owner's Cloudflare zone: the
key never leaves the node, and the box keeps passing TLS through by server name, unopened.

A CAA record on the box's name lets only this node's ACME account issue for it, and only by DNS-01:
the box, which answers for the name on 443, could otherwise prove control of it to any public CA.

The certificate files live under `~/.config/dreamference/remote/acme/` (lego writes them 0600 in
0700 folders) and are copied into the control plane's `server/` folder, which the container mounts.
NetBird's combined server reads its certificate once at start, so a new one means a container
restart: the peers' WireGuard sessions are peer to peer and carry on, and their management and
signal streams reconnect by themselves.

lego, Cloudflare's API and the TLS probes go through `_run`, `_download`, `_cloudflare` and
`_served_der`; the tests replace those.
"""

import datetime
import hashlib
import io
import json
import logging
import os
import platform
import socket
import ssl
import subprocess
import tarfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import IO, Any, Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.node.service_key import WINDOWS_OS_NAME, is_private_path
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_record import RemoteRecord
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_settings import (
    ACME_PRODUCTION,
    ACME_STAGING,
    CERTIFICATE_ALERT_UNIT,
    CERTIFICATE_SERVICE_UNIT,
    CERTIFICATE_TIMER_UNIT,
    CLOUDFLARE_API,
    CLOUDFLARE_TOKEN_FILE,
    CONTROL_PLANE_PORT,
    LEGO_ARCHIVES,
    LEGO_URL,
    LEGO_VERSION,
    PUBLIC_RENEW_DAYS,
    RemoteSettings,
)

LOG: Final[logging.Logger] = logging.getLogger(__name__)

ARCHITECTURES: Final[dict[str, str]] = {
    "x86_64": "amd64",
    "amd64": "amd64",
    "aarch64": "arm64",
    "arm64": "arm64",
}
# lego's account name under its folder; no e-mail is registered (Let's Encrypt sends none any more).
ACCOUNT_ID: Final[str] = "ragon-node"
KEY_TYPE: Final[str] = "EC256"
LEGO_TIMEOUT_S: Final[int] = 600
RELOAD_WAIT_S: Final[float] = 90.0
RELOAD_POLL_S: Final[float] = 2.0
RELOAD_PENDING: Final[str] = "server/tls.reload-pending"
CAA_ISSUER: Final[str] = "letsencrypt.org"
CAA_TYPE: Final[str] = "CAA"
CAA_MAX_FLAGS: Final[int] = 255
HTTP_OK: Final[int] = 200
PEM_END: Final[str] = "-----END CERTIFICATE-----"
SECRET_WORD: Final[str] = "token"
LEGO_NAME: Final[str] = "lego"
# The CA's 403 when the hint lego sends with a renewal (ARI `replaces`) names a certificate that
# another ACME account got; only this refusal is ordered once more without the hint.
ARI_NOT_OURS: Final[tuple[str, ...]] = (
    "Could not validate ARI replaces field: requester account did not request the certificate "
    "being replaced by this order",
    "acme: error: 403 :: urn:ietf:params:acme:error:unauthorized :: "
    "Could not validate ARI 'replaces' field :: requester account did not request the certificate "
    "being replaced by this order",
)
NOT_AFTER: Final[str] = "notAfter"
ISSUER_FIELDS: Final[tuple[str, str]] = ("organizationName", "commonName")


class RemotePublicCertificate:
    """lego, the CAA record, the copy into the control plane, and the renewal timer."""

    dns_response_limit: int | None = None

    # -- seams ------------------------------------------------------------------------------------

    @classmethod
    def _run(
        cls, argv: list[str], env: dict[str, str] | None = None, timeout: int = LEGO_TIMEOUT_S
    ) -> subprocess.CompletedProcess:
        try:
            return subprocess.run(
                argv, capture_output=True, text=True, timeout=timeout, check=False, env=env
            )
        except (FileNotFoundError, subprocess.TimeoutExpired) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @classmethod
    def _download(cls, url: str) -> bytes | None:
        try:
            with urllib.request.urlopen(url, timeout=120) as response:
                return response.read()
        except OSError as error:
            LOG.error(f"❌ Could not download {url}: {error}")
            return None

    @classmethod
    def _cloudflare(
        cls, method: str, path: str, body: dict[str, Any] | None = None
    ) -> tuple[int, dict[str, Any]]:
        """One call to Cloudflare's API with the owner's token, which is never printed."""
        token = cls.token()
        if token is None:
            return 0, {"errors": [{"message": "no Cloudflare token"}]}
        request = urllib.request.Request(
            CLOUDFLARE_API + path,
            method=method,
            data=json.dumps(body).encode() if body is not None else None,
            headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return response.status, cls._dns_response(response)
        except urllib.error.HTTPError as error:
            try:
                return error.code, cls._dns_response(error)
            except ValueError:
                return error.code, {}
        except (OSError, ValueError) as error:
            return 0, {"errors": [{"message": type(error).__name__}]}

    @classmethod
    def _dns_response(cls, response: IO[bytes]) -> dict[str, Any]:
        limit = cls.dns_response_limit
        raw = response.read() if limit is None else response.read(limit + 1)
        if limit is not None and len(raw) > limit:
            raise ValueError("DNS response too large")
        return cls._object(json.loads(raw or b"{}"))

    @classmethod
    def _delete_record(cls, zone: str, record: dict[str, Any]) -> int:
        status, _ = cls._cloudflare("DELETE", f"/zones/{zone}/dns_records/{record.get('id')}")
        return status

    @staticmethod
    def _object(value: object) -> dict[str, Any]:
        """A reply that is not a JSON object (a list, a string) is an empty one."""
        return value if isinstance(value, dict) else {}

    @classmethod
    def _served_der(cls, host: str, port: int, server_name: str) -> bytes | None:
        """The leaf certificate a TLS server presents, unverified (compared by fingerprint)."""
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        try:
            with (
                socket.create_connection((host, port), timeout=10) as raw,
                context.wrap_socket(raw, server_hostname=server_name) as tls,
            ):
                return tls.getpeercert(binary_form=True)
        except (OSError, ssl.SSLError):
            return None

    # -- files ------------------------------------------------------------------------------------

    @classmethod
    def folder(cls, staging: bool = False) -> Path:
        """The folder lego keeps its account and the certificates in.

        Args:
            staging: Let's Encrypt's staging CA (for a test; its certificates are never served).

        Returns:
            Path: `remote/acme` or `remote/acme-staging`.
        """
        return RemoteSettings.path("acme-staging" if staging else "acme")

    @classmethod
    def files(cls, dns_name: str, staging: bool = False) -> tuple[Path, Path]:
        """Where lego keeps the certificate (with its chain) and its key.

        Args:
            dns_name: The box's public DNS name.
            staging: The staging CA's copy.

        Returns:
            Tuple[Path, Path]: The certificate and the key.
        """
        base = cls.folder(staging) / "certificates"
        return base / f"{dns_name}.crt", base / f"{dns_name}.key"

    @classmethod
    def served_files(cls) -> tuple[Path, Path]:
        """The certificate and key the control plane's container reads.

        Returns:
            Tuple[Path, Path]: `server/tls.crt` and `server/tls.key`.
        """
        return RemoteSettings.path("server", "tls.crt"), RemoteSettings.path("server", "tls.key")

    @classmethod
    def token(cls) -> str | None:
        """The owner's Cloudflare token.

        Returns:
            Optional[str]: The token, or None when the file is missing, empty or readable by
            others than the owner (as `ssh` refuses such a key).
        """
        path = Path(CLOUDFLARE_TOKEN_FILE).expanduser()
        try:
            info = path.stat()
            untrusted = (
                bool(info.st_mode & 0o077)
                if os.name != WINDOWS_OS_NAME
                else not is_private_path(path)
            )
            if untrusted:
                LOG.error(
                    f"❌ {CLOUDFLARE_TOKEN_FILE} may be read by others: chmod 600 {CLOUDFLARE_TOKEN_FILE}"
                )
                return None
            text = path.read_text().strip()
        except OSError:
            return None
        return text or None

    @classmethod
    def fingerprint(cls, pem_or_der: str | bytes | Path | None) -> str | None:
        """The SHA-256 of a certificate's DER: the leaf's, for a PEM chain.

        Args:
            pem_or_der: A PEM file, PEM text or DER bytes.

        Returns:
            Optional[str]: Lowercase hex, or None when there is no certificate.
        """
        if pem_or_der is None:
            return None
        if isinstance(pem_or_der, Path):
            try:
                pem_or_der = pem_or_der.read_text()
            except OSError:
                return None
        if isinstance(pem_or_der, str):
            if PEM_END not in pem_or_der:
                return None
            try:
                der = ssl.PEM_cert_to_DER_cert(pem_or_der.split(PEM_END)[0] + PEM_END + "\n")
            except ValueError:
                return None
        else:
            der = pem_or_der
        return hashlib.sha256(der).hexdigest()

    @classmethod
    def describe(cls, certificate: Path) -> dict[str, Any] | None:
        """A certificate's issuer and days left.

        Args:
            certificate: A PEM file (the leaf first).

        Returns:
            Optional[Dict[str, Any]]: `issuer` (organisation and common name) and `days`, or None.
        """
        result = cls._run(
            [
                "openssl",
                "x509",
                "-in",
                str(certificate),
                "-noout",
                "-enddate",
                "-issuer",
                "-nameopt",
                "multiline,utf8",
            ],
            timeout=30,
        )
        if result.returncode != 0:
            return None
        fields: dict[str, str] = {}
        end = None
        for line in result.stdout.splitlines():
            key, _, value = line.strip().partition("=")
            if key == NOT_AFTER:
                end = value.strip()
            elif key.strip() in ISSUER_FIELDS:
                fields[key.strip()] = value.strip()
        if end is None:
            return None
        try:
            expires = (
                datetime.datetime.strptime(end.replace(" GMT", ""), "%b %d %H:%M:%S %Y")
                .replace(tzinfo=datetime.UTC)
                .timestamp()
            )
        except ValueError:
            return None
        issuer = " ".join(
            part for part in (fields.get("organizationName"), fields.get("commonName")) if part
        )
        return {"issuer": issuer or "unknown", "days": int((expires - time.time()) // 86400)}

    # -- lego -------------------------------------------------------------------------------------

    @classmethod
    def lego(cls) -> Path | None:
        """The lego binary, downloaded once and checked against the pinned SHA-256.

        Returns:
            Optional[Path]: The binary, or None.
        """
        target = RemoteSettings.path("acme", "bin", f"lego-{LEGO_VERSION}")
        if target.is_file() and os.access(target, os.X_OK):
            return target
        arch = ARCHITECTURES.get(platform.machine().lower())
        if arch is None:
            LOG.error(f"❌ lego is not pinned for {platform.machine()}.")
            return None
        url = LEGO_URL.format(version=LEGO_VERSION, arch=arch)
        data = cls._download(url)
        if data is None:
            return None
        digest = hashlib.sha256(data).hexdigest()
        if digest != LEGO_ARCHIVES[arch]:
            LOG.error(f"❌ {url} has SHA-256 {digest}, not the pinned {LEGO_ARCHIVES[arch]}.")
            return None
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
            member = next(
                (m for m in archive.getmembers() if m.name == LEGO_NAME and m.isfile()), None
            )
            handle = archive.extractfile(member) if member else None
            binary = handle.read() if handle else b""
        if not binary:
            LOG.error(f"❌ {url} holds no `lego` binary.")
            return None
        target.parent.mkdir(parents=True, exist_ok=True)
        for folder in (RemoteSettings.folder(), cls.folder(), target.parent):
            folder.chmod(0o700)
        target.write_bytes(binary)
        target.chmod(0o700)
        return target

    @classmethod
    def lego_env(cls) -> dict[str, str]:
        """The environment lego runs in: the token by file, never in the environment itself.

        Returns:
            Dict[str, str]: The environment for lego.
        """
        env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("CF_", "CLOUDFLARE_", "LEGO_"))
        }
        env["CF_DNS_API_TOKEN_FILE"] = str(Path(CLOUDFLARE_TOKEN_FILE).expanduser())
        env["LEGO_LOG_FORMAT"] = "text"
        return env

    @classmethod
    def lego_argv(
        cls, binary: Path, command: list[str], staging: bool, account_id: str = ACCOUNT_ID
    ) -> list[str]:
        """One lego command line against Let's Encrypt.

        Args:
            binary: lego.
            command: The subcommand and its own options.
            staging: The staging CA.
            account_id: lego's account name.

        Returns:
            List[str]: The argv.
        """
        return [
            str(binary),
            *command,
            "--accept-tos",
            "--server",
            ACME_STAGING if staging else ACME_PRODUCTION,
            "--path",
            str(cls.folder(staging)),
            "--account-id",
            account_id,
            "--key-type",
            KEY_TYPE,
        ]

    @classmethod
    def account_url(cls, staging: bool = False, account_id: str = ACCOUNT_ID) -> str | None:
        """The ACME account's URL, which the CAA record names.

        Args:
            staging: The staging CA's account.
            account_id: lego's account name: the control plane's, or the relay's own.

        Returns:
            Optional[str]: The URL, or None before the account exists.

        Raises:
            RemoteRecordError: The account's file is there and does not give the URL.
        """
        host = urllib.parse.urlsplit(ACME_STAGING if staging else ACME_PRODUCTION).hostname or ""
        path = cls.folder(staging) / "accounts" / host / account_id / "account.json"
        record = RemoteRecord.json_object(path)
        if record is None:
            return None
        registration = record.get("registration")
        url = registration.get("accountURL") if isinstance(registration, dict) else None
        if not isinstance(url, str) or not url.startswith("https://"):
            raise RemoteRecordError(
                f"{path} cannot be used: registration.accountURL is malformed or missing"
            )
        return url

    @classmethod
    def register(cls, binary: Path, staging: bool, account_id: str = ACCOUNT_ID) -> str | None:
        """Registers the ACME account once.

        Args:
            binary: lego.
            staging: The staging CA.
            account_id: lego's account name.

        Returns:
            Optional[str]: The account's URL.
        """
        url = cls.account_url(staging, account_id)
        if url:
            return url
        result = cls._run(
            cls.lego_argv(binary, ["accounts", "register"], staging, account_id),
            env=cls.lego_env(),
        )
        if result.returncode != 0:
            LOG.error(f"❌ lego could not register the ACME account: {cls._tail(result)}")
            return None
        return cls.account_url(staging, account_id)

    @classmethod
    def _accounts(cls, binary: Path, staging: bool, account_id: str) -> list[str] | None:
        """The accounts the CAA records name, with this CA's registered first when it is absent.

        Args:
            binary: lego.
            staging: The staging CA's account is the one that is needed.
            account_id: lego's account name.

        Returns:
            list[str] | None: The accounts' URLs, or None (logged) when the needed one could not be
            registered or one of the two is there and cannot be used: the records without it would
            keep its next renewal out.
        """
        try:
            held = [cls.account_url(ca, account_id) for ca in (False, True)]
            registered = cls.register(binary, staging, account_id)
        except RemoteRecordError as error:
            LOG.error(f"❌ {error}. The CAA records were left as they are.")
            return None
        if registered is None:
            return None
        return [url for url in dict.fromkeys([registered, *held]) if url]

    @classmethod
    def obtain(cls, dns_name: str, staging: bool = False, account_id: str = ACCOUNT_ID) -> bool:
        """Gets the certificate, or renews it when it is due (lego's `run` is both).

        Args:
            dns_name: The name the certificate is for: the box's, or the relay's own.
            staging: Let's Encrypt's staging CA.
            account_id: lego's account, the only one the name's CAA record then allows.

        Returns:
            bool: True when a current certificate is in lego's folder afterwards.
        """
        if cls.token() is None:
            LOG.error(f"❌ No Cloudflare token in {CLOUDFLARE_TOKEN_FILE} (DNS edit on the zone).")
            return False
        binary = cls.lego()
        if binary is None:
            return False
        accounts = cls._accounts(binary, staging, account_id)
        if accounts is None or not cls.ensure_caa(dns_name, accounts):
            return False
        command = ["run", "--dns", "cloudflare", "--domains", dns_name]
        command += ["--renew-days", str(PUBLIC_RENEW_DAYS), "--no-random-sleep"]
        result = cls._run(cls.lego_argv(binary, command, staging, account_id), env=cls.lego_env())
        certificate = cls.files(dns_name, staging)[0]
        unchanged = False
        if result.returncode != 0 and any(
            refusal in f"{result.stderr}{result.stdout}" for refusal in ARI_NOT_OURS
        ):
            LOG.warning(
                "⚠️  The CA refused the renewal hint (another ACME account got the certificate in "
                "use): ordering once more without the hint."
            )
            # Forced: the CA's renewal information may have asked for this order with more than
            # `--renew-days` left, and without it lego would exit 0 and place none.
            command += ["--ari-disable", "--renew-force"]
            old = certificate.read_bytes() if certificate.is_file() else None
            argv = cls.lego_argv(binary, command, staging, account_id)
            result = cls._run(argv, env=cls.lego_env())
            unchanged = certificate.is_file() and certificate.read_bytes() == old
        if result.returncode != 0 or unchanged or not certificate.is_file():
            facts = cls.describe(certificate) if certificate.is_file() else None
            left = f" (the certificate in use has {facts['days']} days left)" if facts else ""
            LOG.error(f"❌ lego could not get the certificate{left}: {cls._tail(result)}")
            return False
        return True

    @classmethod
    def _tail(cls, result: subprocess.CompletedProcess) -> str:
        lines = (result.stderr or result.stdout or "").strip().splitlines()
        return " | ".join(line for line in lines[-3:] if SECRET_WORD not in line.lower())[:600]

    # -- CAA --------------------------------------------------------------------------------------

    @classmethod
    def caa_records(cls, account_urls: list[str]) -> list[dict[str, Any]]:
        """The CAA records the box's name carries.

        Args:
            account_urls: The ACME accounts allowed to issue.

        Returns:
            List[Dict[str, Any]]: Cloudflare's `data` for each record: Let's Encrypt only, DNS-01
            only, these accounts only, and no wildcard.
        """
        records = [
            {
                "flags": 0,
                "tag": "issue",
                "value": f"{CAA_ISSUER}; validationmethods=dns-01; accounturi={url}",
            }
            for url in sorted(set(account_urls))
        ]
        return [*records, {"flags": 0, "tag": "issuewild", "value": ";"}]

    @classmethod
    def zone_id(cls, dns_name: str) -> str | None:
        """The Cloudflare zone that holds a name.

        Args:
            dns_name: A DNS name.

        Returns:
            Optional[str]: The zone's id, or None.
        """
        labels = dns_name.strip(".").lower().split(".")
        for start in range(len(labels) - 1):
            name = ".".join(labels[start:])
            status, body = cls._cloudflare("GET", f"/zones?name={urllib.parse.quote(name)}")
            zones = body.get("result") if status == HTTP_OK else None
            if isinstance(zones, list) and zones:
                return str(zones[0].get("id")) if isinstance(zones[0], dict) else None
        return None

    @classmethod
    def ensure_caa(cls, dns_name: str, account_urls: list[str]) -> bool:
        """Makes the box's name carry exactly the CAA records of `caa_records`.

        A listing that is not known to be whole, or holds a record that cannot be read, ends it
        before any change.

        Args:
            dns_name: The box's public DNS name.
            account_urls: The ACME accounts allowed to issue.

        Returns:
            bool: True when the records are in place.
        """
        zone = cls.zone_id(dns_name)
        if zone is None:
            LOG.error(f"❌ Cloudflare holds no zone for {dns_name} that the token may read.")
            return False
        wanted = cls.caa_records(account_urls)
        query = urllib.parse.urlencode({"type": "CAA", "name": dns_name})
        status, body = cls._cloudflare("GET", f"/zones/{zone}/dns_records?{query}")
        existing = cls._whole_listing(body) if status == HTTP_OK else None
        if existing is None:
            LOG.error(
                f"❌ Cloudflare did not list all the CAA records of {dns_name} ({status}); "
                "nothing was changed."
            )
            return False
        for record in existing:
            fault = cls._caa_fault(record, dns_name)
            if fault is not None:
                LOG.error(
                    f"❌ Cloudflare lists a CAA record of {dns_name} that cannot be read ({fault}); "
                    "nothing was changed. Correct or delete it in Cloudflare by hand."
                )
                return False
        present = [cls._caa_key(record["data"]) for record in existing]
        if sorted(present) == sorted(map(cls._caa_key, wanted)):
            return True
        return cls._swap_caa(zone, dns_name, existing, wanted)

    @staticmethod
    def _whole_listing(body: dict[str, Any]) -> list[Any] | None:
        """The records of a listing that says it holds all of them, or None.

        Only a total that equals the records received shows that no page is missing: Cloudflare
        leaves the total out when it pages by cursor.
        """
        records, info = body.get("result"), body.get("result_info")
        if not isinstance(records, list) or not isinstance(info, dict):
            return None
        count = len(records)
        total = info.get("total_count")
        if type(total) is not int or total != count or body.get("success", True) is not True:
            return None
        agrees = (
            info.get("count", count) == count
            and info.get("page", 1) == 1
            and info.get("total_pages", 1) in (0, 1)
        )
        return records if agrees else None

    @classmethod
    def _caa_fault(cls, record: object, dns_name: str) -> str | None:
        """The field of a listed record that cannot be read, or None when all can."""
        if not isinstance(record, dict):
            return "the entry"
        if not isinstance(record.get("id"), str) or not record["id"]:
            return "id"
        if record.get("type", CAA_TYPE) != CAA_TYPE:
            return "type"
        name = dns_name.strip(".").lower()
        if str(record.get("name", name)).strip(".").lower() != name:
            return "name"
        return cls._caa_data_fault(record.get("data"))

    @staticmethod
    def _caa_data_fault(data: object) -> str | None:
        if not isinstance(data, dict):
            return "data"
        flags, tag, value = data.get("flags"), data.get("tag"), data.get("value")
        if type(flags) is not int or not 0 <= flags <= CAA_MAX_FLAGS:
            return "data.flags"
        if not isinstance(tag, str) or not (tag.isascii() and tag.isalnum()):
            return "data.tag"
        return None if isinstance(value, str) else "data.value"

    @staticmethod
    def _caa_key(data: dict[str, Any]) -> tuple[int, str, str]:
        return data["flags"], data["tag"], data["value"]

    @classmethod
    def _swap_caa(
        cls, zone: str, dns_name: str, existing: list[dict[str, Any]], wanted: list[dict[str, Any]]
    ) -> bool:
        """Adds the wanted CAA records that are missing, then deletes the ones not wanted.

        The new records go in before the old ones go, so the name is never left without one.

        Returns:
            bool: True when Cloudflare took every change.
        """
        present = [cls._caa_key(record["data"]) for record in existing]
        for data in wanted:
            if cls._caa_key(data) in present:
                continue
            status, body = cls._cloudflare(
                "POST",
                f"/zones/{zone}/dns_records",
                {"type": "CAA", "name": dns_name, "data": data, "ttl": 300},
            )
            if status != HTTP_OK:
                errors = [e.get("message") for e in body.get("errors") or [] if isinstance(e, dict)]
                LOG.error(f"❌ Cloudflare refused a CAA record for {dns_name} ({status}): {errors}")
                return False
        allowed = set(map(cls._caa_key, wanted))
        for record in existing:
            if cls._caa_key(record["data"]) in allowed:
                continue
            status = cls._delete_record(zone, record)
            if status != HTTP_OK:
                LOG.error(f"❌ Cloudflare kept an old CAA record of {dns_name} ({status}).")
                return False
        return True

    # -- the control plane ------------------------------------------------------------------------

    @classmethod
    def install(cls, dns_name: str) -> bool:
        """Copies lego's certificate into the control plane's folder and restarts it.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            bool: True when the control plane presents it on loopback afterwards.
        """
        certificate, key = cls.files(dns_name)
        return cls.serve(dns_name, certificate.read_text(), key.read_text())

    @classmethod
    def serve(cls, dns_name: str, certificate: str, key: str) -> bool:
        """Writes a certificate and key for the container, restarts it, and checks what it serves.

        Args:
            dns_name: The box's public DNS name.
            certificate: The certificate with its chain (PEM).
            key: Its key (PEM).

        Returns:
            bool: True when the control plane presents that certificate on loopback.
        """
        # Kept until the new certificate is seen on loopback, so `due` stays true after a restart that
        # failed or a stop on the way here (the native `public_cert::serve` keeps the same file).
        pending = RemoteSettings.write_private(RELOAD_PENDING, "pending\n")
        RemoteSettings.write_private("server/tls.crt", certificate)
        RemoteSettings.write_private("server/tls.key", key)
        if not RemoteControlPlane.running():
            pending.unlink()
            return True
        if not RemoteControlPlane.restart():
            return False
        expected = cls.fingerprint(certificate)
        deadline = time.monotonic() + RELOAD_WAIT_S
        while time.monotonic() < deadline:
            served = cls._served_der("127.0.0.1", CONTROL_PLANE_PORT, dns_name)
            if served is not None and cls.fingerprint(served) == expected:
                pending.unlink()
                return True
            time.sleep(RELOAD_POLL_S)
        LOG.error("❌ The control plane did not come back with the new certificate.")
        return False

    @classmethod
    def due(cls, dns_name: str) -> bool:
        """Whether lego's current certificate still has to be put in front of the control plane.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            bool: True when lego's certificate or key and the served one differ, or the running
            control plane does not present the certificate: an older version left no marker after a
            reload that failed, only files that match.
        """
        if RemoteSettings.path(RELOAD_PENDING).exists():
            return True
        (certificate, key), (served, served_key) = cls.files(dns_name), cls.served_files()
        expected = cls.fingerprint(certificate)
        if expected != cls.fingerprint(served):
            return True
        if key.is_file() and not cls._same_text(key, served_key):
            return True
        if not RemoteControlPlane.running():
            return False  # it reads the files when it starts
        presented = cls._served_der("127.0.0.1", CONTROL_PLANE_PORT, dns_name)
        return presented is None or cls.fingerprint(presented) != expected

    @staticmethod
    def _same_text(one: Path, other: Path) -> bool:
        """Whether two files hold the same, but for white space around it (a missing one does not)."""
        try:
            return one.read_bytes().strip() == other.read_bytes().strip()
        except OSError:
            return False

    # -- the renewal timer ------------------------------------------------------------------------

    @classmethod
    def timer_units(cls, days_left: str = "") -> dict[str, str]:
        """The renewal's user units: daily, run in the batch slice, with an alert on failure.

        Args:
            days_left: What the alert's notice says about the certificates in use, if known.

        Returns:
            Dict[str, str]: Unit file name → text.
        """
        said = f" ({days_left})" if days_left else ""
        header = "# Written by `ragon-admin remote certificate issue` (REMOTE_ACCESS §15).\n"
        service = (
            header
            + "[Unit]\nDescription=Ragon remote access: renew the public certificates (control plane and relay)\n"
            + "Wants=network-online.target\nAfter=network-online.target\n"
            + f"OnFailure={CERTIFICATE_ALERT_UNIT}\n\n"
            + "[Service]\n"
            + UnitLogDirectives.block("remote")
            + "Type=oneshot\nSlice=ragon-batch.slice\nNice=10\n"
            + "ExecStart=%h/.local/bin/ragon-admin remote certificate renew\n"
        )
        # A failed renewal tells the owner the day it fails (the same Telegram path as the acceptance
        # run), long before a certificate expires.
        alert = (
            header
            + "[Unit]\nDescription=Ragon remote access: tell the owner a certificate renewal failed\n\n"
            + "[Service]\n"
            + UnitLogDirectives.block("remote")
            + "Type=oneshot\nSlice=ragon-batch.slice\nNice=10\n"
            + "ExecStart=%h/.local/bin/owner-notify 'Remote access: the public certificate renewal "
            + f"failed{said}. See: journalctl --user -u ragon-remote-certificate.service; "
            + "ragon-admin remote status shows the days left.'\n"
        )
        timer = (
            header
            + "[Unit]\nDescription=Ragon remote access: renew the public certificates daily\n\n"
            + "[Timer]\nOnCalendar=*-*-* 04:17:00 UTC\nRandomizedDelaySec=45min\nPersistent=true\n\n"
            + "[Install]\nWantedBy=timers.target\n"
        )
        return {
            CERTIFICATE_SERVICE_UNIT: service,
            CERTIFICATE_ALERT_UNIT: alert,
            CERTIFICATE_TIMER_UNIT: timer,
        }

    @classmethod
    def refresh_alert(cls, names: dict[str, str]) -> None:
        """Puts the days left into the notice that `OnFailure=` sends, before a renewal runs.

        Only an alert unit that `issue` already installed is rewritten. A failure here is said in one
        line and nothing else: the renewal matters more than the number in its notice.

        Args:
            names: What the notice calls each certificate → the name it is for.
        """
        path = RemoteControlPlane.unit_dir() / CERTIFICATE_ALERT_UNIT
        stale = "⚠️  The failure notice could not be updated with the days left"
        try:
            if not path.is_file():
                return
            days = []
            for label, name in names.items():
                certificate = cls.files(name)[0]
                facts = cls.describe(certificate) if certificate.is_file() else None
                if facts:
                    days.append(f"{label} certificate: {facts['days']} days left")
            text = cls.timer_units("; ".join(days))[CERTIFICATE_ALERT_UNIT]
            if text == path.read_text():
                return
            path.write_text(text)
        except (OSError, ValueError) as error:
            LOG.warning(f"{stale}: {error}")
            return
        reload = cls._run(["systemctl", "--user", "daemon-reload"], timeout=60)
        if reload.returncode != 0:
            LOG.warning(f"{stale}: daemon-reload: {cls._tail(reload)}")

    @classmethod
    def install_timer(cls) -> bool:
        """Writes the renewal units and enables the timer.

        Returns:
            bool: True when systemd took them.
        """
        folder = RemoteControlPlane.unit_dir()
        folder.mkdir(parents=True, exist_ok=True)
        for name, text in cls.timer_units().items():
            (folder / name).write_text(text)
        steps = [
            ["systemctl", "--user", "daemon-reload"],
            ["systemctl", "--user", "enable", "--now", CERTIFICATE_TIMER_UNIT],
        ]
        return all(cls._run(step, timeout=60).returncode == 0 for step in steps)

    @classmethod
    def remove_timer(cls) -> None:
        """Disables the renewal timer and deletes its units."""
        cls._run(["systemctl", "--user", "disable", "--now", CERTIFICATE_TIMER_UNIT], timeout=60)
        for name in cls.timer_units():
            (RemoteControlPlane.unit_dir() / name).unlink(missing_ok=True)
        cls._run(["systemctl", "--user", "daemon-reload"], timeout=60)

    @classmethod
    def timer_state(cls) -> str:
        """The renewal timer's state.

        Returns:
            str: `systemctl --user is-active`'s word (`active`, `inactive`…).
        """
        result = cls._run(["systemctl", "--user", "is-active", CERTIFICATE_TIMER_UNIT], timeout=30)
        return result.stdout.strip() or "unknown"
