"""scripts/amd_linux_release_check.sh against a fake ssh, a fake docker and a fake sysfs tree.

The script is the release operator's check on the AMD Strix Halo box. Here ssh runs the remote
program on this machine, docker is a stub that answers like the ragon-serve-hip image, and /dev
and /sys are a small tree. Nothing touches a GPU, Docker, systemd or the network: the box's
containers, networks, volumes, services and listeners are small files under $FAKE_BOX. Only
`server stop` is the product's own code, run against those stand-ins.
"""

import errno
import json
import os
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "amd_linux_release_check.sh"
EXPECTED = (SCRIPT.parent / "amd_linux_release_check.ids").read_text(encoding="utf-8").strip()
DIGEST = "sha256:" + "ab" * 32

REPO = SCRIPT.parents[1]

# Sourced by every stand-in. `fire STAGE` sends the test's signal, once, when the check gets there:
# to the shell the check runs in (the leader of its process group) or to the whole group.
FAKE_LIB = r"""
fire() {
  [ "${FAKE_SIGNAL_AT:-}" = "$1" ] && [ ! -e "$FAKE_BOX/fired" ] || return 0
  : > "$FAKE_BOX/fired"
  local group; read -r _ _ _ _ group _ < "/proc/$$/stat"
  [ "$FAKE_SIGNAL_TO" = group ] && group="-$group"
  kill -s "$FAKE_SIGNAL" -- "$group"
  sleep 0.2
}
note() { echo "$*" >> "$FAKE_BOX/calls"; }
"""
# As the product's installer: it starts a server on port 8000 unless told not to, and changes the
# host (groups, services, packages) unless told not to.
FAKE_INSTALL = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
[ "$1 $2" = "--role node" ] || exit 2
[ "$HOME" != "$REAL_HOME" ] || exit 3
[[ " $* " == *" --no-host-setup "* ]] || note "install.sh changes the host"
[[ " $* " == *" --no-model "* ]] || note "install.sh starts a server on port 8000"
if [ -z "${FAKE_NO_ADMIN:-}" ]; then
  mkdir -p "$HOME/.local/bin"; cp "$FAKE_ADMIN_SRC" "$HOME/.local/bin/ragon-admin"
  printf '#!/bin/bash\necho ragon %s\n' "${FAKE_RAGON_VERSION:-}" > "$HOME/.local/bin/ragon"
  chmod +x "$HOME/.local/bin/ragon"
fi
fire install
[ -z "${FAKE_INSTALL_RACE:-}" ] || echo "$FAKE_INSTALL_RACE" >> "$FAKE_BOX/containers"
exit "${FAKE_INSTALL_RC:-0}"
"""
# The RC's ragon-admin. `server start` does to the box what the product's does: it removes the
# containers named after its port, touches the shared user services, starts its own containers and
# the node's sidecars, and rewrites the advertisement in place. `server stop` IS the product's.
FAKE_ADMIN = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
note "ragon-admin $*"
port=8000; [ "${3:-}" = --port ] && port="$4"
svc="$AMD_LINUX_FS/etc/avahi/services/ragon-node.service"
case "$1 $2" in
  "server stop")
    echo stopped >> "$FAKE_IDS.stop"
    fire stop
    [ -z "${FAKE_STOP_RC:-}" ] || exit "$FAKE_STOP_RC"
    exec "$FAKE_PYTHON" "$FAKE_BOX/product_stop.py" "$port" ;;
  "server start")
    [ -f "$svc" ] && echo "state=loading port=$port" > "$svc"
    systemctl --user stop ragon-psi-guard
    docker rm -f "dreamference-vllm-$port" "dreamference-gate-$port" "dreamference-diffusion-8001"
    [ "${FAKE_START_RC:-0}" = 0 ] || exit "$FAKE_START_RC"
    printf '%s\n' dreamference-gmail dreamference-image-search dreamference-stt >> "$FAKE_BOX/containers"
    echo dreamference-sidecars >> "$FAKE_BOX/networks"; echo dreamference-stt-cache >> "$FAKE_BOX/volumes"
    # The Docker daemon makes the containers, in a session of its own: it goes on when the client,
    # and `server start` with it, is killed by a signal to their group.
    slow=0; [ "${FAKE_SIGNAL_AT:-}" != start-early ] || slow=5
    setsid bash -c 'sleep "$2"; printf "%s\n" "dreamference-gate-$1" "dreamference-vllm-$1" >> "$FAKE_BOX/containers"
      : > "$FAKE_BOX/up-$1"' daemon "$port" "$slow" &
    fire start-early
    wait $!
    [ -z "${FAKE_START_EXTRA:-}" ] || echo "$FAKE_START_EXTRA" >> "$FAKE_BOX/containers"
    [ -f "$svc" ] && echo "state=ready port=$port" > "$svc"
    fire start-late
    exit 0 ;;
esac
exit 0
"""
# `ragon-admin server stop` through the product's own command line; only the path of the
# advertisement, fixed at /etc, is moved into the small tree.
PRODUCT_STOP = """
import os
import sys
from pathlib import Path

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_service_file import NodeServiceFile

NodeServiceFile.service_path = Path(
    os.environ["AMD_LINUX_FS"] + "/etc/avahi/services/ragon-node.service"
)
DreamferenceCLIController.run_cli(["server", "stop", "--port", sys.argv[1]])
"""
# Answers only on a port where a model server is up ($FAKE_BOX/up-PORT); elsewhere curl's
# "could not connect" (7).
FAKE_CURL = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
url=""; for a in "$@"; do case "$a" in *://*) url="$a" ;; esac; done
hp="${url#*://}"; hp="${hp%%/*}"; port="${hp##*:}"
[ -e "$FAKE_BOX/up-$port" ] || exit 7
case "$url" in
  */v1/chat/completions)
    for a in "$@"; do case "$a" in @*) cp "${a#@}" "$FAKE_BOX/asked" ;; esac; done
    [ -z "${FAKE_ASK_RC:-}" ] || exit "$FAKE_ASK_RC"
    echo '{"choices":[{"message":{"content":"'"${FAKE_ANSWER-391}"'"}}]}'; exit 0 ;;
