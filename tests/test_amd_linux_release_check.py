"""scripts/amd_linux_release_check.sh against a fake ssh, a fake docker and a fake sysfs tree.

The script is the release operator's check on the AMD Strix Halo box. Here ssh runs the remote
program on this machine, docker is a stub that answers like the ragon-serve-hip image, and /dev
and /sys are a small tree. Nothing touches a GPU, Docker or the network.
"""

import contextlib
import os
import shutil
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "amd_linux_release_check.sh"
EXPECTED = (SCRIPT.parent / "amd_linux_release_check.ids").read_text(encoding="utf-8").strip()
DIGEST = "sha256:" + "ab" * 32

FAKE_INSTALL = (
    '#!/bin/bash\n[ "$1 $2" = "--role node" ] || exit 2\n[ "$HOME" != "$REAL_HOME" ] || exit 3\n'
    'if [ -z "$FAKE_NO_ADMIN" ]; then mkdir -p "$HOME/.local/bin"; '
    'cp "$FAKE_ADMIN_SRC" "$HOME/.local/bin/ragon-admin"; fi\n'
    'exit "${FAKE_INSTALL_RC:-0}"\n'
)
# The RC's ragon-admin, as the product behaves on the box: `server start` removes the container
# named after its port (`docker rm -f dreamference-vllm-PORT`), starts its own, and rewrites the
# node's advertisement file in place when it exists; `server stop` stops that container and says
# `stopped` in the file. Every call is recorded in $FAKE_BOX/calls.
FAKE_ADMIN = r"""#!/bin/bash
echo "ragon-admin $*" >> "$FAKE_BOX/calls"
port=8000; [ "${3:-}" = --port ] && port="$4"
name="dreamference-vllm-$port"
svc="$AMD_LINUX_FS/etc/avahi/services/ragon-node.service"
case "$1 $2" in
  "server stop")
    echo stopped >> "$FAKE_IDS.stop"
    docker stop "$name" > /dev/null 2>&1; docker rm -f "$name" > /dev/null 2>&1
    [ -f "$svc" ] && echo "state=stopped port=$port" > "$svc"
    exit 0 ;;
  "server start")
    [ -f "$svc" ] && echo "state=loading port=$port" > "$svc"
    docker rm -f "$name" > /dev/null 2>&1
    if [ "${FAKE_START_RC:-0}" != 0 ]; then
      [ -f "$svc" ] && echo "state=stopped port=$port" > "$svc"; exit "$FAKE_START_RC"
    fi
    if [ -n "${FAKE_START_SLOW:-}" ]; then : > "$FAKE_BOX/hanging"; sleep "$FAKE_START_SLOW"; fi
    echo "$name" >> "$FAKE_BOX/containers"; : > "$FAKE_BOX/up-$port"
    [ -f "$svc" ] && echo "state=ready port=$port" > "$svc"
    : > "$FAKE_BOX/start-done"
    if [ -n "${FAKE_START_HANG:-}" ]; then : > "$FAKE_BOX/hanging"; sleep 30; fi
    exit 0 ;;
esac
exit 0
"""
# Answers only on a port where a model server is up ($FAKE_BOX/up-PORT); elsewhere curl's
# "could not connect" (7).
FAKE_CURL = r"""#!/bin/bash
url=""; for a in "$@"; do case "$a" in *://*) url="$a" ;; esac; done
hp="${url#*://}"; hp="${hp%%/*}"; port="${hp##*:}"
[ -e "$FAKE_BOX/up-$port" ] || exit 7
[ -n "$FAKE_MODEL_JSON" ] && { echo "$FAKE_MODEL_JSON"; exit 0; }
echo '{"data":[{"id":"'"${FAKE_MODEL:-m1}"'"}]}'
"""
MODEL = "m1"

FAKE_SSH = '#!/bin/bash\nshift\nexec bash -c "$1"\n'

