"""The primary's accounts service on 127.0.0.1:18100 (specs/DREAMFERENCE_AUTH.md §5, §9).

A small HTTP/1.0 server around `AccountsOauth`, run with
`python -m dreamference.accounts.accounts_service`. It binds loopback only; the gate on port 8000
forwards the auth routes to it. Account operations run one at a time, which bounds the memory
argon2 takes. Other requests run while a company callback waits on its provider.
A log line names the method, the path without its query and the status, never a body or a header.
"""

import argparse
import contextlib
import functools
import json
import shutil
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Event, Thread
from typing import Any, Final

from dreamference import toml_reader
from dreamference.accounts.accounts_enterprise_flow import CALLBACK_PATH
from dreamference.accounts.accounts_enterprise_recheck_runner import AccountsEnterpriseRecheckRunner
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_jwt import KEY_FILE, AccountsJwt
from dreamference.accounts.accounts_key_set import AccountsKeySet
from dreamference.accounts.accounts_oauth import GET, POST, AccountsOauth
from dreamference.accounts.accounts_parallel_server import AccountsParallelServer
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.lifecycle import AccountLifecycle
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.dreamference_config import DreamferenceConfig
from dreamference.config.port_claim import PortClaim
from dreamference.config.ports import ACCOUNTS_PORT, DEFAULT_MODEL_PORT
from dreamference.node.node_identity import NodeIdentity
from dreamference.numeric_serial_http_server import NumericSerialHTTPServer

LISTEN_HOST: Final[str] = "127.0.0.1"
MAX_BODY: Final[int] = 64 * 1024
REQUEST_TIMEOUT_S: Final[float] = 10.0
METHOD_HEAD: Final[str] = "HEAD"
CHUNKED: Final[str] = "chunked"
# The node's air-gap level, for the gate, whose container cannot read it. The gate forwards a fixed
# list of paths and this is none of them, so only a program on the node itself can ask.
LEVEL_PATH: Final[str] = "/internal/airgap-level"
CONTENT_TYPE_LOWER: Final[str] = "content-type"
# The user unit `server start` keeps running (specs/DREAMFERENCE_AUTH.md §9): nothing else starts
# the service, and a gate whose info says `accounts` must have it behind its sign-in routes.
UNIT: Final[str] = "ragon-accounts.service"
SYSTEMCTL_TIMEOUT_S: Final[float] = 30.0
# What systemd calls a unit without a process; a unit on its way down or up still has requests.
ENDED: Final[frozenset[str]] = frozenset({"inactive", "failed"})
SWITCHED_OFF: Final[str] = "disabled"
CGROUP: Final[Path] = Path("/proc/self/cgroup")
# Longer than the two seconds Windows takes to say that nobody listens.
ANSWER_TIMEOUT_S: Final[float] = 5.0
# A secondary whose primary is not advertised looks again after this long, then twice as long each
# time, at most this long (tracker #1555: exiting instead made systemd restart it without end).
PRIMARY_FIRST_PAUSE_S: Final[float] = 5.0
PRIMARY_LONGEST_PAUSE_S: Final[float] = 300.0


WRITER_CHECK_SECONDS = 30.0