esac
fire models
[ -n "$FAKE_MODEL_JSON" ] && { echo "$FAKE_MODEL_JSON"; exit 0; }
echo '{"data":[{"id":"'"${FAKE_MODEL:-m1}"'"}]}'
"""
# The listeners of the box: a port is held while $FAKE_BOX/up-PORT exists. With FAKE_REAL_SS the
# real one, for the tests that open a real socket.
FAKE_SS = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
if [ "${FAKE_SIGNAL_AT:-}" = preflight ] && compgen -G "$TMPDIR/*" >/dev/null; then
  : > "$FAKE_BOX/preflight-had-tempdir"
fi
fire preflight
[ -z "${FAKE_SS_RC:-}" ] || exit "$FAKE_SS_RC"
[ -z "${FAKE_REAL_SS:-}" ] || exec "$FAKE_REAL_SS" "$@"
port="${!#}"; port="${port##*:}"
[ -e "$FAKE_BOX/up-$port" ] || exit 0
echo "LISTEN 0 128 0.0.0.0:$port 0.0.0.0:* users:((\"python3\",pid=4242,fd=6))"
"""
# The user's services ($FAKE_BOX/units, one name a line); every change asked for is recorded.
FAKE_SYSTEMCTL = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
[ -z "${FAKE_SYSTEMCTL_RC:-}" ] || exit "$FAKE_SYSTEMCTL_RC"
case "$2" in
  list-units|list-unit-files)
    found=1; touch "$FAKE_BOX/units"
    while read -r unit; do
      for pattern in "${@:3}"; do
        case "$unit" in $pattern) echo "$unit loaded active running"; found=0 ;; esac
      done
    done < "$FAKE_BOX/units"
    [ "$2" = list-units ] || exit "$found" ;;
  *) note "systemctl $*" ;;
