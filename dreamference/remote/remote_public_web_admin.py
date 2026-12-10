"""`ragon-admin web public enable|status|renew` (PUBLIC_WEB PW-26, PW-24, PW-53; row PW3 wiring).

- `enable [--staging] --name N` records the setting `ragon web serve` reads, starts the route and
  restarts the web server so its challenge responder answers, and only then gets the certificate (from the
  staging service under `--staging`, PW-26; HTTP-01 needs the route and the responder), then installs the
  renewal timer: a failed or refused enable turns the setting, the route and the sessions off again.
  It refuses at `/airgapped on` (PW-55) because
  the ACME exchange is refused there (PW-27).
- `status` prints the certificate lines, "expired" first (PW-24), then the setting and the timer.
- `renew` is what the timer runs: renews when due, and sends the notice once at expiry and once a day
  after until a valid certificate is in use. It exits 1 when a renewal fails (the alert unit then runs)
  or the notice could not be stored.

Row PW9 adds the switch around them: `enable` first refuses at `/airgapped on`, without the box half
(`setup`, PW-11) and with no account that can sign in (PW-53), then shows the first-enable notice and
needs its typed confirmation (PW-54), and only then asks the authority for a certificate, records the
setting and starts the route's tunnel unit. `disable [--forget]` records the page as off first, stops
and removes the tunnel unit, asks the node to end every internet session and, with `--forget`, deletes
the certificate and key. `close_if_airgapped` is what `/airgapped on` means for the page (PW-55):
it is run by every command here and by the renewal timer, and the node's web server does the same
within seconds on its own side. The name service and the sign-in page are rows PW4 and PW6: until the
last is wired the listener answers 401 to every path (`ragon-rs/web/src/public_wiring.rs`).
"""

import os
import shutil
import socket
import ssl
import subprocess
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_gates import PublicWebGates
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_store import PublicWebStore, valid_name
from dreamference.remote.remote_public_web_timer import PublicWebTimer
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel

EXIT_OK: Final[int] = 0
EXIT_FAILED: Final[int] = 1
EXIT_USAGE: Final[int] = 2
OUTCOME_FAILED: Final[str] = "failed"
AIRGAP_OFF: Final[str] = "off"
AIRGAP_SENTENCE: Final[str] = (
    "/airgapped is on: the public page is a network entrance and stays closed. "
    "Turn it off with /airgapped off, then run `ragon-admin web public enable` again."
)
PAGE_NOT_YET: Final[str] = (
    "The sign-in page is not served yet: until it is, the public address answers 401 to every request."
)


RESTART_TIMEOUT_S: Final[int] = 60
WEB_UNIT: Final[str] = "ragon-web.service"
WEB_LAUNCHD_LABEL: Final[str] = "ai.dreamference.ragon-web"
CHALLENGE_PORT: Final[int] = 3480  # loopback port-80 responder (public_wiring.rs HTTP_PORT)
TLS_PORT: Final[int] = 3443  # loopback public TLS listener (public_wiring.rs TLS_PORT)
READY_TRIES: Final[int] = 20
READY_PAUSE_S: Final[float] = 0.5


def _run_quiet(command: list[str]) -> bool:
    """Runs a command with no output kept; False on a non-zero exit, a timeout or a missing program."""
    try:
        done = subprocess.run(command, capture_output=True, timeout=RESTART_TIMEOUT_S, check=False)
    except (OSError, subprocess.SubprocessError):
        return False
    return done.returncode == 0


def restart_web_server(home: Path | None = None) -> bool:
    """Restarts the node's web server with the arguments its service already has.

    A bare `ragon web start` would rewrite the service definition with the defaults (loopback, default
    port) and so drop a LAN listener or a custom port; so an installed service is restarted as it is. Only
    when no service definition exists yet is there nothing to keep, and `ragon web start` makes one.
    """
    home = home or Path.home()
    unit = home / ".config" / "systemd" / "user" / WEB_UNIT
    plist = home / "Library" / "LaunchAgents" / f"{WEB_LAUNCHD_LABEL}.plist"
    if unit.is_file():
        return _run_quiet(["systemctl", "--user", "restart", WEB_UNIT])
    if plist.is_file():
        return _run_quiet(
            ["launchctl", "kickstart", "-k", f"gui/{os.getuid()}/{WEB_LAUNCHD_LABEL}"]
        )
    ragon = shutil.which("ragon")
    return ragon is not None and _run_quiet([ragon, "web", "start"])