# docker pull ok; docker info ok; docker run ... ctest -> a summary; docker run ... ragon-run -> ids.
FAKE_DOCKER = """#!/bin/bash
echo "docker $*" >> "$FAKE_BOX/calls"
case "$1" in
  ps)
    want=""; for a in "$@"; do case "$a" in name=*) want="${a#name=}" ;; esac; done
    want="${want#^}"; want="${want%$}"
    touch "$FAKE_BOX/containers"
    if [ -n "$want" ]; then grep -x -- "$want" "$FAKE_BOX/containers"; else cat "$FAKE_BOX/containers"; fi
    exit 0 ;;
  stop|rm)
    name="${!#}"
    rm -f "$FAKE_BOX/up-${name##*-}"
    if [ "$1" = rm ] && [ -f "$FAKE_BOX/containers" ]; then
      grep -vx -- "$name" "$FAKE_BOX/containers" > "$FAKE_BOX/containers.new"
      mv "$FAKE_BOX/containers.new" "$FAKE_BOX/containers"
    fi
    exit 0 ;;
  pull) echo "$2"; exit "${FAKE_PULL_RC:-0}" ;;
  image) test "$2" = inspect && exit "${FAKE_INSPECT_RC:-0}"; exit 3 ;;
  info) exit 0 ;;
  run)
    printf '%s\\n' "$@" > "$FAKE_IDS.args"
    case "$*" in
      *" ctest "*)
        echo "100% tests passed, 0 tests failed out of ${FAKE_CTEST_TOTAL:-27}"
        exit "${FAKE_CTEST_RC:-0}" ;;
      *ragon-run*) echo "drafter head: sparse" >&2; cat "$FAKE_IDS"; exit "${FAKE_SMOKE_RC:-0}" ;;
    esac ;;
esac
exit 3
"""