esac
exit 0
"""
# rm and mktemp do their work; they are here so that a signal can meet them.
FAKE_RM = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
case "${!#}" in "$TMPDIR"/*) fire tidy; [ -z "${FAKE_RM_RC:-}" ] || exit "$FAKE_RM_RC" ;; esac
exec /bin/rm "$@"
"""
FAKE_MKTEMP = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
made="$(/usr/bin/mktemp "$@")"
fire mktemp
echo "$made"
"""
MODEL = "m1"

FAKE_SSH = '#!/bin/bash\nshift\nexec bash -c "$1"\n'

# docker pull ok; docker info ok; docker run ... ctest -> a summary; docker run ... ragon-run -> ids.
# Containers, networks and volumes are lists of names; as with the real one, `stop` ends a
# container and keeps its name, `rm` frees the name.
FAKE_DOCKER = r"""#!/bin/bash
. "$FAKE_BOX/lib.sh"
note "docker $*"
drop() {
  touch "$FAKE_BOX/$1"
  grep -vx -- "$2" "$FAKE_BOX/$1" > "$FAKE_BOX/$1.new.$$"; mv "$FAKE_BOX/$1.new.$$" "$FAKE_BOX/$1"
}
case "$1" in
  ps)
    [ -z "${FAKE_PS_RC:-}" ] || exit "$FAKE_PS_RC"
    want=""; for a in "$@"; do case "$a" in publish=*) exit 0 ;; name=*) want="${a#name=}" ;; esac; done
    touch "$FAKE_BOX/containers"; grep -e "$want" "$FAKE_BOX/containers"
    exit 0 ;;
  stop|rm)
    [ "$1" = stop ] || fire remove
    for name in "${@:2}"; do
      [ "$name" != -f ] || continue
      case "$name" in dreamference-vllm-*) /bin/rm -f "$FAKE_BOX/up-${name##*-}" ;; esac
      [ "$1" = stop ] || [ -n "${FAKE_DOCKER_RM_RC:-}" ] || drop containers "$name"
    done
    exit "${FAKE_DOCKER_RM_RC:-0}" ;;
  network|volume)
    touch "$FAKE_BOX/$1s"
    case "$2" in ls) cat "$FAKE_BOX/$1s" ;; rm) drop "$1s" "$3" ;; esac
    exit 0 ;;
  pull) fire pull; echo "$2"; exit "${FAKE_PULL_RC:-0}" ;;
  image) test "$2" = inspect && exit "${FAKE_INSPECT_RC:-0}"; exit 3 ;;
  info) fire quick; exit 0 ;;
  run)
    printf '%s\n' "$@" > "$FAKE_IDS.args"
    case "$*" in
      *" ctest "*)
        fire ctest
        echo "100% tests passed, 0 tests failed out of ${FAKE_CTEST_TOTAL:-27}"
        exit "${FAKE_CTEST_RC:-0}" ;;
      *ragon-run*)
        fire smoke
        echo "drafter head: sparse" >&2; cat "$FAKE_IDS"; exit "${FAKE_SMOKE_RC:-0}" ;;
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
    _exe(bin_dir / "ss", FAKE_SS)
    _exe(bin_dir / "systemctl", FAKE_SYSTEMCTL)
    _exe(bin_dir / "rm", FAKE_RM)
    _exe(bin_dir / "mktemp", FAKE_MKTEMP)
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
    state = tmp_path / "boxstate"
    state.mkdir()
    (state / "lib.sh").write_text(FAKE_LIB, encoding="utf-8")
    (state / "product_stop.py").write_text(PRODUCT_STOP, encoding="utf-8")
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
        "FAKE_PYTHON": sys.executable,
        "PYTHONPATH": str(REPO),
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
    _exe(
        tmp / "bin" / "ssh",
        '#!/bin/bash\nprintf "%s\\n" "$@" > "$FAKE_IDS.ssh"\ncat > "$FAKE_IDS.stdin"\n',
    )
    out = _run(env, tmp, *(["--no-pull"] if no_pull else []))
    assert out.returncode == 0, out.stdout + out.stderr
    assert (tmp / "ids.stdin").read_bytes() == SCRIPT.read_bytes()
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


@pytest.mark.parametrize(
    "broken",
    [{"FAKE_ASK_RC": "22"}, {"FAKE_ANSWER": ""}, {"FAKE_ANSWER": "401"}],
    ids=["refused", "empty", "wrong"],
)
def test_a_server_that_lists_the_model_but_cannot_answer_fails_the_check(box, broken):
    env, _, tmp = box
    out = _run({**env, **broken}, tmp)
    assert out.returncode != 0, out.stdout
    assert "AMD_LINUX_RELEASE_CHECK FAIL" in out.stdout and "install=FAIL(" in out.stdout
    asked = json.loads((tmp / "boxstate" / "asked").read_text())
    assert asked["model"] == MODEL and "17 times 23" in asked["messages"][0]["content"]
    assert _holds(tmp) == NOTHING_LEFT


