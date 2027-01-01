"""The desktop app's windows.

The desktop app's windows (specs/DREAMFERENCE_RAGON_DESKTOP.md, on Electron per
specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md).

Ask and Work are views of each app window, and every window shares the app's one app-server (the
separate Ask window on `ragon web` was folded in, specs/DREAMFERENCE_RAGON_ASK.md
§18.6; several windows, DESKTOP_ELECTRON §13), the bridge only sends methods the
pinned Codex has, and the committed protocol types are the ones the pinned Codex would generate.
"""

import json
import os
import re
import shutil
import subprocess
from pathlib import Path
from unittest.mock import patch

import pytest
import yaml

from dreamference.chat import DesktopRunner
from dreamference.chat.desktop_protocol_types import PROTOCOL_DIR, DesktopProtocolTypes
from dreamference.chat.desktop_runner import ELECTRON_DIR, UI_DIR

SRC = Path(ELECTRON_DIR) / "src"
NPM = "/usr/bin/npm"

# §4.3: method families the window must never send.
NEVER_SENT = (
    "feedback/",
    "account/login",
    "account/bedrock",
    "remoteControl/",
    "thread/realtime/",
    "userVerification/",
)


def app_config() -> dict:
    return json.loads((Path(ELECTRON_DIR) / "app.json").read_text(encoding="utf-8"))


def test_ask_is_a_view_of_the_app_windows_not_a_window_on_ragon_web():
    # The menu's Ask, the tray's and `ragon app` alone show Ask in the most recent app window (or a
    # new one when none is open); nothing in the app starts, signs in to or loads `ragon web`, so its
    # app-server is the only one on the home, whatever the number of windows.
    config = app_config()
    assert "chat" not in config and config["work"]["title"] == "Ragon"
    for retired in ("chat.ts", "web.ts", "sign-in.ts", "forwarder.ts", "discover.ts"):
        assert not (SRC / retired).exists(), retired
    # desktop/shared holds the modules the editor extension's host loads too (the policy filter).
    for source in [*SRC.glob("*.ts"), *(Path(ELECTRON_DIR).parent / "shared").glob("*.ts")]:
        # One names what must be absent from the bundles; the other, a run with the real programs,
        # starts another machine's `ragon web` for the app to find.
        if source.name in ("credentials.test.ts", "nodes.discovery.real.test.ts"):
            continue
        text = source.read_text(encoding="utf-8")
        assert '"web", "serve"' not in text and "--print-url" not in text, source.name
        # The monitor chip reads the node's status route on `ragon web` (MONITORING §5.1) from the
        # main process; it starts no server and loads no page, so its address is the one allowed.
        if source.name != "monitor.ts":
            assert "127.0.0.1:3100" not in text, source.name
    main = (SRC / "main.ts").read_text(encoding="utf-8")
    assert "openWork(" in main and main.count("new BrowserWindow") == 0
    assert 'openAsk: () => showView("ask"),' in main and 'openWork: () => showView("work"),' in main
    assert "newWindow: (from: BrowserWindow | null) => newWindow(from)," in main
    assert "installMenu(actions);" in main
    # No argument opens Ask; `--work`, a folder, a thread or a link open Work, in the most recent window.
    assert 'showView(options.work ? "work" : "ask", options.work ?? undefined);' in main
    assert 'view: last ? (options.work ? "work" : "ask") : saved.view' in main
    # A window already open is switched, never doubled; one window, hidden, in the audit's session.
    assert 'send(existing, { channel: "view", payload: view });' in main
    assert "const restored = options.audit === null ? session.restored() : [];" in main
    assert '"work/open-chat"' not in (SRC / "api.ts").read_text(encoding="utf-8")


def test_the_app_window_alone_has_ipc_and_only_for_itself():
    # The one channel is answered only for the app's own windows' webContents (§4.2, §8.1), and their
    # renderers get no Node.
    work = (SRC / "work.ts").read_text(encoding="utf-8")
    assert re.search(r"sandbox: true,\s*contextIsolation: true,\s*nodeIntegration: false", work)
    main = (SRC / "main.ts").read_text(encoding="utf-8")
    # The app's windows are its full windows, pop-outs and detached panes (DESKTOP_ELECTRON §13), all
    # on the one app-server and all made by `openWork` with the same webPreferences; anything else is
    # refused, and every message is routed per window before the policy vets it.
    assert "const own = windowFor(event.sender.id);" in main
    assert 'if (!own) throw new Error("only the app\'s windows talk to the agent");' in main
    assert "windows().find((entry) => entry.webContents.id === senderId)" in main
    assert "const routed = hub.outgoing(String(own.webContents.id), message.message);" in main
    assert "webviewTag: false" in work
    assert 'contents.on("will-attach-webview", (event) => event.preventDefault());' in work
    preload = (SRC / "preload.ts").read_text(encoding="utf-8")
    assert "contextBridge.exposeInMainWorld" in preload and "require(" not in preload.replace(
        'require("electron")', ""
    )