def _exe(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


@pytest.fixture
def box(tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    _exe(bin_dir / "ssh", FAKE_SSH)
    _exe(bin_dir / "docker", FAKE_DOCKER)
    # NOT on PATH: only the RC's install.sh may put a ragon-admin where the smoke looks.
    _exe(tmp_path / "admin-src", FAKE_ADMIN)
    _exe(
        bin_dir / "ragon-admin",
        '#!/bin/bash\necho "operator ragon-admin on PATH used" >&2\nexit 0\n',
    )
    _exe(bin_dir / "curl", FAKE_CURL)
    (tmp_path / "rc").mkdir()
    _exe(tmp_path / "rc" / "install.sh", FAKE_INSTALL)
    fs = tmp_path / "fs"
    (fs / "dev" / "dri").mkdir(parents=True)
    (fs / "dev" / "kfd").write_text("", encoding="utf-8")
    node = fs / "sys" / "class" / "kfd" / "kfd" / "topology" / "nodes" / "1"
    node.mkdir(parents=True)
    (node / "properties").write_text("gfx_target_version 110501\n", encoding="utf-8")
    card = fs / "sys" / "class" / "drm" / "card0" / "device"
    card.mkdir(parents=True)
    (card / "mem_info_vram_total").write_text("68719476736\n", encoding="utf-8")
    (card / "mem_info_gtt_total").write_text("33519071232\n", encoding="utf-8")
    ids = tmp_path / "ids"
    ids.write_text(EXPECTED + "\n", encoding="utf-8")
    (tmp_path / "boxstate").mkdir()
    (tmp_path / "tmp").mkdir()
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "AMD_LINUX_FS": str(fs),
        "AMD_LINUX_GROUPS": "users video render docker",
        "FAKE_IDS": str(ids),
        "FAKE_ADMIN_SRC": str(tmp_path / "admin-src"),
        "REAL_HOME": os.environ.get("HOME", ""),
        "FAKE_BOX": str(tmp_path / "boxstate"),
        "TMPDIR": str(tmp_path / "tmp"),
    }
    return env, ids, tmp_path


def _run(env, tmp_path, *extra):
    if sys.platform == "win32":
        pytest.skip("scripts/amd_linux_release_check.sh is a Linux bash script")
    args = [
        "bash",
        str(SCRIPT),
        "--host",
        "box",
        "--workdir",
        str(tmp_path),
        "--image",
        f"ghcr.io/x/ragon-serve-hip@{DIGEST}",
        "--gpu-lock",
        str(tmp_path / "gpu.lock"),
        *(
            ["--install-from", str(tmp_path / "rc"), "--expect-model", MODEL]
            if "--skip-install-smoke" not in extra and "--no-install-args" not in extra
            else []
        ),
        *[e for e in extra if e != "--no-install-args"],
    ]
    return subprocess.run(args, env=env, capture_output=True, text=True, timeout=60, check=False)


def test_passes_and_prints_one_line(box):
    env, _, tmp = box
    out = _run(env, tmp)
    assert out.returncode == 0, out.stdout + out.stderr
    lines = out.stdout.strip().splitlines()
    assert len(lines) == 1
    assert lines[0].startswith("AMD_LINUX_RELEASE_CHECK PASS ")
    assert "ctest=ok(passed 27/27)" in lines[0]
    assert "smoke=ok(64 ids)" in lines[0] and "quick=ok(" in lines[0]
    assert "install=ok(m1)" in lines[0]


@pytest.mark.parametrize("no_pull", [False, True])
def test_the_operator_side_hands_its_options_to_the_box(box, no_pull):
    """The operator may sit at a Mac: this half runs under bash 3.2, which stops at an empty array."""
    env, _, tmp = box
    _exe(tmp / "bin" / "ssh", '#!/bin/bash\nprintf "%s\\n" "$@" > "$FAKE_IDS.ssh"\n')
    out = _run(env, tmp, *(["--no-pull"] if no_pull else []))
    assert out.returncode == 0, out.stdout + out.stderr
    host, program = (tmp / "ids.ssh").read_text(encoding="utf-8").splitlines()
    assert host == "box" and program.startswith("bash -s -- --remote ")
    assert ("--no-pull" in program.split()) is no_pull
    assert f"--workdir {tmp} " in program and f"@{DIGEST} " in program


def test_host_device_gid_is_passed_once_to_docker(box):
    env, ids, tmp = box
    (tmp / "fs/dev/dri/renderD128").touch()
    assert _run(env, tmp).returncode == 0
    args = Path(f"{ids}.args").read_text(encoding="utf-8").splitlines()
    assert [args[i + 1] for i, arg in enumerate(args) if arg == "--group-add"] == [
        str(ids.stat().st_gid)
    ]


def test_wrong_id_fails_non_zero(box):
    env, ids, tmp = box
    parts = EXPECTED.split(",")
    parts[17] = str(int(parts[17]) + 1)
    ids.write_text(",".join(parts) + "\n", encoding="utf-8")
    out = _run(env, tmp)
    assert out.returncode != 0
    assert (
        "AMD_LINUX_RELEASE_CHECK FAIL" in out.stdout
        and "smoke=FAIL(ids differ at 18)" in out.stdout
    )


def test_ctest_failure_fails(box):
    env, _, tmp = box
    out = _run({**env, "FAKE_CTEST_RC": "8"}, tmp)
    assert out.returncode != 0 and "ctest=FAIL(" in out.stdout


def test_a_ctest_run_of_fewer_than_25_tests_fails_though_ctest_exits_zero(box):
    env, _, tmp = box
    out = _run({**env, "FAKE_CTEST_TOTAL": "1"}, tmp)
    assert out.returncode != 0
    assert "ctest=FAIL(passed 1/1, fewer than 25 tests)" in out.stdout
    assert _run({**env, "FAKE_CTEST_TOTAL": "25"}, tmp).returncode == 0


def test_missing_gpu_device_fails_the_quick_check(box):
    env, _, tmp = box
    (tmp / "fs" / "dev" / "kfd").unlink()
    out = _run(env, tmp)
    assert out.returncode != 0 and "quick=FAIL(kfd)" in out.stdout


def test_held_gpu_lock_fails_without_running(box):
    env, _, tmp = box
    if shutil.which("flock") is None:
        pytest.skip("flock missing")
    holder = subprocess.Popen(["flock", str(tmp / "gpu.lock"), "sleep", "30"])
    try:
        out = subprocess.run(
            [
                "bash",
                str(SCRIPT),
                "--host",
                "box",
                "--workdir",
                str(tmp),
                "--image",
                f"x@{DIGEST}",
                "--gpu-lock",
                str(tmp / "gpu.lock"),
            ],
            env={**env, "AMD_LINUX_LOCK_WAIT": "1"},
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
    finally:
        holder.kill()
        holder.wait()
    assert out.returncode != 0 and "the GPU lock is held" in out.stdout


def test_placeholder_digest_is_refused(box):
    env, _, tmp = box
    out = _run(env, tmp, "--image", "image@sha256:" + "0" * 64)
    assert out.returncode != 0 and "placeholder digest" in out.stdout


def test_local_image_requires_no_pull_and_must_exist(box):
    env, ids, tmp = box
    env["FAKE_PULL_RC"] = "1"
    out = _run(env, tmp, "--no-pull")
    assert out.returncode == 0 and "pull=local" in out.stdout
    assert "--pull=never" in Path(f"{ids}.args").read_text(encoding="utf-8").splitlines()
    env["FAKE_INSPECT_RC"] = "1"
    out = _run(env, tmp, "--no-pull")
    assert out.returncode != 0 and "pull=FAIL ctest=skip smoke=skip" in out.stdout


@pytest.mark.skipif(
    sys.platform == "win32", reason="scripts/amd_linux_release_check.sh is a Linux bash script"
)
def test_default_image_is_the_registry_pinned_digest(box):
    env, ids, tmp = box
    registry = (
        Path(__file__).resolve().parents[1]
        / "dreamference"
        / "hardware"
        / "model_matrix_registry.py"
    )
    import re

    pinned = re.search(
        r"ghcr\.io/dreamference/ragon-serve-hip@sha256:[0-9a-f]{64}", registry.read_text()
    )
    assert pinned, "the registry pins a ragon-serve-hip digest"
    args = [
        "bash",
        str(SCRIPT),
        "--host",
        "box",
        "--workdir",
        str(tmp),
        "--gpu-lock",
        str(tmp / "gpu.lock"),
        "--install-from",
        str(tmp / "rc"),
        "--expect-model",
        MODEL,
    ]
    out = subprocess.run(args, env=env, capture_output=True, text=True, timeout=60, check=False)
    assert out.returncode == 0, out.stdout + out.stderr
    assert f"image={pinned.group(0)}" in out.stdout
    assert pinned.group(0) in Path(f"{ids}.args").read_text().splitlines()


@pytest.mark.parametrize(
    "broken",
    [
        {"FAKE_INSTALL_RC": "1"},
        {"FAKE_START_RC": "1"},
        {"FAKE_MODEL": "other"},
        {
            "FAKE_NO_ADMIN": "1"
        },  # install "succeeds" but installs no ragon-admin: the PATH one must not be used
        {"FAKE_MODEL_JSON": '{"data":[{"id":"other","owned_by":"m1"}]}'},
    ],
)
def test_a_broken_install_server_start_or_model_list_fails_the_check(box, broken):
    env, _, tmp = box
    out = _run({**env, **broken}, tmp)
    assert out.returncode != 0
    assert "AMD_LINUX_RELEASE_CHECK FAIL" in out.stdout and "install=FAIL(" in out.stdout


def test_no_install_smoke_requested_fails_unless_explicitly_skipped(box):
    env, _, tmp = box
    out = _run(env, tmp, "--no-install-args")
    assert out.returncode != 0 and "install=FAIL(" in out.stdout
    out = _run(env, tmp, "--skip-install-smoke")
    assert out.returncode == 0 and "install=skipped" in out.stdout


def test_server_stop_runs_only_after_this_smoke_started_one(box):
    env, ids, tmp = box
    assert _run({**env, "FAKE_NO_ADMIN": "1"}, tmp).returncode != 0
    assert not Path(f"{ids}.stop").exists()
    assert _run(env, tmp).returncode == 0
    assert Path(f"{ids}.stop").exists()


# ---- #2159: the install smoke leaves the box's own model server and advertisement as they were ----

BOX_SVC = "state=ready port=8000 node=the-box\n"


def _box_has(tmp, *, up=False, container=False, svc=True):
    """The box before the check: its own server on 8000, its container, its advertisement file."""
    state = tmp / "boxstate"
    if container:
        (state / "containers").write_text("dreamference-vllm-8000\n", encoding="utf-8")
    if up:
        (state / "up-8000").write_text("", encoding="utf-8")
    svc_path = tmp / "fs" / "etc" / "avahi" / "services" / "ragon-node.service"
    if svc:
        svc_path.parent.mkdir(parents=True)
        svc_path.write_text(BOX_SVC, encoding="utf-8")
    return svc_path


def _calls(tmp):
    path = tmp / "boxstate" / "calls"
    return path.read_text(encoding="utf-8").splitlines() if path.exists() else []


def _containers(tmp):
    path = tmp / "boxstate" / "containers"
    return path.read_text(encoding="utf-8").split() if path.exists() else []


@pytest.mark.parametrize(
    "box_state",
    [{"up": True, "container": True}, {"container": True}, {"up": True}],
    ids=["server-up", "container-only", "port-answers"],
)
def test_the_install_smoke_refuses_a_model_server_on_its_port_or_name(box, box_state):
    env, _, tmp = box
    svc = _box_has(tmp, **box_state)
    out = _run(env, tmp)
    assert out.returncode != 0
    assert "install=FAIL(refused" in out.stdout, out.stdout + out.stderr
    calls = _calls(tmp)
    assert not [c for c in calls if c.startswith("ragon-admin server")], calls
    assert not [c for c in calls if c.startswith(("docker rm", "docker stop"))], calls
    assert _containers(tmp) == (["dreamference-vllm-8000"] if box_state.get("container") else [])
    assert (tmp / "boxstate" / "up-8000").exists() == bool(box_state.get("up"))
    assert svc.read_text(encoding="utf-8") == BOX_SVC


def test_a_smoke_on_its_own_port_leaves_the_boxs_server_alone(box):
    env, _, tmp = box
    svc = _box_has(tmp, up=True, container=True)
    out = _run(env, tmp, "--engine-url", "http://127.0.0.1:8100")
    assert out.returncode == 0, out.stdout + out.stderr
    assert "install=ok(m1)" in out.stdout
    calls = _calls(tmp)
    assert "ragon-admin server start --port 8100" in calls, calls
    assert "ragon-admin server stop --port 8100" in calls, calls
    assert not [c for c in calls if "dreamference-vllm-8000" in c and not c.startswith("docker ps")]
    assert _containers(tmp) == ["dreamference-vllm-8000"]
    assert (tmp / "boxstate" / "up-8000").exists()
    assert svc.read_text(encoding="utf-8") == BOX_SVC


@pytest.mark.parametrize(
    "outcome",
    [{}, {"FAKE_START_RC": "1"}, {"FAKE_MODEL": "other"}],
    ids=["passed", "start-failed", "model-missing"],
)
def test_the_advertisement_file_is_as_it_was_after_the_smoke(box, outcome):
    env, _, tmp = box
    svc = _box_has(tmp)
    out = _run({**env, **outcome}, tmp)
    assert ("install=ok(m1)" in out.stdout) == (not outcome), out.stdout + out.stderr
    assert svc.read_text(encoding="utf-8") == BOX_SVC
    assert _containers(tmp) == []
    assert list((tmp / "tmp").iterdir()) == []


def _smoke_in_server_start(env, tmp, **fake):
    """The check started in its own process group, returned once the smoke sits in server start."""
    if sys.platform == "win32":
        pytest.skip("scripts/amd_linux_release_check.sh is a Linux bash script")
    args = [
        "bash",
        str(SCRIPT),
        "--host",
        "box",
        "--workdir",
        str(tmp),
        "--image",
        f"ghcr.io/x/ragon-serve-hip@{DIGEST}",
        "--gpu-lock",
        str(tmp / "gpu.lock"),
        "--install-from",
        str(tmp / "rc"),
        "--expect-model",
        MODEL,
    ]
    proc = subprocess.Popen(
        args,
        env={**env, **fake},
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    hanging = tmp / "boxstate" / "hanging"
    deadline = time.monotonic() + 30
    while not hanging.exists() and proc.poll() is None and time.monotonic() < deadline:
        time.sleep(0.05)
    assert hanging.exists(), "the smoke never reached server start"
    return proc


@pytest.mark.parametrize("sig", [signal.SIGINT, signal.SIGTERM], ids=["ctrl-c", "term"])
def test_an_interrupted_smoke_stops_its_server_and_restores_the_advertisement(box, sig):
    env, _, tmp = box
    svc = _box_has(tmp)
    proc = _smoke_in_server_start(env, tmp, FAKE_START_HANG="1")
    os.killpg(proc.pid, sig)
    proc.communicate(timeout=60)
    calls = _calls(tmp)
    assert "ragon-admin server stop --port 8000" in calls, calls
    assert _containers(tmp) == []
    assert not (tmp / "boxstate" / "up-8000").exists()
    assert svc.read_text(encoding="utf-8") == BOX_SVC
    assert list((tmp / "tmp").iterdir()) == []


@pytest.mark.parametrize("sig", [signal.SIGTERM, signal.SIGHUP], ids=["term", "hangup"])
def test_a_signal_to_the_check_alone_waits_for_server_start_before_undoing_it(box, sig):
    """`kill PID` or a dropped ssh session reaches only the check, not the `server start` it runs.

    Undone at once, the start that finishes afterwards would leave its server and the
    advertisement it wrote behind; the check must let it finish and then undo it.
    """
    env, _, tmp = box
    svc = _box_has(tmp)
    proc = _smoke_in_server_start(env, tmp, FAKE_START_SLOW="2")
    try:
        os.kill(proc.pid, sig)
        proc.communicate(timeout=60)
        deadline = time.monotonic() + 30
        while not (tmp / "boxstate" / "start-done").exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        assert (tmp / "boxstate" / "start-done").exists(), "server start never finished"
    finally:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(proc.pid, signal.SIGKILL)
    assert _containers(tmp) == []
    assert not (tmp / "boxstate" / "up-8000").exists()
    assert svc.read_text(encoding="utf-8") == BOX_SVC