@pytest.mark.xfail(strict=True, reason="bug #6884: accepts an incorrect answer mentioning 391")
@pytest.mark.parametrize("answer", ["391 is wrong, the answer is 401", "391.5", "-391"])
def test_a_mention_of_391_is_not_the_answer(box, answer):
    env, _, tmp = box
    out = _run({**env, "FAKE_ANSWER": answer}, tmp)
    assert out.returncode != 0, out.stdout
    assert "install=FAIL(" in out.stdout
    assert _holds(tmp) == NOTHING_LEFT


@pytest.mark.xfail(strict=True, reason="bug #6884: no candidate-bound install receipt")
@pytest.mark.parametrize("installed", ["0.9.13+g123456789abc", "0.9.12+g123456789abc"])
def test_a_release_receipt_requires_the_installed_candidate(box, installed):
    env, _, tmp = box
    head = "123456789abc" * 3 + "1234"
    out = _run(
        {**env, "FAKE_RAGON_VERSION": installed},
        tmp,
        "--release-version",
        "0.9.13",
        "--release-head",
        head,
    )
    receipt = f"AMD_LINUX_RELEASE_RECEIPT PASS version=0.9.13 head={head} install=ok"
    if installed.startswith("0.9.13"):
        assert out.returncode == 0, out.stdout
        assert out.stdout.splitlines()[-1] == receipt
    else:
        assert out.returncode != 0 and "install=FAIL(" in out.stdout
        assert receipt not in out.stdout


@pytest.mark.parametrize("answer", ["**391**", "17 * 23 = 391."])
def test_the_right_answer_counts_however_the_model_writes_it(box, answer):
    env, _, tmp = box
    out = _run({**env, "FAKE_ANSWER": answer}, tmp)
    assert out.returncode == 0, out.stdout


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


# ---- #2159: the install smoke never touches what it did not create, and says so when it could not
# clean up. The box must hold nothing of a node before; it holds nothing of the smoke after. ----

linux_only = pytest.mark.skipif(
    sys.platform != "linux", reason="the box half of the check runs on Linux (/proc, ss)"
)
ADVERT = "state=ready port=8000 node=the-box\n"
NOTHING_LEFT = {"containers": [], "networks": [], "volumes": [], "up": [], "advert": None}


def _advert(tmp):
    return tmp / "fs" / "etc" / "avahi" / "services" / "ragon-node.service"


def _box_has(tmp, *, up=(), advert=False, **lists):
    """The box before the check: listeners, containers, networks, volumes, units, advertisement."""
    state = tmp / "boxstate"
    for name, lines in lists.items():
        (state / name).write_text("".join(f"{x}\n" for x in lines), encoding="utf-8")
    for port in up:
        (state / f"up-{port}").touch()
    if advert:
        _advert(tmp).parent.mkdir(parents=True)
        _advert(tmp).write_text(ADVERT, encoding="utf-8")


def _holds(tmp):
    """What of a node the box holds now."""
    state = tmp / "boxstate"

    def lines(name):
        path = state / name
        return sorted(path.read_text(encoding="utf-8").split()) if path.exists() else []

    advert = _advert(tmp)
    return {
        **{name: lines(name) for name in ("containers", "networks", "volumes")},
        "up": sorted(p.name for p in state.glob("up-*")),
        "advert": advert.read_text(encoding="utf-8") if advert.exists() else None,
    }


def _calls(tmp):
    path = tmp / "boxstate" / "calls"
    return path.read_text(encoding="utf-8").splitlines() if path.exists() else []


def _changes(tmp):
    """The recorded calls that change the box: everything but looking."""
    looks = ("docker ps", "docker info", "docker network ls", "docker volume ls")
    return [c for c in _calls(tmp) if not c.startswith(looks)]