def loopback_listening(port: int) -> bool:
    """True when something accepts connections on loopback `port` within a few seconds."""
    for _ in range(READY_TRIES):
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1.0):
                return True
        except OSError:
            time.sleep(READY_PAUSE_S)
    return False


def leaf_der(serving_pem: bytes) -> bytes | None:
    """The first certificate of a serving.pem (the key comes first), DER; None when there is none."""
    text = serving_pem.decode("ascii", errors="replace")
    begin, end = "-----BEGIN CERTIFICATE-----", "-----END CERTIFICATE-----"
    start = text.find(begin)
    stop = text.find(end, start)
    if start < 0 or stop < 0:
        return None
    try:
        return ssl.PEM_cert_to_DER_cert(text[start : stop + len(end)] + "\n")
    except ValueError:
        return None


PROXY_SIGNATURE: Final[bytes] = b"\r\n\r\n\x00\r\nQUIT\n"
ROUTE_TLV: Final[int] = 0xE0
SECRET_FILE: Final[str] = "route-secret"


def default_secret_path() -> Path:
    """Where the web server reads the route secret (`ragon-rs/web/src/public.rs` PUBLIC_DIR/SECRET_FILE)."""
    return Path.home() / ".config" / "dreamference" / "web-public" / SECRET_FILE


def read_route_secret(path: Path | None = None) -> bytes | None:
    """The route secret the listener requires: bytes, None when it has no secret file; ValueError when unusable.

    Mirrors the listener: a missing file means no secret is required; a present file that is a symlink,
    unreadable or empty (after trimming) means the listener itself refuses to start, so readiness is no.
    """
    path = path or default_secret_path()
    try:
        if not path.is_symlink() and not path.exists():
            return None
        if path.is_symlink() or not path.is_file():
            raise ValueError("the route secret is not a plain file")
        secret = path.read_bytes().strip()
    except OSError as error:
        raise ValueError("the route secret cannot be read") from error
    if not secret:
        raise ValueError("the route secret is empty")
    return secret


def proxy_header(secret: bytes | None) -> bytes:
    """A PROXY protocol v2 header (TCP over IPv4), with the route secret as the route TLV when given."""
    body = (
        bytes([192, 0, 2, 1, 127, 0, 0, 1]) + (40000).to_bytes(2, "big") + (3443).to_bytes(2, "big")
    )
    if secret is not None:
        body += bytes([ROUTE_TLV]) + len(secret).to_bytes(2, "big") + secret
    return PROXY_SIGNATURE + bytes([0x21, 0x11]) + len(body).to_bytes(2, "big") + body


def loopback_serves(
    name: str, leaf: bytes, port: int = TLS_PORT, secret_path: Path | None = None
) -> bool:
    """True when the loopback TLS listener presents exactly `leaf` for the SNI `name`.

    An accepting socket is not enough: another process may hold the port. The listener wants a PROXY v2
    header (with the route secret when it has one) before the handshake, so the probe sends the same,
    then handshakes with the configured name; the certificate just issued must come back byte for byte.
    The chain is not validated here (a staging certificate is not trusted); only identity counts.
    """
    try:
        header = proxy_header(read_route_secret(secret_path))
    except ValueError:
        return False
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    for _ in range(READY_TRIES):
        presented = _presented(context, name, port, header)
        if presented is not None:
            return presented == leaf
        time.sleep(READY_PAUSE_S)
    return False


