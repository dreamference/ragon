"""The editor session of `ragon-admin audit egress --ide` (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §6, §9 T8).

This module provides the IdeEditorSession class. A headless editor of the VS Code family runs with
the Ragon extension loaded, under the audit's `strace`, and sends one message from the panel. The
extension host spawns its `ragon` child, which answers through the model server.

The trace covers every process the editor starts. Only the extension host and what it starts (the
`ragon` child and anything below it) are judged: the editor's own traffic is the editor's
business (§6). Its update checks, telemetry and extension gallery are switched off by the
settings written here. The webview's network is not in this scope; the bundle test (T4) proves it
has no `connect-src`.

The scope is computed from the trace itself. Every thread and process creation (`clone`,
`clone3`, `fork`, `vfork`) is traced as well, so each line's thread id is tied to the thread that
created it. The scope is the extension host's thread id and every thread and process descending
from it, so a name a thread-pool thread resolves stays in.

The headless run itself is row I12's runner script (`IDE_RUNNER`). The audit starts it under
`strace` with the environment named below and reads the result file it writes. Until that script
exists the audit says so and fails as unproven, never as a pass.
"""

import json
import os
import re
import shutil
import signal
import socket
import subprocess
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlparse

from dreamference.audit.egress_trace import EgressTrace
from dreamference.audit.strace_parser import StraceParser
from dreamference.config.ports import DEFAULT_MODEL_PORT

# The runner script, relative to the checkout (row I12 provides it). Its contract:
#   - it is started as `node <script>`, under the audit's strace, with the environment below;
#   - it opens the editor on IDE_ENV_WORKSPACE with --user-data-dir IDE_ENV_USER_DATA_DIR and
#     --extensions-dir IDE_ENV_EXTENSIONS_DIR, the extension loaded and `ragon.executable` set
#     to IDE_ENV_RAGON;
#   - it sends IDE_ENV_PROMPT from the panel, waits for the reply, closes the editor;
#   - it writes IDE_ENV_RESULT as JSON: {"replied": bool, "extension_host_pid": int} (the
#     extension host's `process.pid`; without it the scope cannot be shown and the run is
#     unproven);
#   - it exits 0 when it ran to the end. It downloads nothing while traced: the editor is
#     already on disk.
IDE_RUNNER: Final[str] = "ide/vscode/test/e2e/egress-run.mjs"
IDE_ENV_RAGON: Final[str] = "RAGON_IDE_AUDIT_RAGON"
IDE_ENV_WORKSPACE: Final[str] = "RAGON_IDE_AUDIT_WORKSPACE"
IDE_ENV_USER_DATA_DIR: Final[str] = "RAGON_IDE_AUDIT_USER_DATA_DIR"
IDE_ENV_EXTENSIONS_DIR: Final[str] = "RAGON_IDE_AUDIT_EXTENSIONS_DIR"
IDE_ENV_PROMPT: Final[str] = "RAGON_IDE_AUDIT_PROMPT"
IDE_ENV_RESULT: Final[str] = "RAGON_IDE_AUDIT_RESULT"

# The thread and process creations traced besides the audit's own syscalls.
CREATION_SYSCALLS: Final[str] = "clone,clone3,fork,vfork"

# The editor's user settings for the audited run: its update checks, telemetry, extension
# gallery and other online lookups off, so what remains is the extension's. Built-in extensions
# run in the same extension host, so their online lookups are switched off too.
EDITOR_SETTINGS: Final[dict[str, Any]] = {
    "telemetry.telemetryLevel": "off",
    "update.mode": "none",
    "update.showReleaseNotes": False,
    "extensions.autoCheckUpdates": False,
    "extensions.autoUpdate": False,
    "extensions.ignoreRecommendations": True,
    "workbench.enableExperiments": False,
    "workbench.settings.enableNaturalLanguageSearch": False,
    "workbench.startupEditor": "none",
    "chat.disableAIFeatures": True,
    "npm.fetchOnlinePackageInfo": False,
    "json.schemaDownload.enable": False,
    "typescript.disableAutomaticTypeAcquisition": True,
    "git.autofetch": False,
    "security.workspace.trust.enabled": False,
}