@pytest.mark.parametrize(
    ("resident", "named"),
    [
        ({"up": [8000]}, 'port 8000 is held: 0.0.0.0:8000 users:(("python3",pid=4242'),
        ({"up": [18000]}, "port 18000 is held"),
        ({"up": [18200]}, "port 18200 is held"),
        ({"containers": ["dreamference-vllm-8000"]}, "container dreamference-vllm-8000 exists"),
        ({"containers": ["dreamference-gate-8000"]}, "container dreamference-gate-8000 exists"),
        ({"containers": ["dreamference-stt"]}, "container dreamference-stt exists"),
        ({"networks": ["dreamference-sidecars"]}, "network dreamference-sidecars exists"),
        ({"volumes": ["dreamference-stt-cache"]}, "volume dreamference-stt-cache exists"),
        ({"units": ["ragon-psi-guard.service"]}, "user service ragon-psi-guard.service exists"),
        ({"units": ["ragon-index-a1.scope"]}, "user service ragon-index-a1.scope exists"),
        ({"advert": True}, "the box is advertised as a node"),
    ],
    ids=[
        "port",
        "engine-port",
        "link-port",
        "stopped-server",
        "stopped-gate",
        "sidecar",
        "network",
        "volume",
        "service",
        "index-run",
        "advertisement",
    ],
)
def test_a_box_that_holds_anything_of_a_node_is_refused_before_the_first_change(
    box, resident, named
):
    env, _, tmp = box
    _box_has(tmp, **resident)
    before = _holds(tmp)
    out = _run(env, tmp)
    assert out.returncode != 0
    assert "install=FAIL(refused: " in out.stdout and named in out.stdout, out.stdout + out.stderr
    assert _changes(tmp) == []
    assert _holds(tmp) == before
    assert list((tmp / "tmp").iterdir()) == []


def test_a_resident_server_on_another_port_is_refused_too(box):
    """`server stop --port 8100` stops the guard, the accounts and the web of the server on 8000."""
    env, _, tmp = box
    _box_has(tmp, up=[8000], containers=["dreamference-vllm-8000", "dreamference-gate-8000"])
    before = _holds(tmp)
    out = _run(env, tmp, "--engine-url", "http://127.0.0.1:8100")
    assert out.returncode != 0
    assert "container dreamference-vllm-8000 exists" in out.stdout
    assert "container dreamference-gate-8000 exists" in out.stdout
    assert _changes(tmp) == [] and _holds(tmp) == before


@pytest.mark.parametrize(
    "url",
    [
        "http://127.0.0.1:08000",
        "http://127.0.0.1:+8000",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "http://127.0.0.1",
        "http://127.0.0.1:8000/v1",
        "http://other-box:8000",
    ],
)
def test_a_port_spelled_unlike_the_products_is_refused_before_the_first_change(box, url):
    env, _, tmp = box
    _box_has(tmp, containers=["bystander"])
    out = _run(env, tmp, "--engine-url", url)
    assert out.returncode != 0
    assert "refused: --engine-url must be http://127.0.0.1:PORT" in out.stdout, out.stdout
    assert _changes(tmp) == [] and _holds(tmp)["containers"] == ["bystander"]


@pytest.mark.parametrize(
    ("broken", "named"),
    [
        ({"FAKE_SS_RC": "1"}, "ss cannot list the listeners on port 8000"),
        ({"FAKE_PS_RC": "1"}, "docker cannot list containers"),
        ({"FAKE_SYSTEMCTL_RC": "1"}, "systemctl --user cannot list the services"),
    ],
    ids=["ss", "docker", "systemctl"],
)
def test_a_box_that_cannot_be_looked_at_is_refused(box, broken, named):
    env, _, tmp = box
    out = _run({**env, **broken}, tmp)
    assert out.returncode != 0
    assert "install=FAIL(refused: " in out.stdout and named in out.stdout, out.stdout
    assert _changes(tmp) == []


def _names_holder(text, address, number):
    """Whether this process is named as the one that holds the port on that address, wherever it stands in the list."""
    mine = rf"{re.escape(address)}:{number} users:\(\([^()]*\bpid={os.getpid()},"
    return re.search(rf"port {number} is held: (?:.*,)?{mine}", text) is not None


@linux_only
@pytest.mark.parametrize("offset", [0, 10000, 10200], ids=["public", "engine", "link"])
@pytest.mark.parametrize("address", ["127.0.0.1", "127.0.0.2"])
def test_a_real_listener_is_found_on_any_address_and_its_process_named(box, address, offset):
    env, _, tmp = box
    real = shutil.which("ss")
    assert real, "ss (iproute2) is needed here, as on the box"
    with socket.create_server((address, 0)) as held:
        number = held.getsockname()[1]
        url = f"http://127.0.0.1:{number - offset}"
        out = _run({**env, "FAKE_REAL_SS": real}, tmp, "--engine-url", url)
    assert out.returncode != 0
    assert _names_holder(out.stdout, address, number), out.stdout
    assert _changes(tmp) == []


