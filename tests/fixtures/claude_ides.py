"""The two IDEs with Claude Code in them, each on a screen of its own (CA11, CL-36, CL-43).

`tests/claude_sessions/install-ides.sh DIR` installs them. VS Code's extension draws its own page,
so it is driven through the editor's debugging port. The JetBrains plugin starts the terminal client
in the IDE's terminal, so it gets keys, and what the client drew there is read back.
"""

import contextlib
import json
import os
import shlex
import shutil
import signal
import subprocess
import time
from pathlib import Path

START_S = 180  # a first start of the IDE builds its caches
ANSWER_S = 120


def until(what, seconds, look):
    """Waits for something true and returns it."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        found = look()
        if found:
            return found
        time.sleep(0.2)
    raise AssertionError(f"not seen in {seconds} s: {what}")


class Ide:
    """A virtual screen with a window manager, and one IDE on it."""

    def __init__(self, place, ides):
        for tool in ("Xvfb", "openbox", "xdotool"):
            assert shutil.which(tool), f"{tool} is not installed"
        self.place, self.ides = place, Path(ides).resolve()
        self.folder = place.folder / "ide"
        self.folder.mkdir()
        self.log = self.folder / "output"
        self.started = []
        self.env = {name: os.environ[name] for name in ("PATH",)}
        self.env |= {"HOME": str(place.home), "LANG": "C.UTF-8", "SHELL": "/bin/bash"}
        reading, writing = os.pipe()
        size = ["-screen", "0", "1400x1000x24", "-nolisten", "tcp"]
        self.start(["Xvfb", "-displayfd", str(writing), *size], pass_fds=[writing])
        os.close(writing)
        with os.fdopen(reading) as number:
            self.env["DISPLAY"] = f":{number.readline().strip()}"
        self.start(["openbox"])

    def start(self, command, **options):
        with self.log.open("a") as log:
            options |= {"env": self.env, "stdout": log, "stderr": subprocess.STDOUT}
            options |= {"stdin": subprocess.DEVNULL, "start_new_session": True}
            self.started.append(subprocess.Popen([str(word) for word in command], **options))

    def close(self):
        """Ends all that has the session's home folder: an IDE's terminal is in no group of ours."""
        for process in reversed(self.started):
            process.kill()
            process.wait()
        home = f"HOME={self.place.home}".encode()
        for environment in Path("/proc").glob("[0-9]*/environ"):
            # Another user's process, or one that ended meanwhile.
            with contextlib.suppress(PermissionError, FileNotFoundError, ProcessLookupError):
                if home in environment.read_bytes().split(b"\0"):
                    os.kill(int(environment.parent.name), signal.SIGKILL)


class VsCode(Ide):
    """VS Code with the extension, whose Claude is started through the tracing wrapper."""

    def ask(self, task, done):
        """Sends the task in the extension's tab; returns what it asked leave for."""
        user = self.folder / "User"
        user.mkdir()
        settings = {
            "claudeCode.claudeProcessWrapper": str(self.place.wrapper()),
            "claudeCode.disableLoginPrompt": True,  # the node's key signs in
            "claudeCode.initialPermissionMode": "acceptEdits",
            "telemetry.telemetryLevel": "off",
            "update.mode": "none",
            "extensions.autoCheckUpdates": False,
            "extensions.autoUpdate": False,
            "workbench.startupEditor": "none",
        }
        (user / "settings.json").write_text(json.dumps(settings))
        folders = ["--user-data-dir", self.folder, "--extensions-dir", self.folder / "extensions"]
        install = [self.ides / "code/bin/code", *folders, "--install-extension"]
        said = subprocess.run(
            [*install, self.ides / "claude.vsix"],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=ANSWER_S,
            check=False,
        )
        assert said.returncode == 0, said.stdout + said.stderr
        flags = ["--no-sandbox", "--disable-workspace-trust", "--disable-updates", "--disable-gpu"]
        flags += ["--disable-telemetry", "--skip-welcome", "--skip-release-notes"]
        flags += ["--remote-debugging-port=0"]
        self.start([self.ides / "code/code", *flags, *folders, self.place.repo])
        driver = self.place.clients / "npm/vscode.mjs"
        said = subprocess.run(
            ["node", driver, self.folder, task, done],
            capture_output=True,
            text=True,
            timeout=4 * START_S,
            check=False,
        )
        assert said.returncode == 0, said.stderr + self.log.read_text()[-2000:]
        return json.loads(said.stdout)


