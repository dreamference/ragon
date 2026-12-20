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

import contextlib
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
#   - it writes IDE_ENV_RESULT as JSON: {"replied": bool, "extension_host_pid": int,
#     "editor_executable": str} (the extension host's `process.pid` and `process.execPath`;
#     without them the scope cannot be shown and the run is unproven);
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
STOP_WAIT_TIMEOUT_S: Final[int] = 10
WINDOWS_OS_NAME: Final[str] = "nt"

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
# `= 1240`, or inside a pid namespace with --pidns-translation `= 2 /* 522729 in strace's PID NS */`.
CREATED: Final[re.Pattern] = re.compile(
    r"\)\s*=\s*(\d+)(?:\s*/\*\s*(\d+) in strace's PID NS\s*\*/)?\s*$"
)
# The path a child of Chromium's process launcher executes: the same binary as its parent.
SELF_EXE: Final[str] = "/proc/self/exe"
EXECVE_PATH: Final[re.Pattern] = re.compile(_TID + r'execve\("((?:[^"\\]|\\.)*)"(.*)$')
EXECVE_PID_CHANGED: Final[re.Pattern] = re.compile(r"<pid changed to (\d+) \.\.\.>\s*$")
EXECVE_RESUMED: Final[re.Pattern] = re.compile(_TID + r"<\.\.\. execve resumed>(.*)$")
# An execve that succeeded: `= 0` at the end of its line.
SUCCEEDED: Final[re.Pattern] = re.compile(r"=\s*0\s*$")
ANY_TID: Final[re.Pattern] = re.compile(_TID)
# How the editor identifies its extension host in `execve` (direct `--type=extensionHost`, or
# Electron's `node.mojom.NodeService` utility carrying VS Code's extension-host entry point).
TYPE_SWITCH: Final[str] = "--type="
SUBTYPE_SWITCH: Final[str] = "--utility-sub-type="
EXTENSION_HOST_TYPE: Final[str] = "extensionHost"
UTILITY_TYPE: Final[str] = "utility"
NODE_SERVICE_SUBTYPE: Final[str] = "node.mojom.NodeService"
VSCODE_PROCESS_TYPE_ENV: Final[str] = "VSCODE_CRASH_REPORTER_PROCESS_TYPE"
VSCODE_ENTRYPOINT_ENVS: Final[tuple[str, ...]] = (
    "VSCODE_ESM_ENTRYPOINT",
    "VSCODE_AMD_ENTRYPOINT",
)
EXTENSION_HOST_ENTRYPOINT: Final[str] = "vs/workbench/api/node/extensionHostProcess"
EXECVE_LIST: Final[re.Pattern] = re.compile(r'\[(?:[^"\[\]\\]|"(?:[^"\\]|\\.)*")*\]')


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
            new = (child.group(2) or child.group(1)) if child else IN_CHILD
            if new != IN_CHILD:
                if new in created:
                    reused.add(new)
                created[new] = (tid, THREAD_FLAG in call)
        return created, reused

    @classmethod
    def executions(cls, text: str) -> list[tuple[str, str]]:
        """Every successful execve, in trace order; a failed one does not count.

        Args:
            text: The raw trace.

        Returns:
            list[tuple[str, str]]: The thread id and the path it executed.
        """
        return [(tid, path) for _, tid, path in cls.executions_at(text)]

    @classmethod
    def executions_at(cls, text: str) -> list[tuple[int, str, str]]:
        """Every successful execve with the index of the line that completed it.

        Args:
            text: The raw trace.

        Returns:
            list[tuple[int, str, str]]: The line index, the thread id and the path it executed.
        """
        return [(end, tid, path) for _, end, tid, path, _, _ in cls.exec_records(text)]

    @classmethod
    def exec_lists(cls, rest: str) -> tuple[list[str], list[str]]:
        """Extract `argv` and `envp` string arrays from the tail of an `execve` trace line.

        Args:
            rest: Everything printed after `execve("<path>"`.

        Returns:
            tuple[list[str], list[str]]: Decoded `argv` and `envp` strings (empty when abbreviated).
        """
        decoded = [
            [val.decode("utf-8", "replace") for val in StraceParser.strings_in(group)]
            for group in EXECVE_LIST.findall(rest)
        ]
        argv = decoded[0] if decoded else []
        envp = decoded[1] if len(decoded) > 1 else []
        return argv, envp

    @classmethod
    def exec_records(cls, text: str) -> list[tuple[int, int, str, str, list[str], list[str]]]:
        """Every successful `execve` with its start/end line indices, thread, path, argv and envp.

        Args:
            text: The raw trace.

        Returns:
            list[tuple[int, int, str, str, list[str], list[str]]]: The parsed executions.
        """
        found: list[tuple[int, int, str, str, list[str], list[str]]] = []
        pending: dict[str, tuple[int, str, str]] = {}
        for index, raw in enumerate(text.splitlines()):
            line = raw.strip()
            resumed = EXECVE_RESUMED.match(line)
            match = None if resumed else EXECVE_PATH.match(line)
            if resumed:
                tid = resumed.group(1) or resumed.group(2)
                if tid not in pending:
                    continue
                start_index, path, prefix = pending.pop(tid)
                rest = prefix + resumed.group(3)
            elif match:
                tid = match.group(1) or match.group(2)
                raw_path, rest = match.group(3), match.group(4)
                decoded = StraceParser.strings_in(f'"{raw_path}"')
                path = decoded[0].decode("utf-8", "replace") if decoded else raw_path
                if rest.rstrip().endswith(UNFINISHED):
                    pending[tid] = (index, path, rest.rstrip()[: -len(UNFINISHED)])
                    continue
                changed = EXECVE_PID_CHANGED.search(rest)
                if changed:
                    # A worker thread's exec: the leader finishes it as `<... execve resumed>`.
                    pending[changed.group(1)] = (index, path, rest[: changed.start()])
                    continue
                start_index = index
            else:
                continue
            if path and SUCCEEDED.search(rest):
                argv, envp = cls.exec_lists(rest)
                found.append((start_index, index, tid, path, argv, envp))
        return found

    @classmethod
    def is_extension_host_exec(cls, argv: list[str], envp: list[str]) -> bool:
        """Whether an editor process's `execve` arguments and environment show the extension host.

        Args:
            argv: The `execve` argument vector.
            envp: The `execve` environment vector.

        Returns:
            bool: True only when the process carries unambiguous extension-host role evidence.
        """
        types = [arg[len(TYPE_SWITCH) :] for arg in argv if arg.startswith(TYPE_SWITCH)]
        subtypes = [arg[len(SUBTYPE_SWITCH) :] for arg in argv if arg.startswith(SUBTYPE_SWITCH)]
        kinds = [
            entry.split("=", 1)[1]
            for entry in envp
            if entry.startswith(f"{VSCODE_PROCESS_TYPE_ENV}=")
        ]
        entrypoints = [
            entry.split("=", 1)[1]
            for entry in envp
            for key in VSCODE_ENTRYPOINT_ENVS
            if entry.startswith(f"{key}=")
        ]
        if any(kind != EXTENSION_HOST_TYPE for kind in kinds):
            return False
        if any(point != EXTENSION_HOST_ENTRYPOINT for point in entrypoints):
            return False
        if types == [EXTENSION_HOST_TYPE] and not subtypes:
            return True
        return (
            types == [UTILITY_TYPE]
            and subtypes == [NODE_SERVICE_SUBTYPE]
            and (bool(kinds) or bool(entrypoints))
        )

    @classmethod
    def active_executions(
        cls,
        records: list[tuple[int, int, str, str, list[str], list[str]]],
        created: dict[str, tuple[str, bool]],
        at_index: int | None = None,
    ) -> tuple[dict[str, str], set[str]]:
        """The image each process ran (up to `at_index` when given), and extension-host roles.

        Args:
            records: `exec_records()` of the trace.
            created: `creations()` of the trace.
            at_index: Optional trace line upper bound.

        Returns:
            tuple[dict[str, str], set[str]]: Active path per process, and verified extension-host
            process ids.
        """
        paths: dict[str, str] = {}
        roles: set[str] = set()
        for _, end_index, tid, path, argv, envp in records:
            if at_index is not None and end_index > at_index:
                break
            process = cls.process_of(tid, created)
            if process is None:
                continue
            paths[process] = path
            if cls.is_extension_host_exec(argv, envp):
                roles.add(process)
            else:
                roles.discard(process)
        return paths, roles

    @classmethod
    def process_of(cls, tid: str, created: dict[str, tuple[str, bool]]) -> str | None:
        """The main thread of the process a thread belongs to.

        Args:
            tid: A thread id.
            created: `creations()` of the trace.

        Returns:
            str | None: Its process's id, or None on a loop in the creations.
        """
        seen = {tid}
        while tid in created and created[tid][1]:
            tid = created[tid][0]
            if tid in seen:
                return None
            seen.add(tid)
        return tid

    @classmethod
    def runs_editor(
        cls,
        process: str | None,
        created: dict[str, tuple[str, bool]],
        paths: dict[str, str],
        editor: set[str],
    ) -> bool:
        """Whether a process is running the editor's binary the runner named.

        Args:
            process: A process id.
            created: `creations()` of the trace.
            paths: The active path each process executed.
            editor: The editor binary the runner reported, as written and resolved.

        Returns:
            bool: True when it executed that binary, or `/proc/self/exe` below a process that did.
        """
        for _ in range(len(created) + 1):
            path = paths.get(process) if process else None
            if path in editor:
                return True
            if path != SELF_EXE or process not in created:
                return False
            process = cls.process_of(created[process][0], created)
        return False

    @classmethod
    def host_candidates(
        cls,
        created: dict[str, tuple[str, bool]],
        paths: dict[str, str],
        ragon: str,
        editor: set[str],
    ) -> list[str]:
        """The editor processes `ragon` descends from that could be the extension host.

        Walking up from the process that started `ragon`, a candidate runs the editor binary
        the runner reported and so does its parent: the editor's main process, whose parent is
        the runner, is not one. A shell or wrapper is passed over, and a wrapper of an ordinary
        program is never one, however it is nested.

        Args:
            created: `creations()` of the trace.
            paths: The active path each process executed.
            ragon: The thread that executed `ragon`.
            editor: The editor binary the runner reported, as written and resolved.

        Returns:
            list[str]: The candidates' pids, nearest first; more than one is ambiguous.
        """
        process = cls.process_of(created[ragon][0], created) if ragon in created else None
        seen: set[str] = set()
        found: list[str] = []
        while process and process in created and process not in seen:
            seen.add(process)
            parent = cls.process_of(created[process][0], created)
            if cls.runs_editor(process, created, paths, editor) and cls.runs_editor(
                parent, created, paths, editor
            ):
                found.append(process)
            process = parent
        return found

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
    def _scope_problem(
        cls,
        reported_host: str | None,
        editors: set[str],
        reused: set[str],
        starts: list[tuple[int, str]],
        candidates: list[list[str]],
        verified: list[str],
    ) -> str | None:
        """Say why the extension-host scope cannot be established from the trace, or None."""
        reused_tid = min(reused) if reused else ""
        checks = (
            (
                not reported_host,
                "the runner did not report the extension host's pid, so the scope cannot be shown",
            ),
            (
                not editors,
                "the runner did not report the editor's executable, so the scope cannot be shown",
            ),
            (
                bool(reused),
                f"thread id {reused_tid} was created twice in the trace, so the scope cannot be shown",
            ),
            (not starts, "the extension never started its `ragon` child"),
            (
                not any(candidates),
                "the trace does not show the editor process that started `ragon`",
            ),
            (
                all(len(found) != 1 for found in candidates),
                "the trace shows more than one editor process that could have started `ragon`",
            ),
            (not verified, "the trace does not show an extension host that started `ragon`"),
        )
        return next((message for failed, message in checks if failed), None)

    @classmethod
    def scoped(
        cls, text: str, ragon_bin: str, reported_host: str | None, editor: str | None = None
    ) -> tuple[str, str, str, str | None]:
        """Keep the extension host and what it started; say why when the trace cannot show it.

        The scope is the extension host the runner reported and everything below it; that
        reported pid must itself be the verified extension-host process the trace shows for the
        `ragon` it started (`host_candidates()` + `is_extension_host_exec()`). Only a `ragon`
        that verified host started is the audited one: another utility's `ragon` stays outside
        the scope and proves nothing. A thread the trace cannot tie to its first process (its
        creation was lost) is judged too: what cannot be placed is never left out.

        Args:
            text: The raw trace.
            ragon_bin: The `ragon` executable the extension was pointed at.
            reported_host: The extension host's pid from the runner's result.
            editor: The editor's executable from the runner's result.

        Returns:
            tuple[str, str, str, str | None]: The scoped trace, the trace outside the scope,
            the lines of the audited `ragon` processes' own threads while running `ragon` (the
            witness of model traffic), and the reason the scope could not be found (None when
            it was).
        """
        created, reused = cls.creations(text)
        records = cls.exec_records(text)
        names = {ragon_bin, os.path.realpath(ragon_bin)}
        editors = {editor, os.path.realpath(editor)} if editor else set()
        starts = [(end, tid) for _, end, tid, path, _, _ in records if path in names]
        all_paths, _ = cls.active_executions(records, created)
        candidates: list[list[str]] = []
        verified_by_start: dict[tuple[int, str], str] = {}
        for end, tid in starts:
            if not editors:
                continue
            found = cls.host_candidates(created, all_paths, tid, editors)
            candidates.append(found)
            paths_at, roles_at = cls.active_executions(records, created, end)
            if (
                len(found) == 1
                and found[0] in roles_at
                and cls.runs_editor(found[0], created, paths_at, editors)
            ):
                verified_by_start[(end, tid)] = found[0]
        verified = list(verified_by_start.values())
        reason = cls._scope_problem(reported_host, editors, reused, starts, candidates, verified)
        if reason or not starts:
            return "", text, "", reason
        reported = str(reported_host)
        chosen = [
            start
            for start, host in verified_by_start.items()
            if host == reported and cls.process_of(reported, created) == reported
        ]
        if not chosen:
            shown = verified[0]
            return (
                "",
                text,
                "",
                (
                    f"the extension host the runner reported (pid {reported_host}) is not the "
                    f"extension host that started `ragon` (pid {shown})"
                ),
            )
        inside = cls.scope(reported, created)
        tids = [tid for tid in (cls.thread_of(line) for line in text.splitlines()) if tid]
        placed = cls.scope(tids[0], created) if tids else set()
        inside |= set(tids) - placed
        kept, rest = cls.split(text, inside)
        return kept, rest, cls.witness(text, created, chosen, names, records), None

    @classmethod
    def witness(
        cls,
        text: str,
        created: dict[str, tuple[str, bool]],
        chosen: list[tuple[int, str]],
        names: set[str] | None = None,
        records: list[tuple[int, int, str, str, list[str], list[str]]] | None = None,
    ) -> str:
        """The lines of the audited `ragon` processes themselves while running `ragon`.

        What `ragon` started is judged for egress but is no proof that `ragon` reached the
        model server, and nor is what the process did before it became `ragon` or after a
        later `execve` replaced the `ragon` image.

        Args:
            text: The raw trace.
            created: `creations()` of the trace.
            chosen: The completion line index and thread id of each audited `ragon` execve.
            names: The configured `ragon` path and its resolved target.
            records: `exec_records()` of the trace, computed when omitted.

        Returns:
            str: Those lines.
        """
        parsed = cls.exec_records(text) if records is None else records
        chosen_ends = {
            (cls.process_of(tid, created), end)
            for end, tid in chosen
            if cls.process_of(tid, created) is not None
        }
        ragon_paths = names or {
            path
            for _, end, tid, path, _, _ in parsed
            if (cls.process_of(tid, created), end) in chosen_ends
        }
        by_process: dict[str, list[tuple[int, int, str]]] = {}
        for start_idx, end_idx, tid, path, _, _ in parsed:
            proc = cls.process_of(tid, created)
            if proc is not None:
                by_process.setdefault(proc, []).append((start_idx, end_idx, path))
        windows: dict[str, list[tuple[int, int | None]]] = {}
        for proc, events in by_process.items():
            open_from: int | None = None
            for start_idx, end_idx, path in events:
                if open_from is not None and path not in ragon_paths:
                    windows.setdefault(proc, []).append((open_from, start_idx))
                    open_from = None
                if (proc, end_idx) in chosen_ends and open_from is None:
                    open_from = end_idx
            if open_from is not None:
                windows.setdefault(proc, []).append((open_from, None))
        kept = []
        for index, raw in enumerate(text.splitlines()):
            thread = cls.thread_of(raw)
            process = cls.process_of(thread, created) if thread else None
            spans = windows.get(process, []) if process is not None else []
            if any(low <= index and (high is None or index < high) for low, high in spans):
                kept.append(raw)
        return "\n".join(kept) + "\n"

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
        """Whether `ragon` reached the model server: a run that did not shows nothing.

        Args:
            trace: The part of the trace of `ragon` and what it started.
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
    def editor_of(cls, work_dir: str) -> str | None:
        """The editor's executable the runner reported in its result.

        Args:
            work_dir: The audit's scratch directory.

        Returns:
            str | None: The path, or None when the result does not name one.
        """
        try:
            result = json.loads(Path(work_dir, "ide-result.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        path = result.get("editor_executable") if isinstance(result, dict) else None
        return path if isinstance(path, str) and path.startswith("/") else None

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
        if os.name == WINDOWS_OS_NAME:
            for action in (process.terminate, process.kill):
                with contextlib.suppress(OSError):
                    action()
                with contextlib.suppress(subprocess.TimeoutExpired):
                    process.wait(timeout=STOP_WAIT_TIMEOUT_S)
                    return None
            return None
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