def _one_number_twice():
    """One port number held on two loopback addresses; another number where a test beside this one has it."""
    for _ in range(50):
        held = socket.create_server(("127.0.0.2", 0))
        number = held.getsockname()[1]
        try:
            return held, socket.create_server(("127.0.0.1", number)), number
        except OSError as error:
            held.close()
            if error.errno != errno.EADDRINUSE:
                raise
    raise AssertionError("no port number is free on both loopback addresses")


@linux_only
def test_each_holder_of_one_port_number_is_named(box):
    # `ss` lists by address, so the holder asked for is not always the first (tracker #3843).
    env, _, tmp = box
    held, also, number = _one_number_twice()
    with held, also:
        out = _run(
            {**env, "FAKE_REAL_SS": shutil.which("ss")},
            tmp,
            "--engine-url",
            f"http://127.0.0.1:{number}",
        )
    assert out.returncode != 0
    for address in ("127.0.0.1", "127.0.0.2"):
        assert _names_holder(out.stdout, address, number), out.stdout
    assert _changes(tmp) == []


def test_what_comes_up_during_the_install_is_refused_and_kept(box):
    env, _, tmp = box
    out = _run({**env, "FAKE_INSTALL_RACE": "dreamference-vllm-8000"}, tmp)
    assert out.returncode != 0
    assert "install=FAIL(refused: container dreamference-vllm-8000 exists" in out.stdout
    assert not [c for c in _calls(tmp) if c.startswith(("ragon-admin", "docker rm", "docker stop"))]
    assert _holds(tmp)["containers"] == ["dreamference-vllm-8000"]
    assert list((tmp / "tmp").iterdir()) == []


@pytest.mark.parametrize(
    "outcome",
    [{}, {"FAKE_START_RC": "1"}, {"FAKE_MODEL": "other"}],
    ids=["passed", "start-failed", "model-missing"],
)
def test_the_smoke_removes_all_it_created_and_can_run_again(box, outcome):
    """`server stop` here is the product's: it leaves its containers and their names behind."""
    env, _, tmp = box
    _box_has(tmp, containers=["bystander"], networks=["bridge"], volumes=["data"])
    before = _holds(tmp)
    for _ in range(2):
        out = _run({**env, **outcome}, tmp, "--engine-url", "http://127.0.0.1:8100")
        assert ("install=ok(m1)" in out.stdout) == (not outcome), out.stdout + out.stderr
        assert (out.returncode == 0) == (not outcome) and "refused" not in out.stdout
        assert _holds(tmp) == before
        assert list((tmp / "tmp").iterdir()) == []
    assert _calls(tmp).count("docker stop dreamference-vllm-8100") == 2, "the product's own stop"
    assert _calls(tmp).count("docker stop dreamference-gate-8100") == 2


def test_the_installer_is_told_to_leave_the_host_and_port_8000_alone(box):
    env, _, tmp = box
    assert _run(env, tmp).returncode == 0
    assert [c for c in _calls(tmp) if c.startswith("install.sh")] == []


@pytest.mark.parametrize(
    ("broken", "named", "left"),
    [
        ({"FAKE_STOP_RC": "42"}, "server stop rc 42", []),
        (
            {"FAKE_DOCKER_RM_RC": "1"},
            "container dreamference-vllm-8000 exists",
            [
                "dreamference-gate-8000",
                "dreamference-gmail",
                "dreamference-image-search",
                "dreamference-stt",
                "dreamference-vllm-8000",
            ],
        ),
        (
            {"FAKE_START_EXTRA": "dreamference-other"},
            "container dreamference-other exists",
            ["dreamference-other"],
        ),
        ({"FAKE_RM_RC": "1"}, "cannot be removed", []),
    ],
    ids=["stop-failed", "remove-failed", "not-ours", "home-stuck"],
)
def test_a_failed_clean_up_is_a_failed_check_that_keeps_what_recovery_needs(
    box, broken, named, left
):
    env, _, tmp = box
    out = _run({**env, **broken}, tmp)
    assert out.returncode != 0 and "AMD_LINUX_RELEASE_CHECK PASS" not in out.stdout, out.stdout
    assert "install=FAIL(not cleaned up: " in out.stdout and named in out.stdout, out.stdout
    assert _holds(tmp)["containers"] == left
    (kept,) = (tmp / "tmp").iterdir()
    assert (kept / "install").exists() and (kept / "home/.local/bin/ragon-admin").exists()
    assert str(kept) in out.stderr