def test_the_preview_tab_gets_nothing_of_the_app():
    # The preview tab (DESKTOP_PARITY §2.9, Phase 3 item 4) shows pages that are not the app's: its
    # view has the renderer's sandbox, no Node, a session of its own that grants no permission, a
    # preload that gives the page nothing (it takes WebRTC away at `/airgapped on`), and every
    # request goes through the rules of preview-rules.ts before it connects.
    preview = (SRC / "preview.ts").read_text(encoding="utf-8")
    assert re.search(
        r"sandbox: true,\s*contextIsolation: true,\s*nodeIntegration: false,\s*webSecurity: true",
        preview,
    )
    view = preview.split("new WebContentsView(")[1].split("});")[0]
    assert re.findall(r"preload: (.*),$", view, re.M) == [
        'path.join(__dirname, "preview-preload.cjs")'
    ]
    preload = (SRC / "preview-preload.ts").read_text(encoding="utf-8")
    assert "exposeInMainWorld" not in preload and "require(" not in preload
    assert re.findall(r'from "([^"]+)"', preload) == ["electron", "./preview-guard"]
    # Its one message asks for the level; the guard it takes names from brings no Electron along.
    assert re.findall(r"ipcRenderer\.(\w+)\((\w+)", preload) == [
        ("sendSync", "PREVIEW_AIRGAP_CHANNEL")
    ]
    guard = (SRC / "preview-guard.ts").read_text(encoding="utf-8")
    assert re.findall(r"^import .*$", guard, re.M) == [
        'import type { WebContents } from "electron";'
    ]
    forge = (SRC.parent / "forge.config.js").read_text(encoding="utf-8")
    assert 'entry: "src/preview-preload.ts"' in forge
    assert (
        "setPermissionRequestHandler((_contents, _permission, callback) => callback(false))"
        in preview
    )
    assert "setPermissionCheckHandler(() => false)" in preview
    assert 'webRequest.onBeforeRequest({ urls: ["<all_urls>"] }' in preview
    assert 'return { action: "deny" };' in preview
    rules = (SRC / "preview-rules.ts").read_text(encoding="utf-8")
    assert 'if (airgapOn) return { verdict: "block"' in rules


def test_work_loads_nothing_from_the_network():
    csp = app_config()["csp"]
    assert csp.startswith("default-src 'none'")
    assert "https:" not in csp
    assert "http:" not in csp and "frame-src" not in csp
    # The page carries the same policy as a meta tag, and the scheme sends it as a header.
    index = (UI_DIR / "index.html").read_text(encoding="utf-8")
    assert f'content="{csp}"' in index
    protocol = (SRC / "app-protocol.ts").read_text(encoding="utf-8")
    assert 'headers["Content-Security-Policy"] = appConfig.csp' in protocol


def test_the_bridge_sends_only_methods_the_pinned_codex_has():
    # One policy for both hosts (ASK §2.3): the app's main process compiles in the file `ragon web`
    # compiles in, and runs its conformance cases (policy.test.ts).
    policy_ts = (Path(ELECTRON_DIR).parent / "shared" / "policy.ts").read_text(encoding="utf-8")
    assert 'import policyFile from "../../ragon-rs/web/policy.json";' in policy_ts
    assert "ALLOWED_REQUESTS" not in (SRC / "bridge.ts").read_text(encoding="utf-8")
    policy = json.loads(
        (Path(ELECTRON_DIR).parent.parent / "ragon-rs" / "web" / "policy.json").read_text(
            encoding="utf-8"
        )
    )
    allowed = set(policy["allowedRequests"])
    client_requests = (PROTOCOL_DIR / "ClientRequest.ts").read_text(encoding="utf-8")
    known = set(re.findall(r'"method": "([^"]+)"', client_requests))
    assert allowed
    assert allowed <= known, allowed - known
    for family in NEVER_SENT:
        assert not [method for method in allowed if method.startswith(family)], family


def test_the_agent_is_spawned_as_the_codex_app_spawns_its_own():
    server = (SRC / "server.ts").read_text(encoding="utf-8")
    assert 'const flags = ["-c", "features.code_mode_host=true"];' in server
    assert 'args: [...flags, "app-server"]' in server
    assert 'LOG_FORMAT: "json"' in server and 'RUST_LOG: process.env.RUST_LOG ?? "warn"' in server
    bridge = (SRC / "bridge.ts").read_text(encoding="utf-8")
    assert "app.asar.unpacked" in bridge and "RAGON_BIN" in bridge


