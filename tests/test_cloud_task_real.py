"""A cloud task through the shipped worker, image and binary (tracker #1337).

tests/cloud_task_real_probe.py does the run in a process of its own, with the account's real home:
rootless podman needs it, and the suite's guards would replace it. It needs podman or docker, which
the worker finds itself, a Linux `ragon` in RAGON_BIN and the task image built from it
(`ragon-admin cloud image`); without them the test skips and says so. RAGON_REQUIRE_CLOUD_TASK=1 makes that a failure.
"""

import json
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import cloud_task_real_probe as probe
import pytest
import yaml
from conftest import profile_home

import dreamference.remote.cloud_job_consumer as cjc
from dreamference.remote.cloud_task_image import DIGEST_RE
from dreamference.remote.cloud_task_worker import RUNTIMES

PROBE = Path(__file__).with_name("cloud_task_real_probe.py")
REQUIRED = os.environ.get("RAGON_REQUIRE_CLOUD_TASK") == "1"


def missing():
    """Why the real run cannot be made here, or None."""
    if not sys.platform.startswith("linux"):
        return "a cloud task's container runs on Linux only"
    if not any(map(shutil.which, RUNTIMES)):
        return "neither podman nor docker is installed"
    if not Path(os.environ.get("RAGON_BIN", "")).is_file():
        return "RAGON_BIN names no built ragon"
    return None


@pytest.fixture(scope="module")
def real_task():
    reason = missing()
    if reason is not None:
        assert not REQUIRED, reason
        pytest.skip(reason)
    environment = {**os.environ, "HOME": str(profile_home())}
    environment.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    done = subprocess.run(
        [sys.executable, str(PROBE)],
        env=environment,
        capture_output=True,
        text=True,
        timeout=600,
        check=False,
    )
    assert done.returncode == 0, done.stderr[-3000:]
    said = json.loads(done.stdout.splitlines()[-1])
    if "missing" in said:
        assert not REQUIRED, said["missing"]
        pytest.skip(said["missing"])
    # The product's message names no cause: the worker's own error and its last steps do.
    assert not said["worker"], "The task's worker raised:\n" + "\n".join(said["worker"])
    ended = {key: said[key] for key in ("status", "error")}
    assert said["status"] == "completed", json.dumps([ended, said["steps"][-3:]], indent=1)
    return said


def test_the_probe_notes_the_token_as_the_shipped_sandbox_takes_it(monkeypatch):
    """Tracker #6467: the probe's wrapper had an earlier signature, seen only by the release build."""
    given, tokens = [], []
    probe.note_tokens(monkeypatch, tokens)
    sandbox = cjc.Sandbox("linux", {}, worker=SimpleNamespace(sign_in=given.append))
    sandbox.prepare("token")
    assert tokens == given == ["token"]


def test_the_probe_keeps_what_the_worker_raised(monkeypatch):
    def broken(inputs, *, progress, log):
        raise TypeError("the worker's own reason")

    raised = []
    monkeypatch.setattr(cjc, "run_unit_job", broken)
    probe.note_worker(monkeypatch, raised)
    with pytest.raises(TypeError):
        cjc.run_unit_job({}, progress=None, log=None)
    assert len(raised) == 1 and "TypeError: the worker's own reason" in raised[0]


@pytest.fixture
def release_cloud_task_gate():
    workflow = PROBE.parents[1] / ".github" / "workflows" / "release-build.yml"
    steps = yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]
    names = [step.get("name") for step in steps]
    name = "Run a real cloud task with the built ragon"
    assert names.count(name) == 1, "The release build must run the real cloud task test."
    assert names.index("Build ragon") < names.index(name) < names.index("Package")
    return steps[names.index(name)]


def _command_words(script):
    """Read the gate's simple commands, allowing shell quoting and line continuations."""
    return [shlex.split(line, comments=True) for line in script.replace("\\\n", "").splitlines()]


def test_release_cloud_task_base_uses_digest(release_cloud_task_gate):
    image_commands = [
        words[3:]
        for words in _command_words(release_cloud_task_gate["run"])
        if words[:3] == ["ragon-admin", "cloud", "image"]
    ]
    assert len(image_commands) == 1, "The gate must build the cloud task image once."
    args = [arg for arg in image_commands[0] if arg != "--json"]
    if len(args) == 1 and args[0].startswith("--base="):
        args = ["--base", args[0].removeprefix("--base=")]
    assert len(args) == 2 and args[0] == "--base" and DIGEST_RE.fullmatch(args[1]), (
        "Pin the cloud task base by digest."
    )


SHELL_CONTROL_WORDS = {
    "if",
    "then",
    "elif",
    "else",
    "fi",
    "for",
    "while",
    "until",
    "do",
    "done",
    "case",
    "esac",
    "{",
    "}",
    "(",
    ")",
    "!",
}
SHELL_OPERATORS = {"&&", "||", "|", ";", "&", ";;"}