UNDONE = (
    *("mktemp", "preflight", "pull", "ctest", "smoke"),
    *("install", "start-early", "start-late", "models"),
)
FINISHED = ("stop", "remove", "tidy", "quick")  # the smoke is over: its clean-up goes on to the end


def _default_signals() -> None:
    for number in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
        signal.signal(number, signal.SIG_DFL)


@linux_only
@pytest.mark.parametrize("to", ["pid", "group"])
@pytest.mark.parametrize("name", ["INT", "TERM", "HUP"])
@pytest.mark.parametrize("stage", [*UNDONE, *FINISHED])
def test_a_signal_at_any_stage_leaves_nothing_behind(box, stage, name, to):
    """The signal goes to the shell on the box (`kill PID`, a dropped ssh) or to all it runs."""
    env, _, tmp = box
    lock = tmp / "gpu.lock"
    out = subprocess.run(
        [
            *("bash", str(SCRIPT), "--remote", "--workdir", str(tmp), "--image", "fixture"),
            *("--gpu-lock", str(lock), "--expect-ids", EXPECTED),
            *("--install-from", str(tmp / "rc"), "--expect-model", MODEL),
        ],
        env={**env, "FAKE_SIGNAL_AT": stage, "FAKE_SIGNAL": name, "FAKE_SIGNAL_TO": to},
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
        start_new_session=True,
        # nohup or a background shell hands pytest INT/HUP as ignored, and a shell cannot trap a
        # signal that was ignored when it started: the box's shell gets the default again (#3454).
        preexec_fn=_default_signals,
    )
    # A step that outlived the check still holds the lock: what it leaves counts too.
    subprocess.run(["flock", "-w", "30", str(lock), "true"], check=True)
    assert (tmp / "boxstate" / "fired").exists(), out.stdout + out.stderr
    assert _holds(tmp) == NOTHING_LEFT, out.stdout + out.stderr
    assert list((tmp / "tmp").iterdir()) == [], out.stdout + out.stderr
    if stage in UNDONE:
        assert out.returncode != 0 and "PASS" not in out.stdout
    if stage == "preflight":
        assert not (tmp / "boxstate" / "preflight-had-tempdir").exists()


def test_the_check_names_what_the_product_names():
    """A container, service, port or path renamed in the product must be renamed in the check."""
    from dreamference.accounts import accounts_service
    from dreamference.chat import (
        google_service,
        image_search_sidecar,
        sidecar_network,
        speech_sidecar,
    )
    from dreamference.config import ports
    from dreamference.node import gate_web_service, node_pool_timer
    from dreamference.node.node_service_file import __file__ as source
    from dreamference.vllm_server import model_gate, psi_guard_unit

    text = SCRIPT.read_text(encoding="utf-8")
    code = "\n".join(x for x in text.splitlines() if not x.lstrip().startswith("#"))
    units = code.split("node_units=(")[1].split(")")[0]
    for unit in (
        f"{psi_guard_unit.PSI_GUARD_UNIT}.service",
        accounts_service.UNIT,
        gate_web_service.UNIT,
        model_gate.APP_SERVER_UNIT,
        model_gate.WEB_UNIT,
    ):
        assert unit in units.split()
    assert node_pool_timer.NAME.startswith("ragon-cluster-node")
    assert "'ragon-cluster-node*'" in units
    removed = code.split("docker rm -f ")[-1].split(">>")[0]
    for container in (
        model_gate.ModelGate.container_name(8000).replace("8000", "$port"),
        google_service.GOOGLE_CONTAINER_NAME,
        image_search_sidecar.IMAGE_SEARCH_CONTAINER_NAME,
        speech_sidecar.STT_CONTAINER_NAME,
    ):
        assert container in removed
    assert f"smoke_network={sidecar_network.SIDECAR_NETWORK} " in code
    assert f"smoke_volume={speech_sidecar.STT_CACHE_VOLUME}\n" in code
    assert f"$(beside {ports.ENGINE_PORT_OFFSET})" in code
    assert f"$(beside {ports.NODE_LINK_PORT_OFFSET})" in code
    # From the source: the test session points the attribute at a scratch folder.
    path = re.search(r'service_path: Path = Path\("(.+)"\)', Path(source).read_text("utf-8"))
    assert path and f'advert="$fs{path.group(1)}"' in code