def test_the_packages_are_installed_before_every_make():
    real_is_dir = Path.is_dir

    def no_node_modules(path: Path) -> bool:
        return path.name != "node_modules" and real_is_dir(path)

    commands = []
    # The stamp a real install leaves (desktop_runner.LOCK_STAMP) is not written into the checkout.
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "copy_bundled_binaries", return_value=True),
        patch.object(DesktopRunner, "install_desktop_entry"),
        patch.object(DesktopRunner, "mark_installed"),
        patch.object(DesktopRunner, "packages_current", return_value=False),
        patch.object(Path, "is_dir", autospec=True, side_effect=no_node_modules),
        patch("shutil.which", return_value=NPM),
        patch(
            "subprocess.call",
            side_effect=lambda command, **kw: commands.append((command, kw.get("cwd"))) or 0,
        ),
    ):
        assert DesktopRunner.build() == 0
    assert commands == [
        ([NPM, "ci", "--ignore-scripts", "--no-audit", "--no-fund"], UI_DIR),
        ([NPM, "ci", "--ignore-scripts", "--no-audit", "--no-fund"], Path(ELECTRON_DIR)),
        ([NPM, "run", "make"], Path(ELECTRON_DIR)),
    ]


def test_no_npm_means_no_build():
    real_is_dir = Path.is_dir
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(
            Path,
            "is_dir",
            autospec=True,
            side_effect=lambda path: path.name != "node_modules" and real_is_dir(path),
        ),
        patch("shutil.which", return_value=None),
        patch("subprocess.call") as call,
    ):
        assert DesktopRunner.build() == 1
        call.assert_not_called()


@pytest.mark.skipif(
    not DesktopProtocolTypes.has_source(), reason="needs the protocol snapshot and zstd"
)
def test_the_committed_protocol_types_are_the_pinned_codexs():
    # The binary writes these from the snapshot the release gate checks against patched Rust.
    assert DesktopProtocolTypes.drift() == []


REPO_ROOT = Path(UI_DIR).parent.parent
DRIFT_SCRIPT = REPO_ROOT / "scripts" / "ci" / "desktop_protocol_drift.sh"
RELEASE_BUILD_WORKFLOW = REPO_ROOT / ".github" / "workflows" / "release-build.yml"


def _built_ragon_for_protocol() -> str:
    """Returns the built `ragon` binary from `RAGON_BIN`/`RAGON_E2E_RAGON`, or skips/fails."""
    candidate = os.environ.get("RAGON_BIN") or os.environ.get("RAGON_E2E_RAGON") or ""
    if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
        return candidate
    message = "needs RAGON_BIN (a built ragon binary)"
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(f"RAGON_RELEASE_GATE=1 but {message}")
    pytest.skip(message)


def _overwrite_line(path: Path, line_number: int, replacement: str) -> None:
    """Replaces one 1-based line in `path`, preserving newline endings."""
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    assert len(lines) >= line_number, f"{path} has fewer than {line_number} lines"
    lines[line_number - 1] = f"{replacement}\n"
    path.write_text("".join(lines), encoding="utf-8")