# How long the headless run may take, start to close.
IDE_SESSION_TIMEOUT_S: Final[int] = 300

URL_SCHEME_SEPARATOR: Final[str] = "://"
HTTPS_SCHEME: Final[str] = "https"
HTTPS_DEFAULT_PORT: Final[int] = 443
HTTP_DEFAULT_PORT: Final[int] = 80
# What a creation returns in the new child, which strace does not print for the parent.
IN_CHILD: Final[str] = "0"
THREAD_FLAG: Final[str] = "CLONE_THREAD"
UNFINISHED: Final[str] = "<unfinished ...>"
_TID: Final[str] = r"^(?:\[pid\s+(\d+)\]\s+|(\d+)\s+)"
# `1234 clone3({flags=…}, 88) = 1240`, or its start and its `<... clone3 resumed>` half.
CREATION_START: Final[re.Pattern] = re.compile(_TID + r"(?:clone3?|v?fork)\((.*)$")
CREATION_RESUMED: Final[re.Pattern] = re.compile(_TID + r"<\.\.\. (?:clone3?|v?fork) resumed>(.*)$")
CREATED: Final[re.Pattern] = re.compile(r"\)\s*=\s*(\d+)\s*$")
EXECVE_PATH: Final[re.Pattern] = re.compile(_TID + r'execve\("((?:[^"\\]|\\.)*)"(.*)$')
EXECVE_RESUMED: Final[re.Pattern] = re.compile(_TID + r"<\.\.\. execve resumed>(.*)$")
# An execve that succeeded: `= 0` at the end of its line.
SUCCEEDED: Final[re.Pattern] = re.compile(r"=\s*0\s*$")
ANY_TID: Final[re.Pattern] = re.compile(_TID)


