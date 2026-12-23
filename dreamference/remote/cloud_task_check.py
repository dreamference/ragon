"""What a Linux primary still lacks to run cloud tasks (tracker #1337).

`ragon-admin cloud on` asks before it turns them on, and `cloud status` shows the answer while they are
on. It is a trial, not a list of settings: the container a task gets is started once, as this user,
and removed. Before a task is claimed only the runtime and the image are asked for (`before_claim`).
"""

import contextlib
import secrets
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_task_rules import IMAGE, TASK_HOME
from dreamference.remote.cloud_task_sandbox import MODEL_ENDPOINT, TASK_ENDPOINT, Sandbox
from dreamference.remote.cloud_task_space import Space
from dreamference.remote.cloud_task_storage import Storage
from dreamference.remote.cloud_task_worker import (
    NO_ROUTE,
    PODMAN,
    RELAY_PORT,
    ROOT,
    TaskWorker,
    ask,
    client_environment,
    find_runtime,
)

USERNS_RULE: Final[Path] = Path("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
RULE_ON: Final[str] = "1"
CHECK_NAME: Final[str] = "ragon-task-check-"  # and a part of its own: two checks can overlap
CHECK_TIMEOUT_S: Final[float] = 60.0
SAID_LIMIT: Final[int] = 300
BUILD_HINT: Final[str] = "Build it with `ragon-admin cloud image`."
# The administrator's one step. The kernel's rule itself stays on: only podman gets a profile.
INSTALL_PODMAN: Final[str] = (
    "An administrator installs podman once: `sudo apt install podman`. It then runs without root."
)
LOAD_PROFILE: Final[str] = (
    "This machine lets a program make user namespaces only with an AppArmor profile for it "
    "(kernel.apparmor_restrict_unprivileged_userns=1). An administrator loads podman's once: "
    "`sudo apparmor_parser -r /etc/apparmor.d/podman`. Leave the setting itself on."
)
NO_RAGON: Final[int] = 41
NO_FOLDER: Final[int] = 42
# The last step asks the relay for something it refuses: its own answer proves the whole way there.
TRIAL: Final[str] = f"""ragon --version || exit {NO_RAGON}
touch /work/trial {TASK_HOME}/trial || exit {NO_FOLDER}
exec 3<>/dev/tcp/127.0.0.1/{RELAY_PORT} || exit {NO_ROUTE}
printf 'GET / HTTP/1.1\\r\\n\\r\\n' >&3
head -n 1 <&3 | grep -q '^HTTP/1.1 403 ' || exit {NO_ROUTE}
"""


def rule_is_on() -> bool:
    """Whether only programs with an AppArmor profile may make user namespaces here."""
    with contextlib.suppress(OSError):
        return USERNS_RULE.read_text(encoding="ascii").strip() == RULE_ON
    return False


def refused(what: str, said: str, runtime: str | None) -> str:
    """What a step was refused; the machine's rule is named only where podman could meet it."""
    text = f"{what}: {said[-SAID_LIMIT:]}" if said else f"{what}."
    return f"{text} {LOAD_PROFILE}" if runtime == PODMAN and rule_is_on() else text


def runtime_problem(said: dict[str, str]) -> str:
    """Why no container runtime is usable, and the one step an administrator takes."""
    if ROOT in said:
        return said[ROOT] + " Use the account Ragon runs under."
    if not said:
        return (
            f"A task runs in a container, and neither podman nor docker is here. {INSTALL_PODMAN}"
        )
    text = "This user can use no container runtime. " + " ".join(
        f"{program}: {error[-SAID_LIMIT:]}." for program, error in said.items()
    )
    if shutil.which(PODMAN) is None:
        return f"{text} {INSTALL_PODMAN}"
    return f"{text} {LOAD_PROFILE}" if rule_is_on() else text


def image_problem(runtime: str) -> str | None:
    """Whether the task image is there."""
    if ask([runtime, "image", "inspect", IMAGE])[0] == 0:
        return None
    return f"The task image is not built. {BUILD_HINT}"


def before_claim() -> tuple[str, str | None]:
    """The runtime a task would run in now, and why a task cannot start; no container is started."""
    runtime, said = find_runtime()
    if runtime is None:
        return "", runtime_problem(said)
    return runtime, image_problem(runtime)


def storage_problem(what: str, error: OSError, folder: Path) -> str:
    """What could not be written for the trial; a full disk is called that."""
    if Storage.full_error(error):
        return f"The disk that holds {folder} is full. Make room on it."
    return f"{what}: {error.strerror or type(error).__name__}."


def container_problem(worker: TaskWorker, folder: Path, name: str) -> str | None:
    """Start the image as a task's container is started, under a name of its own."""
    space = Space(name, folder, folder / "work", folder / "home", name)
    sandbox = Sandbox(model_env={MODEL_ENDPOINT: TASK_ENDPOINT}, worker=worker)
    runtime = worker.runtime
    try:
        done = subprocess.run(
            sandbox.wrap(space, ["bash", "-c", TRIAL]),
            env=client_environment(),
            cwd=folder,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=CHECK_TIMEOUT_S,
            check=False,
        )
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        return refused("The task container did not start", str(error), runtime)
    if done.returncode == 0:
        return None
    said = " ".join(done.stderr.split())
    if done.returncode == NO_RAGON:
        return f"ragon does not run in the task image: {said[-SAID_LIMIT:]} {BUILD_HINT}"
    if done.returncode == NO_FOLDER:
        return f"A task's container cannot write in the task's folder: {said[-SAID_LIMIT:]}"
    if done.returncode == NO_ROUTE:
        return "A task's container does not reach the model relay."
    return refused("The task container did not start", said, runtime)


def problems(state_dir: Path | None = None) -> list[str]:
    """What is missing, in the order a task would meet it; empty when a task can run.

    Args:
        state_dir: The gate's state folder, where the tasks' folders are; the trial's are made there
            too, as a runtime may not reach every folder. None, or one not made yet: a temporary one.
    """
    runtime, said = find_runtime()
    if runtime is None:
        return [runtime_problem(said)]
    place = state_dir if state_dir is not None and state_dir.is_dir() else None
    absent = image_problem(runtime)
    if absent is not None:
        return [absent]
    try:
        with tempfile.TemporaryDirectory(prefix=".ragon-check-", dir=place) as folder:
            wrong = trial_problem(Path(folder))
    except OSError as error:
        where = place or Path(tempfile.gettempdir())
        wrong = storage_problem("The trial's folder could not be made", error, where)
    return [] if wrong is None else [wrong]


def trial_problem(folder: Path) -> str | None:
    """Run one trial in a folder of its own, with a container of its own."""
    for own in ("work", "home"):
        (folder / own).mkdir(mode=0o700)
    name = CHECK_NAME + secrets.token_hex(8)
    worker = TaskWorker(("127.0.0.1", RELAY_PORT), folder)
    try:
        if worker.start():
            return container_problem(worker, folder, name)
        if worker.error is not None:
            shut = "The model relay could not be opened"
            return storage_problem(shut, worker.error, folder.parent)
        return "The model relay could not be opened."
    finally:
        worker.stop(name)