def test_desktop_protocol_drift_script_passes_when_matching_and_fails_on_mutation(
    tmp_path: Path, real_bash: str
) -> None:
    """`desktop_protocol_drift.sh` runs `generate-ts --experimental` hermetically and fails on drift."""
    expected = tmp_path / "expected"
    (expected / "v2").mkdir(parents=True)
    header_lines = [f"// synthetic line {index}" for index in range(1, 18)]
    thread_start = "\n".join(
        [
            *header_lines,
            "export type ThreadStartParams = { model?: string | null, cwd?: string | null };",
            "",
        ]
    )
    (expected / "v2" / "ThreadStartParams.ts").write_text(thread_start, encoding="utf-8")
    (expected / "ClientRequest.ts").write_text(
        'export type ClientRequest = { "method": "thread/start" };\n',
        encoding="utf-8",
    )

    committed = tmp_path / "committed"
    shutil.copytree(expected, committed)

    caller_home = tmp_path / "caller-home"
    caller_home.mkdir()
    fake_ragon = tmp_path / "fake-ragon"
    fake_ragon.write_text(
        "\n".join(
            [
                "#!/usr/bin/env bash",
                "set -euo pipefail",
                'if [ "${1:-}|${2:-}|${3:-}|${4:-}" != "app-server|generate-ts|--experimental|--out" ]; then',
                '  echo "unexpected args: $*" >&2',
                "  exit 2",
                "fi",
                f'if [ "${{HOME:-}}" = "{caller_home}" ] || [ ! -d "${{CODEX_HOME:-}}" ]; then',
                '  echo "unisolated home" >&2',
                "  exit 3",
                "fi",
                'if [ -z "${DREAMFERENCE_VLLM_HOST:-}" ] || [ "${RAGON_UPSTREAM_TESTS:-}" != "1" ]; then',
                '  echo "missing offline env" >&2',
                "  exit 4",
                "fi",
                f'cp -R "{expected}/." "$5/"',
                "",
            ]
        ),
        encoding="utf-8",
    )
    fake_ragon.chmod(0o755)

    env = {**os.environ, "HOME": str(caller_home)}
    clean = subprocess.run(
        [real_bash, str(DRIFT_SCRIPT), str(fake_ragon), str(committed)],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    assert clean.returncode == 0, clean.stderr
    assert "desktop protocol types match the ragon app-server" in clean.stdout

    _overwrite_line(
        committed / "v2" / "ThreadStartParams.ts",
        18,
        "export type ThreadStartParams = Record<string, never>;",
    )
    mutated = subprocess.run(
        [real_bash, str(DRIFT_SCRIPT), str(fake_ragon), str(committed)],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    assert mutated.returncode == 1
    assert "ThreadStartParams.ts" in mutated.stdout
    assert "app-server generate-ts --experimental --out desktop/ui/src/protocol" in mutated.stderr

    shutil.copy2(
        expected / "v2" / "ThreadStartParams.ts", committed / "v2" / "ThreadStartParams.ts"
    )
    (committed / "v2" / "UnexpectedExtra.ts").write_text(
        "export type Extra = 1;\n", encoding="utf-8"
    )
    extra = subprocess.run(
        [real_bash, str(DRIFT_SCRIPT), str(fake_ragon), str(committed)],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    assert extra.returncode == 1
    assert "UnexpectedExtra.ts" in extra.stdout


def test_release_build_runs_desktop_protocol_drift_in_ragon_and_desktop_jobs() -> None:
    """Both `ragon` and `desktop` jobs in `release-build.yml` enforce protocol schema drift."""
    jobs = yaml.safe_load(RELEASE_BUILD_WORKFLOW.read_text(encoding="utf-8"))["jobs"]

    ragon_steps = jobs["ragon"]["steps"]
    build_idx = next(
        idx
        for idx, step in enumerate(ragon_steps)
        if "ragon-admin codex build --force" in step.get("run", "")
    )
    drift_idx = next(
        idx
        for idx, step in enumerate(ragon_steps)
        if "scripts/ci/desktop_protocol_drift.sh" in step.get("run", "")
    )
    freshness_idx = next(
        idx
        for idx, step in enumerate(ragon_steps)
        if "scripts/ci/desktop_protocol_freshness.sh" in step.get("run", "")
    )
    assert build_idx < freshness_idx < drift_idx
    assert "BUILD_CACHE_DIR" in ragon_steps[freshness_idx]["run"]
    assert "CodexBrandedBuilder" in ragon_steps[drift_idx]["run"]

    pytest_step = next(
        step
        for step in ragon_steps
        if "test_desktop_work.py" in step.get("run", "")
        and "test_desktop_parity.py" in step.get("run", "")
    )
    assert pytest_step.get("env", {}).get("RAGON_RELEASE_GATE") == "1"
    assert "RAGON_BIN=" in pytest_step["run"]

    desktop_runs = "\n".join(step.get("run", "") for step in jobs["desktop"]["steps"])
    assert "scripts/ci/desktop_protocol_drift.sh desktop/electron/resources/ragon" in desktop_runs


@pytest.mark.installed_binary
def test_the_committed_protocol_types_match_the_built_ragon(tmp_path: Path) -> None:
    """Runs `desktop_protocol_drift.sh` against the built `ragon` and verifies mutation failure."""
    ragon = _built_ragon_for_protocol()
    clean = subprocess.run(
        ["bash", str(DRIFT_SCRIPT), ragon],
        capture_output=True,
        text=True,
        check=False,
    )
    assert clean.returncode == 0, f"{clean.stdout}\n{clean.stderr}"
    assert "desktop protocol types match the ragon app-server" in clean.stdout

    mutated_dir = tmp_path / "protocol-mutated"
    shutil.copytree(PROTOCOL_DIR, mutated_dir)
    _overwrite_line(
        mutated_dir / "v2" / "ThreadStartParams.ts",
        18,
        "export type ThreadStartParams = Record<string, never>;",
    )
    mutated = subprocess.run(
        ["bash", str(DRIFT_SCRIPT), ragon, str(mutated_dir)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert mutated.returncode == 1
    assert "ThreadStartParams.ts" in mutated.stdout