def _presented(context: ssl.SSLContext, name: str, port: int, header: bytes) -> bytes | None:
    """The DER certificate the loopback listener presents for `name`; None when no handshake is made."""
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=2.0) as raw:
            raw.sendall(header)
            with context.wrap_socket(raw, server_hostname=name) as tls:
                return tls.getpeercert(binary_form=True)
    except (OSError, ValueError):
        return None


class PublicWebAdmin:
    """The commands, on injected collaborators (the tests replace all of them)."""

    def __init__(
        self,
        certificate: PublicWebCertificate | None = None,
        settings: PublicWebSettings | None = None,
        notice: PublicWebNotice | None = None,
        timer: type[PublicWebTimer] = PublicWebTimer,
        tunnel: type[PublicWebTunnel] = PublicWebTunnel,
        gates: PublicWebGates | None = None,
    ) -> None:
        """Takes the node's real folders and the real ACME transport when none are given."""
        self.certificate = certificate or PublicWebCertificate(PublicWebStore())
        self.settings = settings or PublicWebSettings()
        self.notice = notice or PublicWebNotice()
        self.timer = timer
        self.tunnel = tunnel
        self.restart_web: Callable[[], bool] = restart_web_server
        self.listening: Callable[[int], bool] = loopback_listening
        self.serves: Callable[[str, bytes], bool] = loopback_serves
        gates = gates or PublicWebGates()
        self.first_notice = gates.first_notice
        self.accounts = gates.accounts
        self.setup = gates.setup
        self.airgapped = gates.airgapped
        self.dns_name = gates.dns_name
        self.closed_marker: Path = gates.closed_marker
        self.end_request: Path = gates.end_request

    def _current(self) -> tuple[str, bool] | None:
        """The recorded name and authority; None (and a sentence) when off or the file is unusable."""
        try:
            return self.settings.read()
        except PublicRouteError as error:
            print(f"The public page is off: {error}")
            return None

    def _level_is_off(self) -> bool:
        """True only when the level was read and is `off`; an unreadable level counts as on."""
        try:
            return self.airgapped() == AIRGAP_OFF
        except (OSError, ValueError, RuntimeError):
            return False

    def _refusal(self) -> str | None:
        """Why `enable` may not go on: the air-gap level, the box half, no account that can sign in."""
        if not self._level_is_off():
            return AIRGAP_SENTENCE
        if not self.setup():
            return (
                "The relay box's half is not set up: run `ragon-admin web public setup` first "
                "(the page needs its route on the box)."
            )
        try:
            eligible = self.accounts()
        except (OSError, ValueError, RuntimeError):
            eligible = None
        if eligible is None:
            return (
                "Cannot check that an account can sign in from the internet, so the page is not "
                "opened: a page nobody can sign in to is a configuration error."
            )
        if eligible < 1:
            return (
                "No account has a password that passes the internet sign-in rule (at least 12 "
                "characters, not a common one): set one, because a page nobody can sign in to is a "
                "configuration error."
            )
        if not self.dns_name():
            return "remote access to the relay box is not set up."
        return None

    def enable(self, name: str, *, staging: bool) -> int:
        """Checks the gates, shows the notice, then gets the certificate, records the setting, starts the route.

        Nothing is written and nothing leaves the machine before every gate has passed; a failure after
        the setting was recorded turns the page off again.
        """
        if not valid_name(name):
            print(f"Not a usable public name: {name!r} (lowercase letters, digits, hyphens, dots).")
            return EXIT_USAGE
        reason = self._refusal()
        if reason is not None:
            print(f"The public page is not enabled: {reason}")
            return EXIT_FAILED
        dns_name = self.dns_name() or ""
        if not self.first_notice.confirm(name, staging=staging):
            print("The public page is not enabled: the notice was not confirmed.")
            return EXIT_FAILED
        # The authority's HTTP-01 check arrives through the route and is answered by the node's
        # challenge responder, which runs only while the setting is on and the route is up: so the
        # setting, the route and the responder come first, and the certificate is asked for through
        # them. Any failure on the way turns everything off again.
        failure = self._open_route_and_get_certificate(name, dns_name, staging=staging)
        if failure is not None:
            self._close()
            self._restart_web()
            print(f"The public page is not enabled: {failure}")
            return EXIT_FAILED
        try:
            installed = self.timer.install()
        except (OSError, subprocess.SubprocessError) as error:
            print(f"The renewal timer could not be written: {error}")
            installed = False
        timer = "installed" if installed else "NOT installed (systemctl --user failed)"
        kind = "a staging certificate (browsers do not trust it)" if staging else "a certificate"
        print(f"Obtained {kind} for {name}. Renewal timer: {timer}.")
        print("The web server was restarted and now serves the page's listener.")
        print(PAGE_NOT_YET)
        return EXIT_OK if installed else EXIT_FAILED

    def _open_route_and_get_certificate(
        self, name: str, dns_name: str, *, staging: bool
    ) -> str | None:
        """Setting, route, responder, then the certificate; the sentence of the first failure, or None."""
        return self._start_route(name, dns_name, staging=staging) or self._issue(
            name, staging=staging
        )

    def _start_route(self, name: str, dns_name: str, *, staging: bool) -> str | None:
        """Setting, route, restart, then the challenge responder's readiness; the first failure's sentence."""
        try:
            self.settings.write(name, staging=staging)
            self.closed_marker.unlink(missing_ok=True)
            routed = self.tunnel.install(dns_name)
        except (PublicRouteError, OSError, ValueError) as error:
            return str(error)
        if not routed:
            return "the route's tunnel could not be started."
        if not self._restart_web():
            return (
                "the node's web server could not be restarted to answer the certificate "
                "challenge (`ragon web start`)."
            )
        if not self._listening(CHALLENGE_PORT):
            return "the challenge responder is not listening on the node's loopback port 80 side."
        return None

    def _issue(self, name: str, *, staging: bool) -> str | None:
        """The certificate, the restart that serves it, then the TLS listener's readiness."""
        try:
            self.certificate.obtain(name, staging=staging)
        except (AcmeError, PublicRouteError, OSError, ValueError) as error:
            return str(error)
        if not self._restart_web():
            return "the node's web server could not be restarted to serve the certificate."
        if not self._serving(name, staging=staging):
            return (
                "the public TLS listener did not serve the new certificate for the name "
                "(see the web server's log; another program may hold the port)."
            )
        return None

    def _serving(self, name: str, *, staging: bool) -> bool:
        """True when the restarted web process serves the issued certificate for `name`; else False."""
        try:
            pem = self.certificate.store.serving(name, staging=staging)
            leaf = leaf_der(pem) if pem else None
            return leaf is not None and bool(self.serves(name, leaf))
        except (OSError, ValueError, PublicRouteError):
            return False

    def _listening(self, port: int) -> bool:
        """True when the readiness probe says the loopback port is up; a probe that raises is a no."""
        try:
            return bool(self.listening(port))
        except (OSError, ValueError):
            return False

    def _restart_web(self) -> bool:
        """True when the web server was restarted; a seam that raises counts as a failure."""
        try:
            return bool(self.restart_web())
        except (OSError, subprocess.SubprocessError):
            return False

    def _close(self) -> bool:
        """Records the page as off, closes the route, asks for every session to end; False on a doubt.

        The setting goes first: whatever fails after it, a restart finds the page off.
        """
        closed = True
        try:
            self.settings.turn_off()
        except OSError as error:
            print(f"The setting could not be turned off: {error}")
            closed = False
        try:
            removed = self.tunnel.remove()
        except OSError as error:
            print(f"The route's tunnel files could not be removed: {error}")
            removed = False
        if not removed:
            print(
                "The route's tunnel could not be stopped; stop ragon-public-tunnel.service by hand."
            )
            closed = False
        if not self._end_sessions():
            print("The node could not be asked to end the internet sessions; restart `ragon web`.")
            closed = False
        return closed

    def _end_sessions(self) -> bool:
        """Leaves the request the node's web server reads to end every internet session (PW-55)."""
        try:
            self.end_request.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            handle = os.open(self.end_request, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(handle, "w", encoding="utf-8") as stream:
                stream.write("end-all\n")
        except OSError:
            return False
        return True

    def disable(self, *, forget: bool = False) -> int:
        """Closes the page; keeps the certificate and key unless `forget`."""
        name = None
        try:
            current = self.settings.read()
            name = current[0] if current else None
        except PublicRouteError:
            name = None
        closed = self._close()
        if forget:
            name = name or self._remembered_name()
            if name is None:
                print("No name is recorded, so there is no certificate to forget.")
            else:
                try:
                    self.certificate.store.forget(name)
                except (PublicRouteError, OSError) as error:
                    print(f"The certificate and key could not be deleted: {error}")
                    closed = False
        print(
            "The public page is off: the listener closes, the route is stopped, every session ends."
        )
        return EXIT_OK if closed else EXIT_FAILED

    def _remembered_name(self) -> str | None:
        """The name of a page that is off (the setting keeps it), for `--forget`."""
        try:
            import tomllib

            data = tomllib.loads(self.settings.path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        name = data.get("name")
        return name if isinstance(name, str) and valid_name(name) else None

    def close_if_airgapped(self) -> bool:
        """`/airgapped on` for the page (PW-55): off, route stopped, sessions ended, and it stays off.

        Returns:
            bool: True when the page had to be closed. Nothing is done at `off` or when the page is
            already off and has no tunnel unit. The marker makes the next `web public` command say
            why the page is off; `enable` clears it.
        """
        if self._level_is_off():
            return False
        try:
            on = self.settings.read() is not None
        except PublicRouteError:
            on = True
        if not on and not self.tunnel.enabled():
            return False
        self._close()
        try:
            self.closed_marker.parent.mkdir(parents=True, exist_ok=True)
            self.closed_marker.write_text("closed by /airgapped on\n", encoding="utf-8")
        except OSError:
            pass
        print(
            "/airgapped is on: the public page was closed and stays off until you enable it again."
        )
        return True

    def status(self) -> int:
        """Prints the lines of the page's certificate, "expired" first, then the setting and the timer."""
        if self.close_if_airgapped():
            return EXIT_OK
        current = self._current()
        if current is None:
            if self.closed_marker.is_file():
                print(
                    "The public page was closed by /airgapped on and is off: run "
                    "`ragon-admin web public enable --name N` to turn it on again."
                )
            else:
                print(
                    "The public page is off. `ragon-admin web public enable --name N` turns it on."
                )
            return EXIT_OK
        name, staging = current
        report = self.certificate.report(name, staging=staging)
        lines = report.lines if report else [f"no certificate is kept for {name}"]
        print("\n".join(lines))
        print(f"public page: on, name {name}, authority {'staging' if staging else 'production'}")
        print(f"renewal timer: {self.timer.state()}")
        print(f"route tunnel: {self.tunnel.state()}")
        return EXIT_OK

    def renew(self) -> int:
        """The timer's run: close the page at `/airgapped on`, else renew when due and send the notice."""
        if self.close_if_airgapped():
            return EXIT_OK
        current = self._current()
        if current is None:
            return EXIT_OK
        name, staging = current
        outcome = self.certificate.renew_if_due(name, staging=staging)
        print(f"renewal for {name}: {outcome}")
        failed = outcome == OUTCOME_FAILED
        return EXIT_FAILED if self._send_notice(name, staging) is False or failed else EXIT_OK

    def _send_notice(self, name: str, staging: bool) -> bool:
        """True when no notice was due or it was stored and recorded; False when it could not be stored."""
        report = self.certificate.report(name, staging=staging)
        if report is None or report.notice is None:
            return True
        if not self.notice.send(report.notice):
            print(
                "The expiry notice could not be stored in the node monitor's outbox; retried next run."
            )
            return False
        try:
            self.certificate.notice_sent(name, staging=staging)
        except (PublicRouteError, OSError):
            print("The notice went out but could not be recorded; it may repeat on the next run.")
            return False
        return True