class AccountsService:
    """Serves `AccountsOauth` over HTTP on loopback."""

    @classmethod
    def issuer(cls, primary_name: str) -> str:
        """The primary's issuer URL, `https://<primary>.local:8000`."""
        return f"https://{primary_name}.local:{DEFAULT_MODEL_PORT}"

    @classmethod
    def shared_throttle_enabled(cls, path: Path | None = None) -> bool:
        """Reads the default-off password throttle switch from the primary operator's config."""
        try:
            settings = toml_reader.loads(
                (path or ConfigPathResolver.user_path()).read_text(encoding="utf-8-sig")
            )
        except (OSError, UnicodeError, toml_reader.TOMLDecodeError):
            return False
        accounts = settings.get("accounts")
        return isinstance(accounts, dict) and accounts.get("shared_throttle") is True

    @classmethod
    def build(cls, store: AccountsStore, key_path: Path | None = None) -> AccountsOauth:
        """Builds the handler for a store, its key beside the store unless named.

        Args:
            store: The account store.
            key_path: The signing key; defaults to `signing-key.pem` beside the store.

        Returns:
            AccountsOauth: The handler.
        """
        signer = AccountsJwt(
            key_path or store.path.parent / KEY_FILE,
            cls.issuer(store.primary_name),
            NodeIdentity.read() or "",
            store.primary_name,
        )
        from dreamference.accounts.accounts_key_admin import AccountsKeyAdmin

        AccountsKeySet.ensure_envelope(signer.key_path)  # before any rollover can change the key
        signer.keyset.journal = store.audit_sink
        signer.keyset.members = AccountsKeyAdmin.paired_members
        service = AccountsOauth(
            store,
            signer,
            log=cls.log,
            on_first=lambda: cls.first_account(store),
            shared_throttle=cls.shared_throttle_enabled(),
        )
        # An approval that a stop cut off from its audit line still gets it.
        service.pairing.record_approvals()
        return service

    @classmethod
    def first_account(cls, store: AccountsStore) -> None:
        """After the node's first account, this node becomes the primary.

        As `node migrate` makes it: `auth=primary` advertised and its service account registered,
        so phones and the other nodes find it (specs/DREAMFERENCE_AUTH.md §8.6). A machine that
        accepts only its primary stays its node: as a primary it would open to everybody again.
        """
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.node.node_primary_only import NodePrimaryOnly

        if NodePrimaryOnly.on():
            cls.log("first account made: this machine stays a node of its primary")
            return
        AccountsMigrate.migrate(store, NodeIdentity.read() or "", [])
        cls.log("first account made: this node is the primary")

    @classmethod
    def provision_service_key(cls, store: AccountsStore) -> None:
        """At start on a primary: the service account and key file a pre-0.9.9.1 node lacks."""
        from dreamference.node.service_key import ServiceKey

        try:
            if ServiceKey.provision(store, NodeIdentity.read() or ""):
                cls.log(f"service key written to {ServiceKey.path()}")
        except (AccountsError, OSError) as error:
            cls.log(f"no service key: {error}")

    @classmethod
    def undo_cut_off_update(cls) -> None:
        """At start on any node: an Admin update a restart cut off is undone (ADMIN_UI RQ-30.2)."""
        from dreamference.admin.update_power_actions import AdminUpdatePowerActions

        try:
            done = AdminUpdatePowerActions.undo_cut_off_update()
        except Exception as error:  # noqa: BLE001 - sign-in starts whatever an update left
            done = f"a cut-off update could not be undone: {error}"
        if done:
            cls.log(done)

    # ----- the user unit -----------------------------------------------------------------

    @classmethod
    def unit_dir(cls) -> Path:
        """The user's systemd units, `~/.config/systemd/user`."""
        return Path("~/.config/systemd/user").expanduser()

    @classmethod
    def unit_text(cls) -> str:
        """The unit: this interpreter runs the service; a secondary's forwards to its primary."""
        from dreamference.config.unit_log_directives import UnitLogDirectives
        from dreamference.node.node_settings import NodeSettings

        command = f"{sys.executable} -m dreamference.accounts.accounts_service"
        if NodeSettings.pinned_primary():
            command += " --secondary"
        return (
            "[Unit]\n"
            "Description=Ragon accounts service (sign-in behind the model gate)\n"
            "After=network-online.target\n\n"
            "[Service]\n" + UnitLogDirectives.block("gate") + f"ExecStart={command}\n"
            "Restart=on-failure\n"
            "RestartSec=10\n"
            "MemoryMax=256M\n\n"
            "[Install]\n"
            "WantedBy=default.target\n"
        )

    @classmethod
    def systemctl(cls, *args: str) -> int:
        """Runs `systemctl --user`; its exit status, 1 when it could not run."""
        try:
            done = subprocess.run(
                ["systemctl", "--user", *args],
                capture_output=True,
                text=True,
                timeout=SYSTEMCTL_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return 1
        return done.returncode

    @classmethod
    def ensure_running(cls) -> bool:
        """Writes the unit, enables it and (re)starts it, as `server start` replaces the gate.

        Restarted on every call: the unit names only the interpreter, so after `ragon update` its
        text is unchanged while the package it runs is new.

        Called by `server start` on a node with accounts on. A machine without systemd (a Mac node)
        gets a line naming the command that runs the service by hand.

        Returns:
            bool: True when systemd accepted the start.
        """
        if shutil.which("systemctl") is None:
            print(  # noqa: T201 - console output of server start
                "⚠️  No systemd here: run `python -m dreamference.accounts.accounts_service` "
                "for sign-in to work."
            )
            return False
        folder = cls.unit_dir()
        folder.mkdir(parents=True, exist_ok=True)
        unit = folder / UNIT
        text = cls.unit_text()
        changed = not unit.is_file() or unit.read_text() != text
        if changed:
            unit.write_text(text)
            cls.systemctl("daemon-reload")
        started = cls.systemctl("enable", UNIT) == 0 and cls.systemctl("restart", UNIT) == 0
        if not started:
            print(f"⚠️  The accounts service did not start: systemctl --user status {UNIT}")  # noqa: T201
        return started

    @classmethod
    def follow_role(cls) -> bool:
        """After `node primary` changed the role: the unit rewritten, a running service restarted.

        `server start` writes the unit with the role of that moment, so a node pinned after it
        kept answering sign-ins from its own empty store (the w48s test pair, 11-24). A node
        whose `server start` never wrote the unit is left alone (the next start writes it), and
        a stopped service stays stopped (`try-restart`), as `server stop` left it.

        Returns:
            bool: True when systemd took the `try-restart` (a stopped service stays stopped).
        """
        unit = cls.unit_dir() / UNIT
        if shutil.which("systemctl") is None or not unit.is_file():
            return False
        text = cls.unit_text()
        if unit.read_text() != text:
            unit.write_text(text)
            cls.systemctl("daemon-reload")
        return cls.systemctl("try-restart", UNIT) == 0

    @classmethod
    def pause(cls, note: Path) -> bool:
        """Stops a running service for as long as its files are moved; `resume` starts it again.

        Args:
            note: The file that says so, made before the stop: it outlives a killed command.

        Returns:
            bool: Whether it ran.

        Raises:
            OSError: When it runs and did not stop: its files must stay where they are.
        """
        if shutil.which("systemctl") is None or not (cls.unit_dir() / UNIT).is_file():
            return False
        if cls.systemctl("is-active", "--quiet", UNIT) != 0:
            return False
        note.touch()
        if cls.systemctl("stop", UNIT) != 0:
            note.unlink()
            raise OSError(f"the accounts service did not stop: systemctl --user stop {UNIT}")
        return True

    @classmethod
    def resume(cls) -> bool:
        """Starts the service that `pause` stopped, in the role this node has now."""
        started = cls.systemctl("start", UNIT) == 0
        if not started:
            print(f"⚠️  The accounts service did not start: systemctl --user status {UNIT}")  # noqa: T201
        return started

    @classmethod
    def end_older(cls, note: Path) -> None:
        """Ends the service of an older release, with every request in it, before its store changes.

        The caller holds the lock of the store's change and has seen that it is not made yet, so
        what runs is older: this release's service makes the change before it answers anybody.

        Args:
            note: The file that says it is stopped, made before the stop: it outlives a killed
                command, and `start_again` goes by it.

        Raises:
            AccountsError: When it did not end; the store must stay as it is.
            OSError: When the note cannot be written; nothing was stopped.
        """
        if cls._has_unit() and not cls._in_unit():
            state = cls._asked("show", "--property=ActiveState", "--value", UNIT)
            if state and state not in ENDED:
                note.touch()
                if cls.systemctl("stop", UNIT) != 0:
                    raise AccountsError(
                        "The accounts service of the older release did not stop, so the accounts"
                        f" stay as they are. Run `systemctl --user stop {UNIT}`, then try again."
                    )
        # One that was run by hand, or that systemd does not tell of.
        if cls._answers():
            raise AccountsError(
                f"An accounts service of an older release still answers on port {ACCOUNTS_PORT},"
                " so the accounts stay as they are. End that program, then try again."
            )

    @classmethod
    def start_again(cls, note: Path) -> None:
        """Starts the service that `end_older` stopped, unless `server stop` switched it off since.

        A failed start keeps the note, so the next open of the store tries again.
        """
        if not note.exists():  # it did not run, or not under systemd
            return
        if (
            cls._has_unit()
            and not cls._in_unit()
            and cls._asked("is-enabled", UNIT) != SWITCHED_OFF
            and cls.systemctl("start", UNIT) != 0
        ):
            cls.log(f"The accounts service did not start: systemctl --user status {UNIT}")
            return
        with contextlib.suppress(OSError):
            note.unlink()

    @classmethod
    def _has_unit(cls) -> bool:
        """Whether systemd runs the service on this machine."""
        return shutil.which("systemctl") is not None and (cls.unit_dir() / UNIT).is_file()

    @staticmethod
    def _in_unit() -> bool:
        """Whether this process is the unit's own, or a child of it: it must not end itself."""
        try:
            return UNIT in CGROUP.read_text()
        except OSError:
            return False

    @staticmethod
    def _asked(*args: str) -> str:
        """What `systemctl --user` prints, whatever its exit status; empty when it could not run."""
        try:
            done = subprocess.run(
                ["systemctl", "--user", *args],
                capture_output=True,
                text=True,
                timeout=SYSTEMCTL_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return ""
        return done.stdout.strip()

    @staticmethod
    def _answers() -> bool:
        """Whether a program listens on the service's port; only a refusal says that none does."""
        try:
            socket.create_connection((LISTEN_HOST, ACCOUNTS_PORT), ANSWER_TIMEOUT_S).close()
        except ConnectionRefusedError:
            return False
        except OSError:
            pass
        return True

    @classmethod
    def stop(cls) -> bool:
        """Stops and disables the unit, as `server stop` stops the gate it answers behind.

        Disabled too: a stopped gate's container stays stopped at boot, so the service does.

        Returns:
            bool: True when there was no unit or systemd accepted the stop.
        """
        if shutil.which("systemctl") is None or not (cls.unit_dir() / UNIT).is_file():
            return True
        return cls.systemctl("disable", "--now", UNIT) == 0

    @classmethod
    def build_secondary(
        cls, primary_url: str | None = None, ca_file: Path | None = None
    ) -> AccountsSecondary:
        """Builds the secondary's handler for the pinned primary (§7).

        Args:
            primary_url: The primary's gate; found from its advertisement when None, waiting for
                as long as it takes to appear.
            ca_file: The primary's pinned CA; `~/.ragon/nodes/<id>/ca.pem` when it exists.

        Returns:
            AccountsSecondary: The handler.

        Raises:
            SystemExit: No primary is pinned and no URL is given.
        """
        from dreamference.node.node_settings import NodeSettings

        node_id = NodeSettings.pinned_primary()
        rediscover = None
        if primary_url is None:
            if node_id is None:
                raise SystemExit("No primary is pinned: run `ragon-admin node primary <node id>`.")
            primary_url = cls.await_primary(node_id)
            rediscover = functools.partial(AccountsSecondary.find_primary, node_id)
        if ca_file is None and node_id:
            pinned = AccountsSecondary.ca_path(node_id)
            ca_file = pinned if pinned.is_file() else None
        if ca_file is None:
            cls.log(
                f"no CA pinned for the primary {node_id}: run `ragon-admin node primary {node_id}`"
                " again while it is up"
            )
        # Without a pinned CA nothing would hold a new address to the node it claims to be.
        return AccountsSecondary(
            primary_url, ca_file, node_id=node_id, rediscover=rediscover if ca_file else None
        )

    @classmethod
    def await_primary(cls, node_id: str) -> str:
        """The pinned primary's gate URL, looked for until it is advertised, with growing pauses."""
        pause = PRIMARY_FIRST_PAUSE_S
        said = False
        while (url := AccountsSecondary.find_primary(node_id)) is None:
            if not said:  # one line for the whole outage, however long it lasts
                cls.log(
                    f"The primary {node_id} is not advertised on this network: looking again"
                    f" until it is, at least every {PRIMARY_LONGEST_PAUSE_S / 60:.0f} minutes"
                )
                said = True
            time.sleep(pause)
            pause = min(pause * 2, PRIMARY_LONGEST_PAUSE_S)
        return url

    @staticmethod
    def log(line: str) -> None:
        """Writes one operational line to stderr (the journal under systemd)."""
        sys.stderr.write(line + "\n")
        sys.stderr.flush()

    @classmethod
    def handler_class(
        cls, oauth: "AccountsOauth | AccountsSecondary"
    ) -> type[BaseHTTPRequestHandler]:
        """A request handler class bound to `oauth`."""

        class Handler(BaseHTTPRequestHandler):
            server_version = "ragon-accounts"
            sys_version = ""
            timeout = REQUEST_TIMEOUT_S

            def log_message(self, format: str, *args: object) -> None:  # noqa: A002
                """Silences the default log, which would print the query."""

            def dispatch(self) -> None:
                route = urllib.parse.urlsplit(self.path).path
                status, headers, body = cls.answer(oauth, self)
                if isinstance(body, bytes):
                    data = body
                    content_type = headers.get("Content-Type", "application/octet-stream")
                else:
                    data = json.dumps(body).encode("utf-8")
                    content_type = headers.get("Content-Type", "application/json")
                self.send_response_only(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("Connection", "close")
                for name, value in headers.items():
                    if name.lower() != CONTENT_TYPE_LOWER:
                        self.send_header(name, value)
                self.end_headers()
                if self.command != METHOD_HEAD:
                    self.wfile.write(data)
                cls.log(f"{self.command} {route} {status}")

            do_GET = do_POST = do_DELETE = do_PUT = do_PATCH = do_HEAD = dispatch  # noqa: N815

        return Handler

    @classmethod
    def answer(
        cls, oauth: "AccountsOauth | AccountsSecondary", request: BaseHTTPRequestHandler
    ) -> tuple[int, dict[str, str], dict[str, Any]]:
        """Reads the body (bounded) and asks the handler; a failure is a fixed-text 500."""
        headers = {name.lower(): value for name, value in request.headers.items()}
        if CHUNKED in headers.get("transfer-encoding", "").lower():
            return AccountsOauth.api_error(411, "length_required", "Send a Content-Length.")
        try:
            length = int(headers.get("content-length", "0") or 0)
        except ValueError:
            return AccountsOauth.api_error(400, "invalid_request", "Bad Content-Length.")
        if length < 0 or length > MAX_BODY:
            return AccountsOauth.api_error(413, "body_too_large", "The body is too large.")
        body = request.rfile.read(length) if length else b""
        try:
            return cls._routed(oauth, request, headers, body)
        except Exception as error:  # noqa: BLE001 - one answer for anything unexpected
            cls.log(f"internal error: {type(error).__name__}")
            return AccountsOauth.api_error(500, "server_error", "The accounts service failed.")

    @classmethod
    def _routed(
        cls,
        oauth: "AccountsOauth | AccountsSecondary",
        request: BaseHTTPRequestHandler,
        headers: dict[str, str],
        body: bytes,
    ) -> tuple[int, dict[str, str], dict[str, Any]]:
        """The answer of the node itself for its air-gap level, else of the handler."""
        if urllib.parse.urlsplit(request.path).path == LEVEL_PATH:
            # Before the handler: a secondary answers for itself, never with its primary's level.
            if request.command != GET:
                return AccountsOauth.api_error(405, "method_not_allowed", "Method not allowed.")
            return 200, {}, {"level": DreamferenceConfig.resolve_airgapped_level()}
        if isinstance(request.server, AccountsParallelServer):
            return cls._parallel_answer(oauth, request, headers, body, request.server)
        return oauth.handle(request.command, request.path, headers, body)

    @staticmethod
    def _parallel_answer(
        oauth: "AccountsOauth | AccountsSecondary",
        request: BaseHTTPRequestHandler,
        headers: dict[str, str],
        body: bytes,
        server: AccountsParallelServer,
    ) -> tuple[int, dict[str, str], dict[str, Any]]:
        route = urllib.parse.urlsplit(request.path).path.rstrip("/")
        with server.account_request(
            callback=request.command == POST and route == CALLBACK_PATH
        ) as admitted:
            if server.writer_refusal:
                return AccountsOauth.api_error(503, "primary_replaced", server.writer_refusal)
            if not admitted:
                return AccountsOauth.api_error(
                    503, "provider_busy", "Company sign-in is busy. Start again shortly."
                )
            return oauth.handle(request.command, request.path, headers, body)

    @classmethod
    def server(
        cls, oauth: "AccountsOauth | AccountsSecondary", port: int = ACCOUNTS_PORT
    ) -> HTTPServer:
        """An HTTP server on 127.0.0.1:`port`, not yet serving (port 0 picks one)."""
        handler = cls.handler_class(oauth)
        with PortClaim.named(port):
            if isinstance(oauth, AccountsOauth):
                return AccountsParallelServer((LISTEN_HOST, port), handler)
            return NumericSerialHTTPServer((LISTEN_HOST, port), handler)

    @classmethod
    def _sweep_removed(cls, life: AccountLifecycle) -> None:
        try:
            life.sweep()
        except (AccountsError, OSError, ValueError, sqlite3.Error) as error:
            cls.log(f"account erasure will retry: {type(error).__name__}")

    @classmethod
    def _maintain_primary(cls, oauth: AccountsOauth, life: AccountLifecycle) -> None:
        cls._sweep_removed(life)
        oauth.sample_usage()

    @classmethod
    def main(cls, argv: list[str] | None = None) -> int:
        """Runs the service until interrupted.

        Args:
            argv: The arguments; defaults to the command line.

        Returns:
            int: The exit status; 1 when its accounts are not in their place (systemd tries again).
        """
        parser = argparse.ArgumentParser(prog="dreamference.accounts.accounts_service")
        parser.add_argument("--port", type=int, default=ACCOUNTS_PORT, help="The port to listen on")
        parser.add_argument("--store", type=Path, default=None, help="the accounts.db file")
        parser.add_argument("--primary-name", default=None, help="The name of the primary node")
        parser.add_argument(
            "--secondary", action="store_true", help="forward to the pinned primary"
        )
        parser.add_argument("--primary-url", default=None, help="the pinned primary's gate")
        args = parser.parse_args(argv)
        from dreamference.accounts.primary_writer import PrimaryWriter
        from dreamference.node.cluster_archive import ClusterArchive
        from dreamference.node.cluster_archive_error import ClusterArchiveError
        from dreamference.node.node_settings import NodeSettings

        local_store = PrimaryWriter.local_store(args.store)
        if local_store:
            try:
                ClusterArchive.before_service()
            except (ClusterArchiveError, OSError) as error:
                cls.log(f"the accounts service does not start: {error}")
                return 1
            cls.undo_cut_off_update()
        # The pin decides, not only the flag: a unit written before `node primary` must not
        # answer sign-ins from a local store a secondary never keeps (§7).
        if args.secondary or (local_store and NodeSettings.pinned_primary()):
            return cls.serve(cls.build_secondary(args.primary_url), args.port)
        try:
            if local_store:
                PrimaryWriter.check(cls.log, startup=True)
            store = AccountsStore(args.store, primary_name=args.primary_name)
            oauth = cls.build(store)
            if args.store is None and NodeSettings.auth_primary():
                cls.provision_service_key(store)
            return cls.serve(oauth, args.port)
        except (AccountsError, OSError, UnicodeError, sqlite3.Error) as error:
            cls.log(f"the accounts service stopped: {error}")
            return 1

    @classmethod
    def _watch_role(cls, stop: Event, httpd: HTTPServer) -> None:
        from dreamference.accounts.primary_writer import PrimaryWriter

        while not stop.wait(WRITER_CHECK_SECONDS):
            try:
                PrimaryWriter.check(cls.log)
            except (AccountsError, OSError, sqlite3.Error) as error:
                if isinstance(httpd, AccountsParallelServer):
                    httpd.writer_refusal = str(error)
                cls.log(f"the accounts service stopped: {error}")
                httpd.shutdown()
                return

    @classmethod
    def serve(cls, oauth: AccountsOauth | AccountsSecondary, port: int) -> int:
        """Run the HTTP listener and its background services until stopped."""
        httpd = cls.server(oauth, port)
        stop_feedback = Event()
        try:
            if isinstance(oauth, AccountsOauth):
                AccountsEnterpriseRecheckRunner(oauth.store, cls.log).start()
                oauth.control_watch.start_sweeper(cls.log)
                life = AccountLifecycle(oauth.store)
                if isinstance(httpd, AccountsParallelServer):
                    httpd.maintenance = lambda: cls._maintain_primary(oauth, life)
                else:
                    cls._maintain_primary(oauth, life)
                Thread(
                    target=oauth.remote_policy.feedback.sweep_until_stopped,
                    args=(stop_feedback, cls.log),
                    name="feedback-retention",
                    daemon=True,
                ).start()
                from dreamference.accounts.primary_writer import PrimaryWriter

                if PrimaryWriter.local_store(oauth.store.path):
                    Thread(
                        target=cls._watch_role,
                        args=(stop_feedback, httpd),
                        name="accounts-primary-check",
                        daemon=True,
                    ).start()
            cls.log(f"accounts service on {LISTEN_HOST}:{httpd.server_address[1]}")
            if isinstance(httpd, AccountsParallelServer):
                # Last, when this thread has no more use for the store; a slow wipe delays nobody.
                httpd.start_maintenance()
            with contextlib.suppress(KeyboardInterrupt):
                httpd.serve_forever()
        finally:
            stop_feedback.set()
            httpd.server_close()
        # A closed writer is a failure: systemd starts the service again, which follows a new role.
        return 1 if isinstance(httpd, AccountsParallelServer) and httpd.writer_refusal else 0


if __name__ == "__main__":
    sys.exit(AccountsService.main())
