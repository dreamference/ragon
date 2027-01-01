"""`ragon-admin audit egress`: where does a `ragon` session connect?

(specs/DREAMFERENCE_RAGON_EGRESS.md §3)

This module provides the EgressAudit class. It runs one real `ragon` session under `strace`
(`ragon exec`; with `--tui` the full-screen interface on a pseudo-terminal; with `--web` the web
server, `ragon web serve`, answering one Ask thread asked through it; with `--compat claude` the
compatibility mode's print mode in a repository holding Claude Code's files), in a throwaway
repository with a throwaway `CODEX_HOME`, and prints every network destination, every name asked
of a resolver and every process the session started, with a verdict. It makes "your code stays on
your machine" something a user can check and re-check after each Codex bump, instead of a promise.

The audit reads; the one thing it writes outside its scratch directory is the `--json` result
under `$CODEX_HOME/audit/`.
"""

import contextlib
import datetime
import hashlib
import ipaddress
import json
import os
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time
from dataclasses import asdict
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final
from urllib.parse import urlparse

from dreamference import toml_reader
from dreamference.audit.cluster_connections import ClusterConnections
from dreamference.audit.compat_print_session import CompatPrintSession
from dreamference.audit.egress_trace import EgressTrace
from dreamference.audit.egress_verdict import FAIL, PASS, TRACE_FAILED, EgressVerdict
from dreamference.audit.ide_editor_session import CREATION_SYSCALLS, IdeEditorSession
from dreamference.audit.preview_page import PreviewPage
from dreamference.audit.strace_parser import StraceParser
from dreamference.audit.tui_session import TuiSession
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.ports import SEARXNG_PORT, WEB_PORT
from dreamference.node.service_key import ServiceKey

if TYPE_CHECKING:
    from dreamference.vllm_server.model_gate_placement import Target

# The loopback port each implemented search backend uses, by the name `[search] backends` gives it
# (ragon-web-rs/src/backend.rs). Only a backend that is turned on is allowed and named.
SEARCH_BACKEND_PORTS: Final[dict[str, tuple[int, str]]] = {"searxng": (SEARXNG_PORT, "SearXNG")}

DEFAULT_PROMPT: Final[str] = "Reply with exactly: pong"
# The second question of a `--web` audit, where image search is set up on this machine
# (specs/DREAMFERENCE_RAGON_ASK.md §9, §19.6): the `image_search` tool's MCP server is then
# started by the traced app-server, and its one connection, to the sidecar, is on the allowlist.
IMAGE_PROMPT: Final[str] = (
    "Use the image_search tool to find one picture of a petrel, then answer with the Markdown image "
    "line it returns and nothing else."
)

# The syscalls traced. `sendmmsg` is how glibc sends a lookup's queries (the spec's first list
# had only sendto and sendmsg, which leaves a DNS query without its name). `write` and `writev`
# are there for one reason: a payload on a connected UDP socket, which is what turns a route
# lookup (StraceParser) back into a destination.
TRACED_SYSCALLS: Final[str] = "connect,sendto,sendmsg,sendmmsg,execve,write,writev"

SESSION_TIMEOUT_S: Final[int] = 300

# The information-source sign (U+2139) and its emoji selector (U+FE0F), named so the verdict lines keep their text.
INFO: Final[str] = "\u2139\ufe0f"


def _has_text(path: str) -> bool:
    """Say whether the file exists and holds more than whitespace.

    Args:
        path: The file to read.

    Returns:
        True when the file has text.
    """
    if not Path(path).is_file():
        return False
    with Path(path).open(errors="replace") as handle:
        return bool(handle.read().strip())


def _say(text: str = "") -> None:
    """Write one line to stdout: the audit's verdict lines go here, not through ``print``.

    Args:
        text: The line to write.
    """
    sys.stdout.write(text + "\n")


URL_SCHEME_SEPARATOR: Final[str] = "://"
HTTPS_SCHEME: Final[str] = "https"
HTTPS_DEFAULT_PORT: Final[int] = 443
HTTP_DEFAULT_PORT: Final[int] = 80
# The `tui_stage` at which the interface has reached the composer.
TUI_STAGE_COMPOSER: Final[str] = "composer"
# The exit code of a run that could not show what the build does.
VERDICT_UNPROVEN: Final[int] = 2

# Loopback services a session may reach besides the model server (spec §4.3).
GMAIL_PORT: Final[int] = 8767
# The image search sidecar (`ragon-admin images start`), which the `image_search` tool asks.
IMAGE_SEARCH_PORT: Final[int] = 8768

# Where the launcher points `chatgpt_base_url`, so that a ChatGPT-backend call no patch closed
# fails on this machine. A connect there is exactly such a call.
CHATGPT_BLACKHOLE_PORT: Final[int] = 9

# The kinds of session, and what the report calls them.
EXEC: Final[str] = "exec"
TUI: Final[str] = "tui"
APP: Final[str] = "app"
WEB: Final[str] = "web"
CLAUDE: Final[str] = "claude"
IDE: Final[str] = "ide"
SESSION_NAMES: Final[dict[str, str]] = {
    EXEC: "`ragon exec` session",
    TUI: "full-screen `ragon` session",
    APP: "desktop app session (`ragon-app`, windows hidden)",
    WEB: "`ragon web` server answering an Ask thread",
    CLAUDE: "compatibility-mode print session (`ragon --compat claude -p --output-format json`)",
    IDE: "headless editor session (the Ragon extension's host and its `ragon` child)",
}

# The desktop app's session (specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md §6): `ragon-app` is
# started as `ragon app` starts it, with `RAGON_APP_AUDIT=<seconds>`: one window opens hidden
# on Ask (no other: the session restores none), the app-server it owns is started (and traced
# with it), and it quits by itself after that many seconds.
APP_SESSION_S: Final[int] = 40

# Ragon over Signal (specs/DREAMFERENCE_RAGON_SIGNAL.md §10): the one component that talks to
# an outside service by itself, and only once the user set it up. It runs as its own system unit,
# outside any traced session, so the report names it instead of passing silently.
SIGNAL_UNIT: Final[str] = "ragon-signal.service"
# A node can hold further Signal bridges, one per Signal account (SIGNAL §18): each runs from the
# template unit as `ragon-signal@<name>.service`. They are found by their enablement links, so
# only names are read; each is then asked `is-enabled` like the first.
SIGNAL_INSTANCE_PREFIX: Final[str] = "ragon-signal@"
SIGNAL_INSTANCE_SUFFIX: Final[str] = ".service"

# The hosts Discord's bridge may resolve while it is on (specs/DREAMFERENCE_RAGON_DISCORD.md §7):
# the REST API, the Gateway, and the two attachment hosts. Nothing else is allowed, and with the
# bridge off none of them is.
DISCORD_HOSTS: Final[tuple[str, ...]] = (
    "discord.com",
    "gateway.discord.gg",
    "cdn.discordapp.com",
    "media.discordapp.net",
)

# Remote access (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §6): the node's tunnel to its box.
REMOTE_TUNNEL_UNIT: Final[str] = "ragon-remote-tunnel.service"
# The messenger bridge (specs/DREAMFERENCE_RAGON_CHAT.md): `ragon chat start`'s user unit, and the
# loopback proxy socket `ragon-admin matrix start` enables in front of the homeserver. Named the
# same way when on; off, nothing of either runs.
CHAT_UNIT: Final[str] = "ragon-chat.service"
MATRIX_ADMIN_FILE: Final[str] = "matrix-admin.json"
# KakaoTalk, WeChat and WeCom (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §12.1): one declared
# exception per adapter that is on (`"enabled": true` in its chat config file), none by default.
KAKAO_WECHAT_EXCEPTIONS: Final[tuple[tuple[str, str], ...]] = (
    (
        "kakao.json",
        f"KakaoTalk (Kakao reads the messages; inbound via hooks.<domain>) enabled ({CHAT_UNIT}): "
        "`ragon chat serve` connects outside this trace. `ragon chat stop` turns it off.",
    ),
    (
        "wechat.json",
        f"WeChat (Tencent iLink reads the messages) enabled ({CHAT_UNIT}): `ragon chat serve` connects "
        "outside this trace. `ragon chat stop` turns it off.",
    ),
    (
        "wecom.json",
        f"WeCom (Tencent reads the messages) enabled ({CHAT_UNIT}): `ragon chat serve` connects "
        "outside this trace. `ragon chat stop` turns it off.",
    ),
)
MATRIX_PROXY_UNIT: Final[str] = "ragon-matrix-proxy.socket"

# How long `ragon web serve` may take to listen.
WEB_START_TIMEOUT_S: Final[int] = 30
WINDOWS_OS_NAME: Final[str] = "nt"
ADMIN_BIN_NAME: Final[str] = "ragon-admin.exe" if os.name == WINDOWS_OS_NAME else "ragon-admin"


def _stop_session_process(process: subprocess.Popen, timeout: float) -> None:
    """Stop a session process (and on POSIX its process group), escalating if needed."""
    if os.name == WINDOWS_OS_NAME:
        for action in (process.terminate, process.kill):
            with contextlib.suppress(OSError):
                action()
            with contextlib.suppress(subprocess.TimeoutExpired):
                process.wait(timeout=timeout)
                return
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(process.pid, sig)
            process.wait(timeout=timeout)
            break
        except (ProcessLookupError, subprocess.TimeoutExpired):
            continue


def _remove_work_dir(path: str) -> None:
    """Remove a throwaway scratch tree, clearing read-only git object bits on Windows."""
    if os.name == WINDOWS_OS_NAME:
        for root, _dirs, files in os.walk(path):
            for name in files:
                with contextlib.suppress(OSError):
                    Path(root, name).chmod(stat.S_IWRITE)
    shutil.rmtree(path, ignore_errors=True)