class JetBrains(Ide):
    """IntelliJ IDEA with the plugin; its `claude` on PATH is the tracing wrapper."""

    def __init__(self, place, ides):
        super().__init__(place, ides)
        for name in ("config", "system", "log", "bin"):
            (self.folder / name).mkdir()
        shutil.copytree(self.ides / "plugins", self.folder / "plugins")
        # A `tmux` between the client and the IDE's terminal can say what is on the screen.
        self.tmux = ["tmux", "-S", str(place.folder / "tmux"), "-f", "/dev/null"]
        claude = self.folder / "bin/claude"
        client = shlex.join([*self.tmux, "new-session", str(place.wrapper(place.claude))])
        claude.write_text(f'#!/bin/sh\nexec {client} "$@"\n')
        claude.chmod(0o755)
        self.env["PATH"] = f"{claude.parent}:{self.env['PATH']}"
        paths = [f"idea.{name}.path={self.folder / name}\n" for name in ("config", "system")]
        paths += [f"idea.{name}.path={self.folder / name}\n" for name in ("log", "plugins")]
        (self.folder / "properties").write_text("".join(paths))
        self.env["IDEA_PROPERTIES"] = str(self.folder / "properties")
        options = [
            "-Xmx1500m",
            # Java takes the home folder from the user database, not from HOME.
            f"-Duser.home={place.home}",
            f"-Djava.util.prefs.userRoot={place.home}",
            "-Didea.trust.all.projects=true",
            "-Didea.initially.ask.config=never",
            "-Djb.consents.confirmation.enabled=false",
            "-Djb.privacy.policy.text=<!--999.999-->",
            "-Dide.show.tips.on.startup.default.value=false",
        ]
        (self.folder / "options").write_text("\n".join(options) + "\n")
        self.env["IDEA_VM_OPTIONS"] = str(self.folder / "options")

    def keys(self, *words):
        command = ["xdotool", *words]
        done = subprocess.run(command, env=self.env, capture_output=True, text=True, check=False)
        return done.stdout.split()

    def drawn(self):
        """The client's screen without its spaces: long lines are wrapped."""
        screen = [*self.tmux, "capture-pane", "-p"]
        shown = subprocess.run(screen, capture_output=True, text=True, check=False).stdout
        return "".join(shown.split())

    def wait(self, what, words, seconds=ANSWER_S):
        try:
            until(what, seconds, lambda: "".join(words.split()) in self.drawn())
        except AssertionError as error:
            raise AssertionError(f"{error}\n{self.drawn()}") from None

    def ask(self, task, done):
        """Opens Claude Code with the plugin's own key, sends the task; returns the plugin's port."""
        self.start([self.ides / "idea/bin/idea", "nosplash", self.place.repo, self.place.calc])
        window = ["search", "--onlyvisible", "--name", self.place.calc.name]
        until("the IDE's window", START_S, lambda: self.keys(*window))
        locks = self.place.home / ".claude/ide"
        lock = until("the plugin's server", START_S, lambda: [*locks.glob("*.lock")])[0]
        assert json.loads(lock.read_text())["workspaceFolders"] == [str(self.place.repo)]
        self.keys("key", "ctrl+Escape")
        self.wait("the client's prompt", "\u276f")
        self.keys("type", "--delay", "15", task)
        self.wait("the task", task)
        self.keys("key", "Return")
        self.wait("the end", done)
        return lock.stem