class IdeEditorSession:
    """Runs the headless editor under strace and keeps the part of the trace the audit judges."""

    @classmethod
    def runner(cls) -> str | None:
        """The runner script of the checkout (row I12), or None when this tree has none.

        Returns:
            str | None: Its path.
        """
        from dreamference.runner.codex_branded_builder import REPO_ROOT, CodexBrandedBuilder

        if not CodexBrandedBuilder.has_source():
            return None
        path = Path(REPO_ROOT, IDE_RUNNER)
        return str(path) if path.is_file() else None

    @classmethod
    def missing(cls, ragon_bin: str | None) -> str | None:
        """What this machine lacks for the headless run, or None when nothing.

        Args:
            ragon_bin: The `ragon` executable, None when none is built.

        Returns:
            str | None: The line saying what is missing and how to get it.
        """
        if shutil.which("strace") is None:
            return "strace is not installed: sudo apt-get install strace"
        if not ragon_bin:
            return "ragon is not built: run `ragon-admin codex build` first."
        if cls.runner() is None:
            return f"the headless editor run is not in this tree ({IDE_RUNNER}): --ide needs a checkout that has it."
        if shutil.which("node") is None:
            return "node is not on PATH: the headless editor run needs it."
        if not (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
            return "the editor needs a display: set DISPLAY, or run this under xvfb-run."
        return None

    @classmethod
    def outside_line(cls, outside: EgressTrace) -> str:
        """The report line for what the editor's own processes did, listed and not judged.

        Args:
            outside: The parsed trace outside the scope.

        Returns:
            str: The line.
        """
        elsewhere = ", ".join(
            f"{target} ({count}x)" for target, count in sorted(outside.destinations.items())
        )
        names = ", ".join(f"{name} ({count}x)" for name, count in sorted(outside.dns_names.items()))
        return (
            "Outside the audit's scope (the editor's own processes, not judged): "
            f"destinations {elsewhere or 'none'}; DNS queries {names or 'none'}"
        )

    @classmethod
    def write_settings(cls, user_data_dir: str) -> str:
        """Write the editor's user settings for the audited run.

        Args:
            user_data_dir: The editor's throwaway user-data directory.

        Returns:
            str: The settings file written.
        """
        path = Path(user_data_dir, "User", "settings.json")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(EDITOR_SETTINGS, indent=2) + "\n", encoding="utf-8")
        return str(path)

    @classmethod
    def gate(cls, vllm_host: str) -> tuple[str, int]:
        """The configured model server's host and port.

        Args:
            vllm_host: The model server's base URL.

        Returns:
            tuple[str, int]: Host (empty when the URL names none) and port.
        """
        parsed = urlparse(vllm_host if URL_SCHEME_SEPARATOR in vllm_host else f"http://{vllm_host}")
        port = parsed.port or (
            HTTPS_DEFAULT_PORT if parsed.scheme == HTTPS_SCHEME else HTTP_DEFAULT_PORT
        )
        return parsed.hostname or "", port

    @classmethod
    def node_destinations(cls, vllm_host: str) -> frozenset[str]:
        """The node's gate as `addr:port` destinations, when it is off this machine.

        Only the exact address of the configured model server, on the gate's port (§6: the
        node's gate, `:8000`), is admitted; a model server configured on another port admits
        nothing off this machine. The name is resolved here, outside the trace; a lookup by
        the traced processes is still a finding, so a node named by a host name only passes
        when the name resolves without DNS (an address, or `/etc/hosts`). On loopback the port
        allowlist covers it.

        Args:
            vllm_host: The model server's base URL.

        Returns:
            frozenset[str]: The destinations, empty when the node is this machine, is not on
            the gate's port, or its name does not resolve.
        """
        host, port = cls.gate(vllm_host)
        if not host or port != DEFAULT_MODEL_PORT:
            return frozenset()
        try:
            infos = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
        except (OSError, UnicodeError):
            return frozenset()
        addresses = {str(info[4][0]) for info in infos}
        return frozenset(
            StraceParser.format_destination(address, port)
            for address in addresses
            if not StraceParser.is_loopback(address)
        )

    @classmethod
    def creations(cls, text: str) -> tuple[dict[str, tuple[str, bool]], set[str]]:
        """Every thread or process creation in the trace.

        Args:
            text: The raw trace.

        Returns:
            tuple[dict[str, tuple[str, bool]], set[str]]: The new thread id to the creating
            thread's id and whether it is a thread of the same process (`CLONE_THREAD`); and
            the ids created more than once (reused), whose lines cannot be placed.
        """
        created: dict[str, tuple[str, bool]] = {}
        reused: set[str] = set()
        pending: dict[str, str] = {}
        for raw in text.splitlines():
            line = raw.strip()
            resumed = CREATION_RESUMED.match(line)
            if resumed:
                tid = resumed.group(1) or resumed.group(2)
                call = pending.pop(tid, "") + resumed.group(3)
            else:
                start = CREATION_START.match(line)
                if not start:
                    continue
                tid = start.group(1) or start.group(2)
                call = start.group(3)
                if call.rstrip().endswith(UNFINISHED):
                    pending[tid] = call.rstrip()[: -len(UNFINISHED)]
                    continue
            child = CREATED.search(call)
            if child and child.group(1) != IN_CHILD:
                if child.group(1) in created:
                    reused.add(child.group(1))
                created[child.group(1)] = (tid, THREAD_FLAG in call)
        return created, reused

    @classmethod
    def ragon_threads(cls, text: str, ragon_bin: str) -> list[str]:
        """The thread ids that executed `ragon`, in trace order; a failed execve does not count.

        Args:
            text: The raw trace.
            ragon_bin: The `ragon` executable the extension was pointed at.

        Returns:
            list[str]: Thread ids, first one first, each once.
        """
        names = {ragon_bin, os.path.realpath(ragon_bin)}
        base = Path(ragon_bin).name
        found: list[str] = []
        pending: dict[str, bool] = {}
        for raw in text.splitlines():
            line = raw.strip()
            resumed = EXECVE_RESUMED.match(line)
            match = None if resumed else EXECVE_PATH.match(line)
            if resumed:
                tid = resumed.group(1) or resumed.group(2)
                ragon, rest = pending.pop(tid, False), resumed.group(3)
            elif match:
                tid = match.group(1) or match.group(2)
                ragon = match.group(3) in names or Path(match.group(3)).name == base
                rest = match.group(4)
                if rest.rstrip().endswith(UNFINISHED):
                    pending[tid] = ragon
                    continue
            else:
                continue
            if ragon and SUCCEEDED.search(rest) and tid not in found:
                found.append(tid)
        return found

    @classmethod
    def extension_host(
        cls, created: dict[str, tuple[str, bool]], ragon_tids: list[str]
    ) -> str | None:
        """The process that started the first `ragon`, found from the trace.

        It is the extension host, or a process below it (a shell the extension went through);
        the pid the runner reports must be it or above it.

        Args:
            created: `creations()` of the trace.
            ragon_tids: `ragon_threads()` of the trace.

        Returns:
            str | None: The main thread id of that process, or None when the trace does not show
            who started `ragon`.
        """
        if not ragon_tids or ragon_tids[0] not in created:
            return None
        parent = created[ragon_tids[0]][0]
        seen = {parent}
        while parent in created and created[parent][1]:
            parent = created[parent][0]
            if parent in seen:
                return None
            seen.add(parent)
        return parent

    @classmethod
    def scope(cls, root: str, created: dict[str, tuple[str, bool]]) -> set[str]:
        """The root thread and every thread and process descending from it.

        Args:
            root: The extension host's pid.
            created: `creations()` of the trace.

        Returns:
            set[str]: Thread ids in scope.
        """
        children: dict[str, list[str]] = {}
        for child, (parent, _) in created.items():
            children.setdefault(parent, []).append(child)
        inside = {root}
        queue = [root]
        while queue:
            for child in children.get(queue.pop(), []):
                if child not in inside:
                    inside.add(child)
                    queue.append(child)
        return inside

    @classmethod
    def split(cls, text: str, inside: set[str]) -> tuple[str, str]:
        """Split the trace into the lines in scope and the rest.

        A line without a thread id is kept in scope: what cannot be placed is judged.

        Args:
            text: The raw trace.
            inside: `scope()`.

        Returns:
            tuple[str, str]: The scoped trace and the trace outside the scope.
        """
        kept: list[str] = []
        rest: list[str] = []
        for raw in text.splitlines():
            tid = cls.thread_of(raw)
            (kept if tid is None or tid in inside else rest).append(raw)
        return "\n".join(kept) + "\n", "\n".join(rest) + "\n"

    @classmethod
    def scoped(
        cls, text: str, ragon_bin: str, reported_host: str | None
    ) -> tuple[str, str, str | None]:
        """Keep the extension host and what it started; say why when the trace cannot show it.

        The scope is the extension host the runner reported and everything below it; it must
        hold the process that started the first `ragon` (`extension_host()`). A thread the
        trace cannot tie to its first process (its creation was lost or happened in another
        pid namespace) is judged too: what cannot be placed is never left out.

        Args:
            text: The raw trace.
            ragon_bin: The `ragon` executable the extension was pointed at.
            reported_host: The extension host's pid from the runner's result.

        Returns:
            tuple[str, str, str | None]: The scoped trace, the trace outside the scope, and the
            reason the scope could not be found (None when it was).
        """
        created, reused = cls.creations(text)
        ragon_tids = cls.ragon_threads(text, ragon_bin)
        host = cls.extension_host(created, ragon_tids)
        reason = None
        if not reported_host:
            reason = (
                "the runner did not report the extension host's pid, so the scope cannot be shown"
            )
        elif reused:
            reason = f"thread id {min(reused)} was created twice in the trace, so the scope cannot be shown"
        elif not ragon_tids:
            reason = "the extension never started its `ragon` child"
        elif host is None:
            reason = "the trace does not show which process started `ragon`"
        if reason:
            return "", text, reason
        inside = cls.scope(str(reported_host), created)
        if host not in inside:
            return (
                "",
                text,
                (
                    f"the extension host the runner reported (pid {reported_host}) did not start `ragon`"
                ),
            )
        tids = [tid for tid in (cls.thread_of(line) for line in text.splitlines()) if tid]
        placed = cls.scope(tids[0], created) if tids else set()
        inside |= set(tids) - placed
        kept, rest = cls.split(text, inside)
        return kept, rest, None

    @classmethod
    def thread_of(cls, line: str) -> str | None:
        """The thread id a trace line starts with.

        Args:
            line: One line of the trace.

        Returns:
            str | None: The id, or None when the line has none.
        """
        match = ANY_TID.match(line.strip())
        return (match.group(1) or match.group(2)) if match else None

    @classmethod
    def reached_model(cls, trace: EgressTrace, vllm_host: str, node: frozenset[str]) -> bool:
        """Whether the judged processes reached the model server: a run that did not shows nothing.

        Args:
            trace: The scoped trace.
            vllm_host: The model server's base URL.
            node: `node_destinations()`.

        Returns:
            bool: True when a destination in scope is the node's gate or the model server's
            loopback port.
        """
        port = cls.gate(vllm_host)[1]
        for target in trace.destinations:
            address, _, target_port = target.rpartition(":")
            if target in node or (
                StraceParser.is_loopback(address.strip("[]")) and int(target_port) == port
            ):
                return True
        return False

    @classmethod
    def annotate(cls, path: str, node: frozenset[str], outside: EgressTrace) -> None:
        """Add the node's allowance and what stayed outside the scope to a written result.

        Args:
            path: The JSON result `write_result()` wrote.
            node: `node_destinations()`.
            outside: The parsed trace outside the scope.
        """
        result = json.loads(Path(path).read_text(encoding="utf-8"))
        result["node_gate_destinations"] = sorted(node)
        result["outside_scope"] = {
            "destinations": outside.destinations,
            "dns_names": outside.dns_names,
        }
        Path(path).write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")

    @classmethod
    def wait(cls, process: subprocess.Popen) -> int | None:
        """Wait for the run; past its time, stop its whole process group.

        Args:
            process: The runner, started in its own session.

        Returns:
            int | None: Its exit code, or None when it had to be stopped.
        """
        try:
            return process.wait(timeout=IDE_SESSION_TIMEOUT_S)
        except subprocess.TimeoutExpired:
            pass
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(process.pid, sig)
                process.wait(timeout=10)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                continue
            break
        return None

    @classmethod
    def run(
        cls,
        strace: list[str],
        env: dict[str, str],
        work_dir: str,
        repo: str,
        ragon_bin: str,
        prompt: str,
    ) -> tuple[bool, str | None]:
        """Start the runner script under strace and read its result (the seam row I12 fills).

        Args:
            strace: The strace command, ending with its `-o <trace>`.
            env: The session's environment (throwaway homes, the model server named).
            work_dir: The audit's scratch directory.
            repo: The throwaway repository the editor opens.
            ragon_bin: The `ragon` executable the extension is pointed at.
            prompt: The message sent from the panel.

        Returns:
            tuple[bool, str | None]: Whether the run replied and ran to its end, and the
            extension host's pid when the runner reported one.
        """
        script = cls.runner()
        node = shutil.which("node", path=env.get("PATH"))
        if script is None or node is None:
            return False, None
        user_data = str(Path(work_dir, "editor-user-data"))
        extensions = str(Path(work_dir, "editor-extensions"))
        Path(extensions).mkdir(parents=True, exist_ok=True)
        cls.write_settings(user_data)
        result_path = Path(work_dir, "ide-result.json")
        env = {
            **env,
            IDE_ENV_RAGON: ragon_bin,
            IDE_ENV_WORKSPACE: repo,
            IDE_ENV_USER_DATA_DIR: user_data,
            IDE_ENV_EXTENSIONS_DIR: extensions,
            IDE_ENV_PROMPT: prompt,
            IDE_ENV_RESULT: str(result_path),
        }
        try:
            process = subprocess.Popen(
                [*strace, node, script],
                cwd=repo,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
        except OSError:
            return False, None
        exited = cls.wait(process)
        try:
            result = json.loads(result_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            result = {}
        if not isinstance(result, dict):
            result = {}
        pid = result.get("extension_host_pid")
        host = str(pid) if isinstance(pid, int) and not isinstance(pid, bool) and pid > 0 else None
        return exited == 0 and result.get("replied") is True, host