class EgressAudit:
    """Traces one session and judges where it connected."""

    # How far the last `tui` session got (`start`, `composer`, `reply`, `quit`), for the report
    # of a trace that failed: "no reply" alone does not say whether the interface ever opened.
    tui_stage: str = ""
    # What became of the last `web` session's image search turn, for the report.
    image_turn: str = ""
    # The page an `app` session opens in a preview tab (preview_page.py), while it runs.
    preview_url: str | None = None

    @classmethod
    def search_backends(cls) -> list[str]:
        """The search backends turned on, as ragon-search reads them.

        The names come from `[search] backends` in the user's own config, never the repository's.
        A name nothing implements is skipped; with no usable name the answer is SearXNG.

        Returns:
            List[str]: Implemented backend names, in the order given.
        """
        path = Path.home() / ".config" / "dreamference" / "config.toml"
        try:
            names = (
                toml_reader.loads(path.read_text(encoding="utf-8"))
                .get("search", {})
                .get("backends", [])
            )
        except (OSError, toml_reader.TOMLDecodeError, AttributeError):
            names = []
        if not isinstance(names, list):
            names = []
        chosen = [
            n.lower() for n in names if isinstance(n, str) and n.lower() in SEARCH_BACKEND_PORTS
        ]
        return chosen or ["searxng"]

    @classmethod
    def allowed_ports(cls, vllm_host: str, session: str = EXEC) -> dict[int, str]:
        """The loopback ports a session may connect to.

        Args:
            vllm_host (str): The model server's base URL.
            session (str): `exec`, `tui`, `app`, `web` or `ide`. The app also checks the
                status of the local node monitor.

        Returns:
            Dict[int, str]: Port to the service behind it.
        """
        parsed = urlparse(vllm_host if URL_SCHEME_SEPARATOR in vllm_host else f"http://{vllm_host}")
        model_port = parsed.port or (
            HTTPS_DEFAULT_PORT if parsed.scheme == HTTPS_SCHEME else HTTP_DEFAULT_PORT
        )
        allowed = {
            model_port: "model server",
            GMAIL_PORT: "Gmail search service",
            IMAGE_SEARCH_PORT: "image search service",
        }
        for name in cls.search_backends():
            port, label = SEARCH_BACKEND_PORTS[name]
            allowed[port] = f"{label} (search backend)"
        if session == APP:
            allowed.setdefault(WEB_PORT, "local node monitor")
        return allowed

    @classmethod
    def judge(
        cls,
        trace: EgressTrace,
        allowed: dict[int, str],
        replied: bool,
        bridge_hosts: tuple[str, ...] = (),
        remote_allowed: frozenset[str] = frozenset(),
    ) -> EgressVerdict:
        """Decides the verdict (§3.2).

        A pass needs every IP destination on loopback and on the allowlist, no DNS query, and no git
        command that reaches a network.

        Args:
            trace (EgressTrace): What the session did.
            allowed (Dict[int, str]): The allowed loopback ports.
            replied (bool): Whether the session produced a reply. Without one nothing was shown,
                and that is not a pass.
            bridge_hosts (Tuple[str, ...]): Host names a bridge that is on may resolve
                (`discord_hosts()`); any other name still fails.
            remote_allowed (FrozenSet[str]): `addr:port` destinations off this machine that are
                allowed: the pinned primary's gate, from `AuthTrace.admitted` (AUTH §16), which
                admits it only when its certificate chains to the pinned CA.

        Returns:
            EgressVerdict: The verdict and its reasons.
        """
        problems: list[str] = []
        for target, count in sorted(trace.destinations.items()):
            address, _, port = target.rpartition(":")
            address = address.strip("[]")
            if target in remote_allowed:
                continue
            if not StraceParser.is_loopback(address):
                problems.append(f"connected to {target} ({count}x): not on this machine")
            elif int(port) == CHATGPT_BLACKHOLE_PORT:
                problems.append(
                    f"connected to {target} ({count}x): a call to the upstream vendor's backend that no patch closes "
                    "(it failed here only because the launcher redirects that URL)"
                )
            elif int(port) not in allowed:
                problems.append(
                    f"connected to {target} ({count}x): a local port that is not on the allowlist"
                )
        for name, count in sorted(trace.dns_names.items()):
            if name.rstrip(".").lower() in bridge_hosts:
                continue
            problems.append(f"asked a resolver for {name} ({count}x)")
        if trace.dns_servers and not trace.dns_names:
            servers = ", ".join(sorted(trace.dns_servers))
            problems.append(f"sent a DNS query to {servers} whose name could not be read")
        problems += trace.local_resolver_problems()
        for command in trace.networked_git:
            problems.append(f"ran a git command that reaches a network: {command}")
        problems += cls.secondary_bridge_problems()
        if problems:
            return EgressVerdict(FAIL, problems)
        if not replied:
            return EgressVerdict(
                TRACE_FAILED, ["the session produced no reply, so the trace shows nothing"]
            )
        if not trace.processes:
            return EgressVerdict(TRACE_FAILED, ["strace recorded no process: it could not attach"])
        return EgressVerdict(PASS)

    @classmethod
    def trace_session(
        cls,
        ragon_bin: str,
        vllm_host: str,
        prompt: str,
        work_dir: str,
        session: str = EXEC,
        app_bin: str | None = None,
    ) -> tuple[EgressTrace, bool, str]:
        """Run one `ragon` session under strace in a throwaway repository.

        It uses a throwaway `CODEX_HOME`, so no login, history or config of the user's influences the result, and
        none is touched.

        An `exec` session writes its reply to a file. A `tui` session is the interface itself on
        a pseudo-terminal (TuiSession): the throwaway home already trusts the throwaway
        repository, so it opens on the composer, and its reply is read from the session file it
        writes.

        The code index and the local file index are switched off for the session
        (`code_index_enabled = false`, `ragon_docs = false` in the throwaway config): their
        indexers run detached in their own network-less sandbox and outlive the session, so they
        are not part of what this trace can show (`audit egress --docs` traces the file index).

        An `app` session is the desktop app itself (`app_bin`), started with no argument as
        `ragon app` starts it, in its audit mode: its one window hidden on Ask, its own
        `ragon app-server` started (the `ragon` under test, named in `RAGON_BIN`), then quitting
        by itself. It "replied" when it ran to that end and exited 0. Its HOME is a scratch
        folder, so Chromium's profile and the app's own data folder are throwaway too.

        Args:
            ragon_bin (str): The `ragon` executable.
            vllm_host (str): The model server's base URL.
            prompt (str): The prompt to send.
            work_dir (str): A scratch directory, owned by the caller.
            session (str): `exec`, `tui`, `app` or `claude` (CompatPrintSession).
            app_bin (Optional[str]): The desktop app's executable, for an `app` session.

        Returns:
            Tuple[EgressTrace, bool, str]: The parsed trace, whether the session replied, and the
            path of the raw trace.
        """
        repo, home, env = cls.prepare_session(work_dir, vllm_host)
        trace_path = str(Path(work_dir, "trace.txt"))
        reply_path = str(Path(work_dir, "reply.txt"))
        strace = [*cls.strace_command(trace_path, TRACED_SYSCALLS), ragon_bin]
        if session in (WEB, CLAUDE):
            # Both answer on their own channel: the web server to its client, print mode on stdout.
            replied = (
                cls._web_session(strace, ragon_bin, repo, env, work_dir, home, prompt)
                if session == WEB
                else CompatPrintSession.run(
                    CompatPrintSession.command(strace, prompt),
                    Path(repo),
                    env,
                    Path(reply_path),
                    SESSION_TIMEOUT_S,
                )
            )
            return cls._read_trace(trace_path), replied, trace_path
        if session == TUI:
            TuiSession.trust(home, repo)
            try:
                outcome = TuiSession.run(strace, repo, env, home, prompt, SESSION_TIMEOUT_S)
            except OSError:
                outcome = {"replied": False, "stage": "start"}
            cls.tui_stage = str(outcome.get("stage", ""))
            return cls._read_trace(trace_path), bool(outcome["replied"]), trace_path
        if session == APP:
            scratch_home = str(Path(work_dir, "home-dir"))
            Path(scratch_home).mkdir(parents=True)
            env.update(
                {
                    "HOME": scratch_home,
                    "RAGON_APP_AUDIT": str(APP_SESSION_S),
                    "RAGON_BIN": ragon_bin,
                }
            )
            # The preview tab under audit (DESKTOP_PARITY §5): the audit's page, which reaches for the internet.
            if cls.preview_url:
                env["RAGON_APP_AUDIT_PREVIEW"] = cls.preview_url
                # At `/airgapped on` the preview session holds a dead proxy for everything but loopback,
                # which is what keeps the page's peer connection (STUN, TURN over TCP) off the network.
                env["DREAMFERENCE_RAGON_AIRGAPPED"] = "on"
            command = [*strace[:-1], str(app_bin)]
        else:
            # Memories are on in the audited session: their pipeline must not reach out either.
            command = [
                *strace,
                "exec",
                "--skip-git-repo-check",
                "-c",
                "features.memories=true",
                "-o",
                reply_path,
                prompt,
            ]
        exited = None
        try:
            # Its own process group, so a session that never answers is stopped with everything
            # it started: strace alone, killed, would leave `ragon` waiting for the server.
            process = subprocess.Popen(
                command,
                cwd=repo,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            try:
                exited = process.wait(timeout=SESSION_TIMEOUT_S)
            except subprocess.TimeoutExpired:
                _stop_session_process(process, 10)
        except OSError:
            pass
        if session == APP:
            return cls._read_trace(trace_path), exited == 0, trace_path
        replied = _has_text(reply_path)
        return cls._read_trace(trace_path), replied, trace_path

    @classmethod
    def prepare_session(cls, work_dir: str, vllm_host: str) -> tuple[str, str, dict[str, str]]:
        """Make the throwaway repository, `CODEX_HOME` and config, and the session's environment.

        Args:
            work_dir (str): A scratch directory, owned by the caller.
            vllm_host (str): The model server's base URL, named in the environment so no session
                browses for a node.

        Returns:
            Tuple[str, str, Dict[str, str]]: The repository, the `CODEX_HOME` and the environment.
        """
        repo = str(Path(work_dir, "repo"))
        home = str(Path(work_dir, "home"))
        Path(repo).mkdir(parents=True)
        Path(home).mkdir(parents=True)
        with Path(str(Path(repo, "README.md"))).open("w") as handle:
            handle.write("A throwaway repository for `ragon-admin audit egress`.\n")
        git = [
            "git",
            "-c",
            "user.name=audit",
            "-c",
            "user.email=audit@localhost",
            "-c",
            "commit.gpgsign=false",
        ]
        for args in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "audit"]):
            subprocess.run(git + args, cwd=repo, capture_output=True, check=False)
        config = str(Path(work_dir, "config.toml"))
        with Path(config).open("w") as handle:
            handle.write(
                f"vllm_host = {json.dumps(vllm_host)}\ncode_index_enabled = false\nragon_docs = false\n"
            )
        env = dict(os.environ)
        env.update(
            {
                "CODEX_HOME": home,
                "DREAMFERENCE_CONFIG_PATH": config,
                "DREAMFERENCE_VLLM_HOST": vllm_host,
            }
        )
        ServiceKey.apply(env)
        # The environment wins over the config file: a caller's DREAMFERENCE_RAGON_DOCS must
        # not start a file index over the real home's folders from the throwaway CODEX_HOME.
        env["DREAMFERENCE_RAGON_DOCS"] = "0"
        # The base: the audited session is the same whatever adapter the user starts sessions with.
        from dreamference.runner.codex_installer import ADAPTER_ENV, WORKTREE_ENV

        env[ADAPTER_ENV] = ""
        # In place: the audited TUI session never moves into a worktree of the throwaway repository.
        env[WORKTREE_ENV] = "off"
        return repo, home, env

    @classmethod
    def strace_command(cls, trace_path: str, syscalls: str) -> list[str]:
        """The strace command that writes the trace, without the program it starts.

        Args:
            trace_path (str): Where strace writes its trace.
            syscalls (str): The syscalls traced.

        Returns:
            List[str]: The command's words.
        """
        # `-yy` labels each descriptor with its socket kind and inode, which is what tells a UDP
        # route lookup from a connection (StraceParser).
        return [
            "strace",
            "-f",
            "-qq",
            "-yy",
            "-e",
            f"trace={syscalls}",
            "-s",
            "256",
            "-o",
            trace_path,
        ]

    @classmethod
    def app_executable(cls) -> str | None:
        """The desktop app to trace: the checkout's packaged build, else the installed `ragon-app`.

        Returns:
            Optional[str]: Its path, or None when neither exists.
        """
        from dreamference.chat.desktop_runner import DesktopRunner

        return DesktopRunner.binary_path() or shutil.which("ragon-app")

    @classmethod
    def _web_session(
        cls,
        strace: list[str],
        ragon_bin: str,
        repo: str,
        env: dict[str, str],
        work_dir: str,
        home: str,
        prompt: str,
    ) -> bool:
        """Trace `ragon web serve` on a free loopback port while `ragon web ask` queries it.

        The untraced `ragon web ask` asks one question through the bridge
        (specs/DREAMFERENCE_RAGON_ASK.md §13), then, where
        image search is set up here, a second that calls `image_search` (§9, §19.6). Everything
        the server starts is traced with it: the app-server it launches on its own socket, `ragon
        prompt show ask --composed` and the tool's MCP server. `HOME` and `XDG_RUNTIME_DIR` are
        scratch too, so the server finds no advertised node, no user unit and no app-server of the
        user's to join; the scratch home is a node only for the image search turn
        (`prepare_image_search`).

        Args:
            strace (List[str]): The strace command line, ending with the `ragon` executable.
            ragon_bin (str): The `ragon` executable, for the untraced client.
            repo (str): The throwaway repository, used as the working directory.
            env (Dict[str, str]): The session's environment; updated in place.
            work_dir (str): The scratch directory.
            home (str): The throwaway `CODEX_HOME`.
            prompt (str): The question.

        Returns:
            bool: Whether the Ask thread answered.
        """
        run_dir = str(Path(work_dir, "run"))
        user_home = str(Path(work_dir, "user"))
        Path(run_dir).mkdir(mode=0o700, parents=True)
        Path(user_home).mkdir(parents=True)
        env.update({"HOME": user_home, "XDG_RUNTIME_DIR": run_dir})
        image_search = cls.prepare_image_search(user_home)
        cls.image_turn = (
            "skipped: image search is not set up on this machine (`ragon-admin images start`)"
        )
        if image_search:
            problem = cls.image_tool_problem(user_home, env)
            if problem:
                image_search = False
                cls.image_turn = (
                    f"not asked: the image_search tool's server would not start: {problem}"
                )
        port = cls.free_port()
        server_file = str(Path(home, "web", "server.json"))
        try:
            server = subprocess.Popen(
                [*strace, "web", "serve", "--port", str(port)],
                cwd=repo,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
        except OSError:
            return False
        replied = False
        try:
            deadline = time.monotonic() + WEB_START_TIMEOUT_S
            while (
                not Path(server_file).is_file()
                and server.poll() is None
                and time.monotonic() < deadline
            ):
                time.sleep(0.2)
            if Path(server_file).is_file():
                try:
                    ask = subprocess.run(
                        [ragon_bin, "web", "ask", "--port", str(port), prompt],
                        cwd=repo,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        capture_output=True,
                        text=True,
                        timeout=SESSION_TIMEOUT_S,
                        check=False,
                    )
                    replied = ask.returncode == 0 and bool(ask.stdout.strip())
                except (OSError, subprocess.TimeoutExpired):
                    replied = False
                if image_search:
                    cls.image_turn = cls._image_turn(ragon_bin, port, repo, env)
        finally:
            # SIGTERM first: the server stops the app-server it started and removes its marker.
            _stop_session_process(server, 20)
        return replied

    @classmethod
    def write_admin(cls, path: str) -> None:
        """Writes the `ragon-admin` the traced session starts as the `image_search` tool's server.

        This interpreter running this `dreamference`, the code under audit. Not a link to
        `~/.local/bin/ragon-admin`: that runs whichever installation `codex build` last linked, and
        once it was main's environment, which has no `images mcp`, so the tool never
        started, the model answered without an image and the sidecar was never asked.

        Args:
            path (str): Where the launcher looks for it: `.local/bin/ragon-admin` in the scratch home.
        """
        import shlex

        import dreamference

        root = str(Path(dreamference.__file__).resolve().parent.parent)
        # `-I`: no PYTHONPATH, no user site and not the working directory, so nothing but `root`
        # decides which `dreamference` runs.
        code = (
            f"import sys; sys.path.insert(0, {root!r}); sys.argv[0] = 'ragon-admin'; "
            "from dreamference.cli import main; main()"
        )
        if os.name == WINDOWS_OS_NAME:
            from pip._vendor.distlib.scripts import ScriptMaker

            target = Path(path)
            target.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory() as src_dir:
                script_name = target.stem
                Path(src_dir, script_name).write_text(
                    f"#!python -I\n{code}\n", encoding="utf-8", newline="\n"
                )
                maker: Any = ScriptMaker(src_dir, str(target.parent))
                maker.clobber = True
                maker.executable = sys.executable
                made = Path(maker.make(script_name)[0])
                if made != target:
                    made.replace(target)
            return
        with Path(path).open("w") as handle:
            handle.write(
                f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -I -c {shlex.quote(code)} "$@"\n'
            )
        Path(path).chmod(0o755)

    @classmethod
    def prepare_image_search(cls, user_home: str) -> bool:
        """Lay out the scratch home so the traced session is offered `image_search`.

        The launcher offers it on a node (`ragon-rs/src/images.rs`): a node id, a copy of this machine's image
        search secret (so the tool reaches the real sidecar) and the `ragon-admin` of the code under
        audit (`write_admin`). Nothing is laid out, and the turn is skipped, where image search was
        never set up.

        Args:
            user_home (str): The session's scratch `HOME`.

        Returns:
            bool: True when the session will be offered the tool.
        """
        import uuid

        from dreamference.chat.image_search_sidecar import IMAGE_SEARCH_SECRET_FILE

        if not Path(IMAGE_SEARCH_SECRET_FILE).is_file():
            return False
        config = str(Path(user_home, ".config", "dreamference"))
        secret = str(Path(config, "image-search", "secret"))
        bin_dir = str(Path(user_home, ".local", "bin"))
        try:
            Path(secret).parent.mkdir(mode=0o700, exist_ok=True, parents=True)
            shutil.copyfile(IMAGE_SEARCH_SECRET_FILE, secret)
            Path(secret).chmod(0o600)
            with Path(str(Path(config, "node-id"))).open("w") as handle:
                handle.write(f"{uuid.uuid4()}\n")
            Path(bin_dir).mkdir(exist_ok=True, parents=True)
            cls.write_admin(str(Path(bin_dir, ADMIN_BIN_NAME)))
        except OSError:
            return False
        return True

    @classmethod
    def image_tool_problem(cls, user_home: str, env: dict[str, str]) -> str:
        """Start the scratch home's `ragon-admin images mcp` as Codex will and ask for its tools.

        A server that cannot start is named instead of showing up as an answer without an image.
        `tools/list` makes no connection, so the trace is not touched.

        Args:
            user_home (str): The session's scratch `HOME`, laid out by `prepare_image_search`.
            env (Dict[str, str]): The session's environment.

        Returns:
            str: "" when the server lists `image_search`, else why not.
        """
        from dreamference.chat.image_search_mcp import ImageSearchMcp

        return ImageSearchMcp.probe(str(Path(user_home, ".local", "bin", ADMIN_BIN_NAME)), env)

    @classmethod
    def stored_images(cls) -> set:
        """Return the image ids of this machine's image search store.

        Returns:
        set: The image ids in this machine's image search store. Only the service writes there
        (the service logs no request), so a new one, or one an answer names, shows it was asked.
        """
        from dreamference.chat.image_search_sidecar import IMAGE_STORE_DIR

        try:
            return {
                name[:-4]
                for name in (p.name for p in Path(IMAGE_STORE_DIR).iterdir())
                if name.endswith(".jpg")
            }
        except OSError:
            return set()

    @classmethod
    def _image_turn(cls, ragon_bin: str, port: int, repo: str, env: dict[str, str]) -> str:
        """Asks the traced server the image search question, untraced, as the first one was asked.

        Returns:
            str: What came of it, for the report. "answered with an image" only when the answer
            names an image the image search service holds: the model cannot make one up.
        """
        import re

        before = cls.stored_images()
        try:
            ask = subprocess.run(
                [ragon_bin, "web", "ask", "--port", str(port), IMAGE_PROMPT],
                cwd=repo,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=SESSION_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired):
            return "no answer"
        if ask.returncode != 0 or not ask.stdout.strip():
            return "no answer"
        after = cls.stored_images()
        new = len(after - before)
        stored = (
            f"; the image search service stored {new} new image{'s' if new != 1 else ''}"
            if new
            else ""
        )
        named = re.findall(r"\]\(/images/([0-9a-f]{16})\.jpg\)", ask.stdout)
        if not named:
            return f"answered, without an image{stored}"
        if any(image in after for image in named):
            return f"answered with an image from the image search service ({named[0]}.jpg){stored}"
        return (
            f"answered with an image line, but {named[0]}.jpg is not in the image search store: "
            f"the service did not answer it{stored}"
        )

    @classmethod
    def free_port(cls) -> int:
        """Return a loopback port nothing listens on now.

        Returns:
        int: A loopback port nothing listens on now.
        """
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
            probe.bind(("127.0.0.1", 0))
            return int(probe.getsockname()[1])

    @classmethod
    def _read_trace(cls, trace_path: str) -> EgressTrace:
        text = ""
        if Path(trace_path).is_file():
            with Path(trace_path).open(errors="replace") as handle:
                text = handle.read()
        return StraceParser.parse(text)

    @classmethod
    def _unit_enabled(cls, unit: str, user: bool) -> bool:
        """Whether a systemd unit is enabled (`--user` for the user's own units). Reads only."""
        command = ["systemctl"] + (["--user"] if user else []) + ["is-enabled", "--quiet", unit]
        try:
            return subprocess.run(command, capture_output=True).returncode == 0
        except OSError:
            return False

    @classmethod
    def _supervised_node_dir(cls) -> Path | None:
        return cls._supervised_node()[0]

    @staticmethod
    def _supervised_node() -> tuple[Path | None, Path | None]:
        """This machine's supervised node: its data folder and its supervisor's state folder.

        Returns:
            tuple[Path | None, Path | None]: Two None without a node; the second alone is None when it
            is not known which service the node is.
        """
        from dreamference.chat.node_state_folder import NodeStateFolder
        from dreamference.chat.telegram_bridge_sidecar import (
            DEFAULT_WINDOWS_PROGRAM_DATA,
            WINDOWS_PLATFORM_PREFIX,
            TelegramBridgeSidecar,
        )

        raw = os.environ.get("RAGON_NODE_DIR", "").strip()
        if raw:
            return Path(raw), NodeStateFolder.find(Path(raw), supervised=True)
        # Whatever CODEX_HOME says (`ragon` exports it to what it runs): the node's bridge sends
        # from this machine either way.
        if sys.platform.startswith(WINDOWS_PLATFORM_PREFIX):
            program_data = os.environ.get("PROGRAMDATA") or DEFAULT_WINDOWS_PROGRAM_DATA
            candidate = Path(program_data) / "Ragon"
            state = NodeStateFolder.find(candidate, supervised=False)
            if state is not None and state.parent != candidate:
                return state.parent, state
            # A folder this account may not look into is a node too.
            probe = TelegramBridgeSidecar.node_probe
            if (
                probe(candidate / "node-id") is not False
                or probe(state or candidate / "node", directory=True) is not False
            ):
                return candidate, state
        return None, None

    @classmethod
    def unreadable_node_line(cls) -> str | None:
        """Say that a supervised node is here and its exceptions could not be read.

        Returns:
            str | None: The line; None without a node, or when this account may look into it and its
            supervisor's state is there or no bridge has a token.
        """
        from dreamference.chat.telegram_bridge_sidecar import (
            SIDECAR_ID,
            SUPERVISOR_STATE_FILES,
            TelegramBridgeSidecar,
        )

        node_dir, known = cls._supervised_node()
        if node_dir is None:
            return None
        state_dir = known or node_dir / "node"
        refused = TelegramBridgeSidecar.first_refused(
            [
                node_dir,
                node_dir / "node-id",
                state_dir,
                node_dir / SIDECAR_ID,
                *TelegramBridgeSidecar.node_token_paths(node_dir),
                *(state_dir / name for name in SUPERVISOR_STATE_FILES),
            ]
        )
        if refused is not None:
            return (
                f"Not checked: a Ragon node is installed in {node_dir} and this account may not read "
                f"{refused}, so whether its Telegram bridge runs is not known. Run the audit as an administrator."
            )
        if not TelegramBridgeSidecar.has_configured_token(
            node_dir / SIDECAR_ID, (node_dir, Path.home())
        ):
            return None
        if known is None:
            return (
                f"Not checked: a Ragon node is installed in {node_dir} and it is not known which of this "
                "machine's services it is, so whether its Telegram bridge runs is not known. "
                "Run the audit as an administrator."
            )
        if not state_dir.is_dir():
            return (
                f"Not checked: a Ragon node has its data in {node_dir} and a Telegram bot's token, and its "
                f"supervisor's folder {state_dir} is not there, so whether its bridge runs is not known."
            )
        return None

    @classmethod
    def telegram_configured(cls, include_node: bool = True) -> bool:
        """Whether a Telegram bot token is set: inline in `telegram.json` or in the secret store.

        `include_node=False` looks only where `ragon chat serve` (the user unit) reads it: the chat
        folder and user home secret store, not the supervised node's secret store.

        `ragon chat telegram setup` (supervised) and Admin's `chat.telegram.setup` keep the token in
        `secrets/telegram-bot-token` (under the chat folder or `$RAGON_NODE_DIR`) and leave it out of
        `telegram.json`.
        """
        from dreamference.chat.telegram_bridge_sidecar import SIDECAR_ID, TelegramBridgeSidecar
        from dreamference.runner.codex_installer import CodexInstaller

        inline = cls._chat_file("telegram.json").get("token")
        if isinstance(inline, str) and inline.strip():
            return True
        home = Path.home()
        chat_dir = Path(CodexInstaller.home_dir(), "chat")
        if TelegramBridgeSidecar.has_configured_token(chat_dir, (home,)):
            return True
        if not include_node:
            return False
        node_dir = cls._supervised_node_dir()
        if node_dir is None:
            return False
        return TelegramBridgeSidecar.has_configured_token(node_dir / SIDECAR_ID, (node_dir, home))

    @classmethod
    def supervised_telegram_running(cls) -> bool:
        r"""Whether the supervised `bridge-telegram` sidecar has a token and is running.

        A supervised node (`$RAGON_NODE_DIR`, or `%ProgramData%\\Ragon` on Windows) has no systemd
        user unit to read: the supervisor's `sidecars-state.json` says whether the bridge runs.
        """
        from dreamference.chat.telegram_bridge_sidecar import SIDECAR_ID, TelegramBridgeSidecar

        node_dir, state = cls._supervised_node()
        if node_dir is None:
            return False
        data_dir = node_dir / SIDECAR_ID
        # Not known which service: a bridge that runs beside the usual folder still counts, and
        # `unreadable_node_line` says that the rest is not known.
        state_dir = state or node_dir / "node"
        return TelegramBridgeSidecar.has_configured_token(
            data_dir, (node_dir, Path.home())
        ) and bool(TelegramBridgeSidecar.sidecar_running_in_state(state_dir, SIDECAR_ID))

    @classmethod
    def _chat_file(cls, name: str) -> dict[str, Any]:
        """One of the messenger bridge's JSON files in `$CODEX_HOME/chat`; empty when absent or unreadable."""
        from dreamference.runner.codex_installer import CodexInstaller

        try:
            with Path(str(Path(CodexInstaller.home_dir(), "chat", name))).open(
                encoding="utf-8"
            ) as handle:
                value = json.load(handle)
        except (OSError, ValueError):
            return {}
        return value if isinstance(value, dict) else {}

    # Where systemd keeps the enablement links of system units; class attributes so tests can
    # point them at scratch folders without touching `/etc` or `/run`.
    SYSTEMD_SYSTEM_DIR: str = "/etc/systemd/system"
    SYSTEMD_RUNTIME_DIR: str = "/run/systemd/system"

    @classmethod
    def _signal_instances(cls) -> list[str]:
        """The further Signal bridges with an enablement link (`<target>.wants/ragon-signal@<name>.service`).

        Returns:
            List[str]: Their names, sorted, each once.
        """
        names = set()
        try:
            targets = [
                entry
                for entry in (p.name for p in Path(cls.SYSTEMD_SYSTEM_DIR).iterdir())
                if entry.endswith(".wants")
            ]
        except OSError:
            return []
        for target in targets:
            try:
                links = [p.name for p in Path(cls.SYSTEMD_SYSTEM_DIR, target).iterdir()]
            except OSError:
                continue
            for link in links:
                if link.startswith(SIGNAL_INSTANCE_PREFIX) and link.endswith(
                    SIGNAL_INSTANCE_SUFFIX
                ):
                    name = link[len(SIGNAL_INSTANCE_PREFIX) : -len(SIGNAL_INSTANCE_SUFFIX)]
                    if name:
                        names.add(name)
        return sorted(names)

    @classmethod
    def discord_hosts(cls) -> tuple[str, ...]:
        """The host names the Discord bridge may resolve: `DISCORD_HOSTS` while it is on, else none.

        Returns:
            Tuple[str, ...]: The allowed names; empty on a secondary node, when the chat unit is
                not enabled, or when no Discord token is set up.
        """
        from dreamference.node.node_settings import ROLE_SECONDARY, NodeSettings

        if (
            NodeSettings.role() != ROLE_SECONDARY
            and shutil.which("systemctl") is not None
            and cls._unit_enabled(CHAT_UNIT, user=True)
            and cls._chat_file("discord.json").get("token")
        ):
            return DISCORD_HOSTS
        return ()

    @classmethod
    def _extract_signal_instance(cls, token: str) -> str | None:
        """Extracts `<name>` from `ragon-signal@<name>.service`, ignoring bare `ragon-signal@.service`."""
        cleaned = token.strip()
        if not (
            cleaned.startswith(SIGNAL_INSTANCE_PREFIX) and cleaned.endswith(SIGNAL_INSTANCE_SUFFIX)
        ):
            return None
        name = cleaned[len(SIGNAL_INSTANCE_PREFIX) : -len(SIGNAL_INSTANCE_SUFFIX)]
        return name if name else None

    @classmethod
    def _dir_signal_instances(cls, root: str) -> set[str]:
        """Finds `ragon-signal@<name>.service` links in `.wants` and `.requires` under `root`."""
        try:
            subdirs = [
                entry
                for entry in Path(root).iterdir()
                if entry.name.endswith((".wants", ".requires"))
            ]
        except OSError:
            return set()
        found: set[str] = set()
        for subdir in subdirs:
            try:
                entries = [entry.name for entry in subdir.iterdir()]
            except OSError:
                continue
            for entry in entries:
                name = cls._extract_signal_instance(entry)
                if name is not None:
                    found.add(name)
        return found

    @classmethod
    def _systemd_signal_instances(cls) -> list[str]:
        """Enumerates candidate `ragon-signal@<name>.service` instances from systemd and link dirs."""
        names = cls._dir_signal_instances(cls.SYSTEMD_SYSTEM_DIR) | cls._dir_signal_instances(
            cls.SYSTEMD_RUNTIME_DIR
        )
        pattern = f"{SIGNAL_INSTANCE_PREFIX}*{SIGNAL_INSTANCE_SUFFIX}"
        for subcmd in (
            ["systemctl", "list-units", "--all", "--plain", "--no-legend", "--no-pager", pattern],
            ["systemctl", "list-unit-files", "--no-legend", "--no-pager", pattern],
            [
                "systemctl",
                "list-dependencies",
                "--plain",
                "--no-pager",
                "multi-user.target",
                "default.target",
            ],
        ):
            result = subprocess.run(subcmd, capture_output=True, text=True)
            for line in (result.stdout or "").splitlines():
                first = line.strip().split(" ", 1)[0]
                name = cls._extract_signal_instance(first)
                if name is not None:
                    names.add(name)
        return sorted(names)

    @classmethod
    def secondary_bridge_problems(cls) -> list[str]:
        """Failure lines for phone bridge units enabled on a secondary node (BRIDGES_ON_PRIMARY §7.1).

        Returns:
            list[str]: One failure line per enabled bridge unit on a secondary; empty otherwise.
        """
        from dreamference.node.node_settings import ROLE_SECONDARY, NodeSettings

        if NodeSettings.role() != ROLE_SECONDARY or shutil.which("systemctl") is None:
            return []
        units: list[str] = []
        if cls._unit_enabled(SIGNAL_UNIT, user=False):
            units.append(SIGNAL_UNIT)
        for name in cls._systemd_signal_instances():
            unit = f"{SIGNAL_INSTANCE_PREFIX}{name}{SIGNAL_INSTANCE_SUFFIX}"
            if cls._unit_enabled(unit, user=False):
                units.append(unit)
        if cls._unit_enabled(CHAT_UNIT, user=True):
            units.append(CHAT_UNIT)
        if cls._unit_enabled(MATRIX_PROXY_UNIT, user=True):
            units.append(MATRIX_PROXY_UNIT)
        if not units:
            return []
        primary = NodeSettings.primary_name()
        return [
            f"Phone bridge {unit} is on, but this node is a secondary; "
            f"phone bridges run only on the primary {primary}."
            for unit in units
        ]

    @staticmethod
    def _telegram_line(supervised: bool = False) -> str:
        if supervised:
            return (
                "Telegram bridge enabled (supervised `bridge-telegram` sidecar): it connects to Telegram's Bot "
                "API, outside this trace. "
                "`ragon chat telegram off` turns it off."
            )
        return (
            f"Telegram bridge enabled ({CHAT_UNIT}): `ragon chat serve` connects to Telegram's Bot "
            f"API, outside this trace. "
            "`ragon chat telegram off` or `ragon chat stop` turns it off."
        )

    @classmethod
    def _telegram_exceptions(cls) -> list[str]:
        """Telegram lines, each bridge judged by its own configuration.

        The user unit by the chat folder, the supervised sidecar by the node's secret and its
        running state.
        """
        lines: list[str] = []
        if cls._unit_enabled(CHAT_UNIT, user=True) and cls.telegram_configured(include_node=False):
            lines.append(cls._telegram_line())
        if cls.supervised_telegram_running():
            lines.append(cls._telegram_line(supervised=True))
        return lines

    @classmethod
    def _bridge_exceptions(cls) -> list[str]:
        """Declared exceptions for phone bridges enabled on a primary or single node."""
        from dreamference.node.node_settings import ROLE_SECONDARY, NodeSettings
        from dreamference.runner.codex_installer import CodexInstaller

        if NodeSettings.role() == ROLE_SECONDARY:
            return []
        lines: list[str] = []
        if cls._unit_enabled(SIGNAL_UNIT, user=False):
            lines.append(
                f"Signal bridge enabled ({SIGNAL_UNIT}): signal-cli connects to Signal's servers, outside this trace. "
                "`ragon signal remove` turns it off."
            )
        for name in cls._signal_instances():
            unit = f"{SIGNAL_INSTANCE_PREFIX}{name}{SIGNAL_INSTANCE_SUFFIX}"
            if cls._unit_enabled(unit, user=False):
                lines.append(
                    f"Signal bridge `{name}` enabled ({unit}): signal-cli connects to Signal's servers, "
                    f"outside this trace. "
                    f"`ragon signal remove --name {name}` turns it off."
                )
        lines.extend(cls._telegram_exceptions())
        if cls._unit_enabled(CHAT_UNIT, user=True) and cls._chat_file("discord.json").get("token"):
            lines.append(
                f"Discord bridge enabled ({CHAT_UNIT}): `ragon chat serve` connects to "
                "Discord's Gateway and API, outside this trace; its hosts are the only names an audit then allows "
                f"({', '.join(DISCORD_HOSTS)}). "
                "`ragon chat discord off` or `ragon chat stop` turns it off."
            )
        for config_file, line in KAKAO_WECHAT_EXCEPTIONS:
            if (
                cls._unit_enabled(CHAT_UNIT, user=True)
                and cls._chat_file(config_file).get("enabled") is True
            ):
                lines.append(line)
        if cls._unit_enabled(MATRIX_PROXY_UNIT, user=True):
            push = bool(cls._chat_file(MATRIX_ADMIN_FILE).get("push"))
            unread = cls._first_unread([Path(CodexInstaller.home_dir(), "chat", MATRIX_ADMIN_FILE)])
            lines.append(
                "Matrix homeserver enabled (`ragon-admin matrix`): offered to your tailnet by `tailscale serve`"
                + (
                    "; push is on, so push notifications (event ids, no text) can leave this machine"
                    if push
                    else "; whether push is on is not known"
                    if unread
                    else ", with no route out"
                )
                + ". `ragon-admin matrix stop` turns it off."
            )
        return lines

    @staticmethod
    def _public_web_exceptions() -> list[str]:
        """The public page's ACME exchange (PUBLIC_WEB PW-27) and its route's tunnel (PW-8).

        Returns:
            List[str]: The exchange while `web-public.toml` says the page is on (not when the file cannot
            be read: nothing is claimed that cannot be checked), and the tunnel whenever its unit is
            installed, also when a page that is off left it behind.
        """
        from dreamference.remote.remote_public_route_error import PublicRouteError
        from dreamference.remote.remote_public_web_settings import PublicWebSettings
        from dreamference.remote.remote_public_web_timer import PublicWebTimer
        from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel

        try:
            current = PublicWebSettings().read()
        except PublicRouteError:
            current = None
        tunnel: list[str] = []
        try:
            tunnelled = PublicWebTunnel.enabled()
        except PermissionError:
            tunnelled = False  # `_unread_lines` says so.
        if tunnelled:
            left = (
                "" if current else "; the page is off, `ragon-admin web public disable` removes it"
            )
            tunnel = [
                f"Public page's route: {PublicWebTunnel.name()} keeps one ssh connection to your box, "
                f"outside this trace; closed and removed at `/airgapped on`{left}."
            ]
        if current is None:
            return tunnel
        name, staging = current
        authority = "Let's Encrypt's staging service" if staging else "Let's Encrypt"
        return [
            f"Public page enabled ({name}): `ragon-admin web public enable` and the renewal timer "
            f"({PublicWebTimer.name()}) reach {authority} to obtain and renew its certificate, "
            "one declared outbound connection, outside this trace; refused at `/airgapped on`. "
            "Before that they ask the name's DNS servers for its CAA records (TCP port 53). "
            "`ragon-admin web public status` shows it.",
            *tunnel,
        ]

    @classmethod
    def declared_exceptions(cls) -> list[str]:
        """Name what the user turned on that reaches outside this machine by design.

        No traced session shows it: the messenger bridges, each off until its own command turns it on
        (SIGNAL §10, CHAT §10). Off, none of them is named and none adds a destination to the trace.

        - Signal: the system unit `ragon-signal.service` (`ragon signal setup`), and one line
          for each further bridge, `ragon-signal@<name>.service` (`ragon signal setup --name`,
          SIGNAL §18); signal-cli connects to Signal's servers.
        - The chat bridge: the user unit `ragon-chat.service` (`ragon chat start`) with a
          Telegram bot set up (`ragon chat telegram setup`) connects to Telegram's Bot API; with a
          Discord bot set up (`ragon chat discord setup`), to Discord's Gateway and API.
        - The Matrix homeserver (`ragon-admin matrix start`): its loopback proxy socket is enabled
          and `tailscale serve` offers it to the user's tailnet; with push on, push notifications
          can leave the machine.
        - Remote access (`ragon-admin remote setup`, REMOTE_ACCESS §6): the user unit
          `ragon-remote-tunnel.service` keeps an SSH tunnel to the box, and NetBird's client
          reaches the box's relay and the peers.
        - Session placement (`placement.json` in the gate's state folder): the gate dials the other
          nodes on the local network or the overlay.
        - Phone notifications (`[features] remote_sessions`, the phone page): the web server sends
          Web Push messages to the push service of each browser that switched them on.

        Returns:
            List[str]: One line per enabled exception; empty when there is none.
        """
        if shutil.which("systemctl") is None:
            # No systemd (Windows, macOS): a supervised node's running Telegram bridge still counts.
            telegram = cls.supervised_telegram_running()
            supervised = [cls._telegram_line(supervised=True)] if telegram else []
            return supervised + cls._unread_lines() + cls.node_lines() + cls.phone_push_lines()
        lines = cls._bridge_exceptions() + cls._unread_lines()
        if cls._unit_enabled(REMOTE_TUNNEL_UNIT, user=True):
            from dreamference.remote.remote_settings import RemoteSettings

            record = RemoteSettings.read_or_log("The audit cannot name the box.")
            box = (record or {}).get("dns_name", "the box")
            lines.append(
                f"Remote access enabled ({REMOTE_TUNNEL_UNIT}): the node keeps an SSH tunnel to {box}, "
                "and NetBird's client reaches its relay and the overlay's peers, outside this trace. "
                "`ragon-admin remote remove` turns it off."
            )
        lines += cls._public_web_exceptions()
        lines += cls.forge_lines()
        lines += cls.node_lines()
        lines += cls.phone_push_lines()
        return lines

    @classmethod
    def _unread_lines(cls) -> list[str]:
        """One line for each exception whose files this account may not read (#3479, #3651)."""
        node = cls.unreadable_node_line()
        lines = [node] if node else []
        for unknown, paths in cls._exception_files():
            refused = cls._first_unread(paths)
            if refused is not None:
                lines.append(
                    f"Not checked: this account could not read {refused}, so {unknown} is not known."
                )
        return lines

    @staticmethod
    def _first_unread(paths: list[Path]) -> Path | None:
        """The first of `paths` that is there, or may be, and cannot be read."""
        from dreamference.chat.telegram_bridge_sidecar import TelegramBridgeSidecar

        for path in paths:
            try:
                if TelegramBridgeSidecar.first_refused([path]) is not None:
                    return path
                if not path.exists() and not ConfigPathResolver.is_missing(path):
                    return path
            except OSError:
                return path
        return None

    @classmethod
    def _exception_files(cls) -> list[tuple[str, list[Path]]]:
        """What this user's declared exceptions are read from, outside a supervised node's folder.

        Only what is in use counts: a bridge whose unit is off sends nothing, whatever its file says.

        Returns:
            list[tuple[str, list[Path]]]: What stays unknown while one of the paths is refused, and
            the paths.
        """
        from dreamference.vllm_server.model_gate import GATE_DIR
        from dreamference.vllm_server.model_gate_placement import PLACEMENT_FILE, SETTINGS_FILE

        gate = Path(GATE_DIR)
        found = [
            ("whether sessions are placed on other nodes", [gate / PLACEMENT_FILE]),
            ("whether phone notifications are sent", cls._phone_push_files()),
        ]
        if cls._first_unread([gate / PLACEMENT_FILE]) is None and (gate / PLACEMENT_FILE).exists():
            found[0][1].append(gate / SETTINGS_FILE)
        if shutil.which("systemctl") is not None:
            found += cls._bridge_files() + cls._public_web_files() + cls._forge_files()
        elif cls._supervised_node_dir() is not None:
            found.append(("whether a Telegram bot is set up", cls._user_token_files()))
        return found

    @staticmethod
    def _user_token_files() -> list[Path]:
        from dreamference.chat.telegram_bridge_sidecar import TelegramBridgeSidecar
        from dreamference.runner.codex_installer import CodexInstaller

        return TelegramBridgeSidecar.secret_candidates(
            Path(CodexInstaller.home_dir(), "chat"), (Path.home(),)
        )

    @classmethod
    def _bridge_files(cls) -> list[tuple[str, list[Path]]]:
        """The messenger bridges' files, and the folders that say which Signal bridges are on."""
        from dreamference.node.node_settings import NodeSettings
        from dreamference.runner.codex_installer import CodexInstaller

        chat = Path(CodexInstaller.home_dir(), "chat")
        links: list[Path] = []
        for root in (Path(cls.SYSTEMD_SYSTEM_DIR), Path(cls.SYSTEMD_RUNTIME_DIR)):
            links.append(root)
            with contextlib.suppress(OSError):
                links += sorted(
                    p for p in root.iterdir() if p.name.endswith((".wants", ".requires"))
                )
        found = [
            ("whether this node may run phone bridges", [NodeSettings.path()]),
            ("whether further Signal bridges are on", links),
        ]
        if cls._unit_enabled(CHAT_UNIT, user=True):
            names = (
                "telegram.json",
                "discord.json",
                *(name for name, _ in KAKAO_WECHAT_EXCEPTIONS),
            )
            found.append(
                (
                    f"which messengers {CHAT_UNIT} connects to",
                    [*(chat / name for name in names), *cls._user_token_files()],
                )
            )
        if cls._unit_enabled(MATRIX_PROXY_UNIT, user=True):
            found.append(("whether the Matrix homeserver's push is on", [chat / MATRIX_ADMIN_FILE]))
        return found

    @staticmethod
    def _public_web_files() -> list[tuple[str, list[Path]]]:
        from dreamference.remote.remote_public_web_settings import PublicWebSettings
        from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel

        return [
            ("whether the public page is on", [PublicWebSettings().path]),
            ("whether the public page's route is open", [PublicWebTunnel.unit_path()]),
        ]

    @classmethod
    def _forge_files(cls) -> list[tuple[str, list[Path]]]:
        from dreamference.forge.forge_github_mirror import SETTINGS_NAME
        from dreamference.forge.forge_repositories import CONFIG_NAME
        from dreamference.forge.forge_settings import UNIT as FORGE_UNIT
        from dreamference.forge.forge_settings import ForgeSettings

        if not cls._unit_enabled(FORGE_UNIT, user=True):
            return []
        secrets = [ForgeSettings.secret_path(name) for name in (SETTINGS_NAME, CONFIG_NAME)]
        return [("where the forge's mirror pushes to", [ForgeSettings.state_path(), *secrets])]

    @staticmethod
    def _ragon_home() -> Path:
        return Path(os.environ.get("CODEX_HOME") or Path("~/.ragon").expanduser())

    @classmethod
    def _phone_push_files(cls) -> list[Path]:
        """The files that decide about Web Push and are not known to be missing.

        Without its key or the page the web server sends nothing, so nothing else has to be read.
        """
        from dreamference.chat.telegram_bridge_sidecar import TelegramBridgeSidecar

        home = cls._ragon_home()
        marks = [home / "web" / "phone-push-key", home / "web" / "phone-page"]
        there = [TelegramBridgeSidecar.node_probe(mark) for mark in marks]
        if False in there:
            return []
        unknown = [mark for mark, known in zip(marks, there, strict=True) if known is None]
        return [*unknown, home / "config.toml"]

    @classmethod
    def _with_unread_doubt(cls, verdict: EgressVerdict) -> EgressVerdict:
        """A pass is no pass while what an exception is read from could not be read."""
        lines = cls._unread_lines() if verdict.status == PASS else []
        return EgressVerdict(TRACE_FAILED, lines) if lines else verdict

    @classmethod
    def phone_push_lines(cls) -> list[str]:
        """Name the phone page's Web Push (SYNC §7.4, O6), sent by `ragon web` itself.

        The web server makes `phone-push-key` when a browser first asks for notifications, and sends
        nothing while the switch or the page is off. Which browsers asked is in its memory only.

        Returns:
            list[str]: One line while messages may be sent; empty otherwise.
        """
        home = cls._ragon_home()
        state = home / "web"
        try:
            if not ((state / "phone-push-key").is_file() and (state / "phone-page").is_file()):
                return []
        except PermissionError:
            return []  # `_unread_lines` says so.
        try:
            features = toml_reader.loads((home / "config.toml").read_text("utf-8")).get("features")
        except (OSError, ValueError):
            return []
        if not isinstance(features, dict) or features.get("remote_sessions") is not True:
            return []
        return [
            "Phone notifications enabled: `ragon web` sends encrypted messages without any session "
            "text to the push service of each browser that switched them on (Google, Mozilla, Apple "
            "or Microsoft), outside this trace; refused at `/airgapped on`. `ragon web phone off` "
            "turns them off."
        ]

    @classmethod
    def node_lines(cls) -> list[str]:
        """Name the nodes the gate dials to place sessions (REMOTE_SESSIONS §7.2, owner answer 10).

        A primary dials its secondaries and a secondary its primary, from the gate's own process,
        so no traced session shows it. A file the gate cannot use places nothing and dials nobody.

        Returns:
            list[str]: One line per node dialled; empty without placement.
        """
        from dreamference.vllm_server.model_gate import GATE_DIR
        from dreamference.vllm_server.model_gate_placement import GatePlacement

        config = GatePlacement(str(GATE_DIR)).config()
        if config is None:
            return []
        targets = [peer.target for peer in config.peers.values()]
        if config.primary is not None:
            targets.append(config.primary)
        return [cls._node_line(target) for target in targets]

    @classmethod
    def _node_line(cls, target: "Target") -> str:
        """The line for one node: allowed at a local address, unchecked by name, else not allowed."""
        from dreamference.vllm_server.model_gate_placement import is_local_address

        where = f"node {target.node_id} at {target.host}:{target.port}"
        removal = "Removing `placement.json` from the gate's state folder turns it off."
        if is_local_address(target.host):
            return (
                f"Session placement enabled: the gate dials {where}, a local network or overlay "
                f"address, over TLS under that node's CA, outside this trace. {removal}"
            )
        try:
            ipaddress.ip_address(target.host.split("%", 1)[0])
        except ValueError:
            return (
                f"Session placement enabled: the gate dials {where} over TLS under that node's CA, "
                "outside this trace. This is a name, and this audit did not look it up: it is an "
                "allowed exception only while it resolves to local network or overlay addresses, "
                f"which the gate checks at each dial, refusing any other. {removal}"
            )
        return (
            f"Session placement names {where}, which is NOT on the local network or the overlay: "
            "this is not an allowed exception, and the gate refuses to dial it."
        )

    @classmethod
    def _say_declared(cls, cluster: ClusterConnections) -> None:
        """Prints the cluster's own connections and what the user turned on."""
        for line in cluster.lines():
            _say(f"{INFO}  {line}")
        for exception in cls.declared_exceptions():
            _say(f"{INFO}  Declared exception: {exception}")

    @classmethod
    def forge_lines(cls) -> list[str]:
        """Name the node's forge (FORGEJO §5.4) and every destination its outbound mirror sends to.

        Returns:
            List[str]: One line when the forge's unit is enabled; empty otherwise.
        """
        from dreamference.forge.forge_settings import UNIT as FORGE_UNIT

        if not cls._unit_enabled(FORGE_UNIT, user=True):
            return []
        from dreamference.forge.forge_github_mirror import ForgeGithubMirror
        from dreamference.forge.forge_settings import ROLE_RECORD, ForgeSettings

        role = ForgeSettings.role() or "not set up"
        destinations = (
            ForgeGithubMirror.destinations() if ForgeGithubMirror.settings()["enabled"] else []
        )
        if role != ROLE_RECORD:
            destinations = []
        where = (
            "its GitHub mirror pushes to "
            + ", ".join(destinations)
            + (" (stopped: /airgapped is on)" if ForgeGithubMirror.airgapped() else "")
            if destinations
            else "where its mirror pushes to is not known"
            if any(cls._first_unread(paths) for _, paths in cls._forge_files())
            else "no outbound mirror is configured, so it reaches nothing outside the LAN"
        )
        return [
            f"Forge enabled ({FORGE_UNIT}, {role}): Forgejo serves the LAN only (browsers through `ragon web`'s "
            f"`/forge/`, which reaches it on loopback); {where}, outside this trace. "
            "`ragon-admin forge off` turns it off."
        ]

    @classmethod
    def render(
        cls,
        trace: EgressTrace,
        verdict: EgressVerdict,
        allowed: dict[int, str],
        node: frozenset[str] = frozenset(),
    ) -> list[str]:
        """Renders the report: the verdict and anything unexpected first, then everything seen.

        Args:
            trace (EgressTrace): What the session did.
            verdict (EgressVerdict): The verdict.
            allowed (Dict[int, str]): The allowed loopback ports.
            node (FrozenSet[str]): `addr:port` destinations of the node's gate off this machine,
                which are allowed (`audit egress --ide`).

        Returns:
            List[str]: The lines to print.
        """
        mark = {PASS: "✅", FAIL: "❌"}.get(verdict.status, "⚠️ ")
        lines = [f"{mark} Egress audit: {verdict.status}"]
        lines += [f"   - {problem}" for problem in verdict.problems]
        lines.append("Network destinations:")
        if not trace.destinations:
            lines.append("   none")
        for target, count in sorted(trace.destinations.items()):
            port = int(target.rpartition(":")[2])
            address = target.rpartition(":")[0].strip("[]")
            if target in node:
                label = "the node's gate"
            elif StraceParser.is_loopback(address):
                label = allowed.get(port, "not on the allowlist")
            else:
                label = "not on this machine"
            lines.append(f"   {target:<24} {count:>4}x  {label}")
        lookups = (
            ", ".join(
                f"{target} ({count}x)" for target, count in sorted(trace.route_lookups.items())
            )
            or "none"
        )
        lines.append(f"Route lookups (UDP connect, nothing sent): {lookups}")
        names = (
            ", ".join(f"{name} ({count}x)" for name, count in sorted(trace.dns_names.items()))
            or "none"
        )
        lines.append(f"DNS queries: {names}")
        sockets = ", ".join(sorted(trace.unix_sockets)) or "none"
        lines.append(f"Unix sockets: {sockets}")
        programs = ", ".join(
            f"{name} ({count})"
            for name, count in sorted(trace.processes.items(), key=lambda item: (-item[1], item[0]))
        )
        lines.append(f"Processes started: {programs or 'none'}")
        lines.append(f"Networked git commands: {'; '.join(trace.networked_git) or 'none'}")
        return lines

    @classmethod
    def build_identity(cls, ragon_bin: str) -> dict[str, Any]:
        """Says which build was audited, so two audits can be compared across builds.

        Args:
            ragon_bin (str): The `ragon` executable.

        Returns:
            Dict[str, Any]: `ragon --version`, the traced binary's path and hash, the Codex tag,
            the build key when the traced binary is the installed one, whether that build matches
            this checkout, and each patch's hash only when it does.
        """
        from dreamference.runner.codex_branded_builder import (
            BUILD_STAMP_NAME,
            CODEX_RELEASE_TAG,
            INSTALL_DIR,
            CodexBrandedBuilder,
        )

        try:
            version = subprocess.run(
                [ragon_bin, "--version"], capture_output=True, text=True, timeout=30
            ).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            version = ""
        binary = os.path.realpath(ragon_bin)
        binary_sha256 = None
        if Path(binary).is_file():
            digest = hashlib.sha256()
            with Path(binary).open("rb") as handle:
                for block in iter(lambda: handle.read(1 << 20), b""):
                    digest.update(block)
            binary_sha256 = digest.hexdigest()
        # The stamp describes the installed binary only: a scratch build traced with --ragon-bin
        # (a build without one patch, say) has none, and must not be credited with the installed one's.
        build_key = ""
        stamp = str(Path(INSTALL_DIR, BUILD_STAMP_NAME))
        if (
            binary == os.path.realpath(CodexBrandedBuilder.executable_path())
            and Path(stamp).is_file()
        ):
            with Path(stamp).open() as handle:
                build_key = handle.read().strip()
        matches = bool(build_key) and build_key == CodexBrandedBuilder.build_key()
        patches: dict[str, str] | None = None
        if matches:
            patches = {}
            for path in CodexBrandedBuilder.patches():
                with Path(path).open("rb") as handle:
                    patches[Path(path).name] = hashlib.sha256(handle.read()).hexdigest()
        return {
            "ragon_version": version,
            "ragon_bin": binary,
            "ragon_sha256": binary_sha256,
            "codex_tag": CODEX_RELEASE_TAG,
            "build_key": build_key,
            "build_matches_checkout": matches,
            # The checkout's patch hashes, recorded only when they are known to be the traced
            # binary's; otherwise None, and `ragon_sha256` is what identifies the build.
            "patches": patches,
        }

    @classmethod
    def run(
        cls,
        prompt: str | None = None,
        write_json: bool = False,
        ragon_bin: str | None = None,
        vllm_host: str | None = None,
        tui: bool = False,
        app: bool = False,
        app_bin: str | None = None,
        web: bool = False,
        compat: bool = False,
    ) -> int:
        """Runs the audit and prints its report.

        Args:
            prompt (Optional[str]): The prompt for the traced session; a one-word reply by default.
            write_json (bool): Also write the full result to
                `$CODEX_HOME/audit/<timestamp>-<session>.json`, the session being `exec`, `tui`,
                `app`, `web`, `docs`, `sync`, `claude` or `ide`.
            tui (bool): Trace the full-screen interface on a pseudo-terminal instead of
                `ragon exec`. Codex starts things there that `exec` never does.
            app (bool): Trace the desktop app in its hidden audit session instead (needs a
                display: `DISPLAY`, or `xvfb-run`; Electron's headless platform crashes here).
            web (bool): Trace `ragon web serve` answering one Ask thread instead.
            compat (bool): Trace the compatibility mode's print mode instead (CompatPrintSession).
            ragon_bin (Optional[str]): The `ragon` executable; the installed build by default.
            vllm_host (Optional[str]): The model server; the configured one by default.
            app_bin (Optional[str]): The desktop app; the packaged or installed one by default.

        Returns:
            int: 0 on a pass, 1 on an unexpected destination, 2 when the trace itself failed.
        """
        from dreamference.runner.codex_installer import CodexInstaller

        if shutil.which("strace") is None:
            _say("⚠️  Egress audit: trace failed")
            _say("   - strace is not installed: sudo apt-get install strace")
            return 2
        ragon_bin = ragon_bin or CodexInstaller.get_codex_executable()
        if not ragon_bin:
            _say("⚠️  Egress audit: trace failed")
            _say("   - ragon is not built: run `ragon-admin codex build` first.")
            return 2
        session = APP if app else WEB if web else TUI if tui else CLAUDE if compat else EXEC
        if app:
            app_bin = app_bin or cls.app_executable()
            if not app_bin:
                _say("⚠️  Egress audit: trace failed")
                _say(
                    "   - the desktop app is not built: run `ragon-admin desktop build`, or install its .deb."
                )
                return 2
            if not (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
                _say("⚠️  Egress audit: trace failed")
                _say(
                    "   - the desktop app needs a display: set DISPLAY, or run this under xvfb-run."
                )
                return 2
        missing = TuiSession.missing_modules() if tui else []
        if missing:
            _say("⚠️  Egress audit: trace failed")
            _say(
                f"   - --tui drives the interface with {' and '.join(missing)}, which this environment lacks: "
                f"{sys.executable} -m pip install {' '.join(missing)}"
            )
            return 2
        if vllm_host is None:
            from dreamference.config import DreamferenceConfig

            vllm_host = DreamferenceConfig().vllm_host
        allowed = cls.allowed_ports(vllm_host, session)
        _say(
            f"🚀 Tracing one {SESSION_NAMES[session]} against {vllm_host} (throwaway repository and CODEX_HOME)..."
        )
        work_dir = tempfile.mkdtemp(prefix="ragon-audit-")
        page = PreviewPage() if app else None
        try:
            if page:
                # The app session also opens the audit's page in a preview tab; only that page's port is added.
                page.start()
                cls.preview_url = page.url
                allowed = {**allowed, page.port: "the audit's preview page"}
            with ClusterConnections() as cluster:
                trace, replied, _ = cls.trace_session(
                    ragon_bin, vllm_host, prompt or DEFAULT_PROMPT, work_dir, session, app_bin
                )
            verdict = cluster.apply(cls.judge(trace, allowed, replied, cls.discord_hosts()))
            if page and verdict.status == PASS and not page.loaded():
                verdict = EgressVerdict(
                    TRACE_FAILED,
                    [
                        "the preview tab never loaded the audit's page, so its rules were not exercised"
                    ],
                )
            if page:
                _say(
                    f"{INFO}  Preview tab: the audit's page {'loaded and ran' if page.loaded() else 'did not load'}; "
                    "it reached for example.com, .org and .net by picture, script, stylesheet, fetch, "
                    "prefetch hints and a link"
                )
            traced = verdict
            verdict = cls._with_unread_doubt(verdict)
            for line in cls.render(trace, verdict, allowed):
                _say(line)
            cls._say_declared(cluster)
            if web:
                _say(f"{INFO}  Image search turn: {cls.image_turn}")
            if traced.status == TRACE_FAILED:
                if tui and cls.tui_stage == TUI_STAGE_COMPOSER:
                    _say("💡 The interface opened and took the prompt, but no reply was recorded.")
                if app:
                    _say(
                        "💡 The app did not run its audit session to the end: start it by hand on this "
                        "display to see why."
                    )
                _say(
                    f"💡 The session needs the model server at {vllm_host}: `ragon-admin server start`."
                )
            if write_json:
                identity = cls.build_identity(ragon_bin) | cluster.record()
                _say(
                    f"💡 Full result: {cls.write_result(trace, verdict, allowed, identity, session)}"
                )
        finally:
            if page:
                page.stop()
                cls.preview_url = None
            _remove_work_dir(work_dir)
        return verdict.exit_code

    @classmethod
    def run_ide(
        cls,
        prompt: str | None = None,
        write_json: bool = False,
        ragon_bin: str | None = None,
        vllm_host: str | None = None,
    ) -> int:
        """`audit egress --ide`: the headless editor with the Ragon extension, judged in its scope.

        Only the extension host and what it started are judged (IdeEditorSession); every other
        destination of the editor is listed, not judged. Allowed: the loopback ports of the
        `exec` session and the node's gate at its exact address and port. A trace that does not
        show the extension starting `ragon` proves nothing and fails as unproven.

        Args:
            prompt (Optional[str]): The message sent from the panel; a one-word reply by default.
            write_json (bool): Also write the full result under `$CODEX_HOME/audit/`.
            ragon_bin (Optional[str]): The `ragon` executable the extension is pointed at; the
                installed build by default.
            vllm_host (Optional[str]): The model server, which is the node; the configured one
                by default.

        Returns:
            int: 0 on a pass, 1 on an unexpected destination, 2 when the trace itself failed.
        """
        from dreamference.runner.codex_installer import CodexInstaller

        ragon_bin = ragon_bin or CodexInstaller.get_codex_executable()
        missing = IdeEditorSession.missing(ragon_bin)
        if missing:
            _say("⚠️  Egress audit: trace failed")
            _say(f"   - {missing}")
            return VERDICT_UNPROVEN
        if vllm_host is None:
            from dreamference.config import DreamferenceConfig

            vllm_host = DreamferenceConfig().vllm_host
        allowed = cls.allowed_ports(vllm_host, IDE)
        node = IdeEditorSession.node_destinations(vllm_host)
        _say(
            f"🚀 Tracing one {SESSION_NAMES[IDE]} against {vllm_host} "
            "(throwaway repository, CODEX_HOME and editor profile)..."
        )
        work_dir = tempfile.mkdtemp(prefix="ragon-audit-")
        try:
            repo, _, env = cls.prepare_session(work_dir, vllm_host)
            scratch_home = Path(work_dir, "home-dir")
            scratch_home.mkdir(parents=True)
            env["HOME"] = str(scratch_home)
            trace_path = Path(work_dir, "trace.txt")
            strace = cls.strace_command(str(trace_path), f"{TRACED_SYSCALLS},{CREATION_SYSCALLS}")
            # `--pidns-translation` gives strace's own id for sandboxed helpers; `abbrev=!execve`
            # keeps the editor utility's environment so the extension host's role is in the trace.
            strace[1:1] = ["--pidns-translation", "-e", "abbrev=!execve"]
            with ClusterConnections() as cluster:
                replied, reported = IdeEditorSession.run(
                    strace,
                    env,
                    work_dir,
                    repo,
                    str(ragon_bin),
                    prompt or DEFAULT_PROMPT,
                )
            raw = trace_path.read_text(errors="replace") if trace_path.is_file() else ""
            kept, rest, ragon_part, unscoped = IdeEditorSession.scoped(
                raw, str(ragon_bin), reported, IdeEditorSession.editor_of(work_dir)
            )
            trace = StraceParser.parse(kept)
            outside = StraceParser.parse(rest)
            if unscoped:
                bridge_problems = cls.secondary_bridge_problems()
                status = FAIL if bridge_problems else TRACE_FAILED
                verdict = EgressVerdict(status, [*bridge_problems, unscoped])
            else:
                verdict = cls.judge(trace, allowed, replied, remote_allowed=node)
            if (
                not unscoped
                and verdict.status == PASS
                and not IdeEditorSession.reached_model(
                    StraceParser.parse(ragon_part), vllm_host, node
                )
            ):
                verdict = EgressVerdict(
                    TRACE_FAILED, ["the extension's `ragon` never reached the model server"]
                )
            traced = cluster.apply(verdict)
            verdict = cls._with_unread_doubt(traced)
            for line in cls.render(trace, verdict, allowed, node):
                _say(line)
            _say(f"{INFO}  {IdeEditorSession.outside_line(outside)}")
            cls._say_declared(cluster)
            if traced.status == TRACE_FAILED:
                _say(
                    f"💡 The session needs the model server at {vllm_host}: `ragon-admin server start`."
                )
            if write_json:
                path = cls.write_result(
                    trace,
                    verdict,
                    allowed,
                    cls.build_identity(str(ragon_bin)) | cluster.record(),
                    IDE,
                )
                IdeEditorSession.annotate(path, node, outside)
                _say(f"💡 Full result: {path}")
        finally:
            _remove_work_dir(work_dir)
        return verdict.exit_code

    @classmethod
    def after_build(cls, vllm_host: str | None = None, ragon_bin: str | None = None) -> int | None:
        """The audit `ragon-admin codex build` runs once it has installed a new `ragon` (§2).

        A Codex bump is when a new channel would appear, and nobody remembers to re-run a trace by
        hand. Both kinds of session are traced, `exec` and then the interface, and the compatibility
        mode's print session when the user's sessions start in that mode; each result is written
        under `$CODEX_HOME/audit/`.

        It never fails the build: the binary is installed either way, and the verdict is what
        the user reads. Without a model server it does not wait for one; it says how to run the
        audit later.

        Args:
            vllm_host (Optional[str]): The model server; the configured one by default.
            ragon_bin (Optional[str]): The `ragon` executable; the installed build by default.

        Returns:
            Optional[int]: The worst exit code of the sessions traced (0 pass, 1 unexpected
            destination, 2 trace failed), or None when the audit was skipped.
        """
        later = "run `ragon-admin audit egress` and `ragon-admin audit egress --tui` to check this build"
        try:
            if vllm_host is None:
                from dreamference.config import DreamferenceConfig

                vllm_host = DreamferenceConfig().vllm_host
            if shutil.which("strace") is None:
                _say(
                    f"💡 Egress audit skipped: strace is not installed (sudo apt-get install strace); then {later}."
                )
                return None
            from dreamference.night_shift import NightShiftHost

            if NightShiftHost.served_model(vllm_host, timeout=3.0) is None:
                _say(
                    f"💡 Egress audit skipped: the model server at {vllm_host} is not answering. "
                    f"After `ragon-admin server start`, {later}."
                )
                return None
            _say("🔎 Auditing what the new build does on the network...")
            codes = [cls.run(write_json=True, ragon_bin=ragon_bin, vllm_host=vllm_host)]
            if TuiSession.missing_modules():
                _say(
                    "💡 The full-screen interface was not traced (pexpect and pyte are not installed): "
                    "`ragon-admin audit egress --tui` says how to add them."
                )
            else:
                codes.append(
                    cls.run(write_json=True, ragon_bin=ragon_bin, vllm_host=vllm_host, tui=True)
                )
            # The compatibility mode too, when the user's new sessions start in it.
            codes += CompatPrintSession.after_build(
                lambda: cls.run(
                    write_json=True, ragon_bin=ragon_bin, vllm_host=vllm_host, compat=True
                )
            )
            worst = 1 if 1 in codes else max(codes)
            if worst == 1:
                _say(
                    "❌ This build reaches something it should not: see the destinations above. "
                    "The build is installed; do not use it for private work until that is explained."
                )
            elif worst == VERDICT_UNPROVEN:
                _say(f"⚠️  The audit could not show what this build does; {later}.")
            return worst
        except (
            Exception
        ) as error:  # An audit that breaks must not turn a good build into a failed one.
            _say(f"⚠️  Egress audit did not run ({error}); {later}.")
            return None

    @classmethod
    def write_result(
        cls,
        trace: EgressTrace,
        verdict: EgressVerdict,
        allowed: dict[int, str],
        identity: dict[str, Any],
        session: str = EXEC,
    ) -> str:
        """Writes the full result as JSON under `$CODEX_HOME/audit/`.

        Args:
            trace (EgressTrace): What the session did.
            verdict (EgressVerdict): The verdict.
            allowed (Dict[int, str]): The allowed loopback ports.
            identity (Dict[str, Any]): Which build was audited.
            session (str): `exec` or `tui`, the kind of session that was traced.

        Returns:
            str: The file written.
        """
        from dreamference.runner.codex_installer import CodexInstaller

        directory = str(Path(CodexInstaller.home_dir(), "audit"))
        Path(directory).mkdir(exist_ok=True, parents=True)
        now = datetime.datetime.now().astimezone()
        path = str(Path(directory, f"{now:%Y%m%d-%H%M%S}-{session}.json"))
        result = {
            "at": now.isoformat(timespec="seconds"),
            "session": session,
            "verdict": verdict.status,
            "problems": verdict.problems,
            "allowed_loopback_ports": {str(port): service for port, service in allowed.items()},
            **({"image_search_turn": cls.image_turn} if session == WEB else {}),
            **asdict(trace),
            **identity,
        }
        with Path(path).open("w") as handle:
            json.dump(result, handle, indent=2)
            handle.write("\n")
        return path