def _check_gate_script(script):
    """The assertions on the gate's script: every command is there, in order, once, and runs always."""
    commands = _command_words(script)
    # Tracker #2565: a command inside an indented conditional or behind an operator may never run.
    for line in script.replace("\\\n", "").splitlines():
        words = shlex.split(line, comments=True)
        if not words:
            continue
        assert line == line.lstrip(), (
            f"The gate's commands are not indented (a conditional?): {line!r}"
        )
        assert words[0] not in SHELL_CONTROL_WORDS, f"The gate has a shell control word: {line!r}"
        assert not SHELL_OPERATORS & set(words), f"The gate has a shell operator: {line!r}"
    exports = [
        index
        for index, words in enumerate(commands)
        if words[:1] == ["export"] and any(word.startswith("RAGON_BIN=") for word in words[1:])
    ]
    binary_checks = [
        index
        for index, line in enumerate(script.replace("\\\n", "").splitlines())
        if shlex.split(line, comments=True, posix=False)
        in (["test", "-x", '"$RAGON_BIN"'], ["test", "-x", '"${RAGON_BIN}"'])
    ]
    images = [
        index
        for index, words in enumerate(commands)
        if words[:3] == ["ragon-admin", "cloud", "image"]
    ]
    tests = [
        index
        for index, words in enumerate(commands)
        if words[:3] == ["python", "-m", "pytest"]
        and sorted(words[3:]) == ["-q", "-rs", "tests/test_cloud_task_real.py"]
    ]
    assert len(exports) == len(binary_checks) == len(images) == len(tests) == 1
    assert exports[0] < binary_checks[0] < images[0] < tests[0]


@pytest.mark.parametrize("rewrite", [False, True], ids=["as-written", "harmless-rewrite"])
def test_release_build_requires_the_real_cloud_task(release_cloud_task_gate, rewrite):
    gate = release_cloud_task_gate
    assert "if" not in gate and "continue-on-error" not in gate
    assert gate["env"]["RAGON_REQUIRE_CLOUD_TASK"] == "1"
    script = gate["run"]
    if rewrite:
        script = script.replace("export RAGON_BIN=", "export  RAGON_BIN=")
        script = script.replace(
            'test -x "$RAGON_BIN"', 'test  -x "${RAGON_BIN}" # check the binary'
        )
        script = script.replace("ragon-admin cloud image", "ragon-admin \\\n  cloud 'image'")
        script = script.replace("python -m pytest", "python  -m pytest")
        assert script != gate["run"]
    _check_gate_script(script)


@pytest.mark.parametrize("wrap", ["if false; then", 'if [ -z "$CI" ]; then', "while false; do"])
def test_release_cloud_task_gate_refuses_commands_wrapped_in_a_conditional(
    release_cloud_task_gate, wrap
):
    """Tracker #2565: the commands inside an indented conditional would never run."""
    closing = "done" if wrap.startswith("while") else "fi"
    lines = release_cloud_task_gate["run"].replace("\\\n", " \\\n").splitlines()
    wrapped = "\n".join([wrap, *(f"  {line}" for line in lines), closing]) + "\n"
    with pytest.raises(AssertionError):
        _check_gate_script(wrapped)


def test_a_task_completes_and_its_diff_comes_back(real_task):
    assert (real_task["status"], real_task["error"]) == ("completed", None), real_task
    assert "+++ b/done.txt\n@@ -0,0 +1 @@\n+done\n" in real_task["diff"]
    assert real_task["turns"][-1] == {"role": "assistant", "text": "Finished.\n"}
    assert real_task["left"] == real_task["containers"] == []
    # Its sign-in was in no argument or environment, and is in no file once it has ended.
    assert (real_task["tokens"], real_task["token_shown"], real_task["token_left"]) == (1, 0, [])


def test_the_task_reaches_the_gates_model_calls_and_nothing_else(real_task):
    """The task's own script looks for the node's credentials and tries every way out."""
    seen = real_task["diff"].partition("+++ b/seen.txt\n")[2].splitlines()
    found = dict(line[1:].split(" ", 1) for line in seen if line.startswith("+"))
    assert found["uid"] == str(os.getuid()) and found["home"] == ""
    names = {"DREAMFERENCE_VLLM_HOST", "HOME", "HOSTNAME", "PATH", "PWD"}
    assert set(found["env"].split()) - {"container"} == names  # podman says it is one
    assert found["rights"] == "0000000000000000 1"
    assert found["limits"].split() == ["8589934592", "0", "800000", "100000", "512"]
    assert (found["dns"], found["runtime"]) == ("0", "0")
    assert (found["node"], found["files"]) == ("0", "0")
    assert found["sign-in"] == "0"  # the relay has the token
    assert found["links"].split() == ["lo"]  # its own, and no network
    assert found["relay"] == "open"
    ways = ("relay-ssh", "node-lan", "node-gate", "loopback-gate", "metadata", "internet")
    assert {way: found[way] for way in ways} == dict.fromkeys(ways, "shut")
    assert found["account"] == found["tasks"] == "HTTP/1.1 403"
    assert found["other-key"] == "HTTP/1.1 401"
