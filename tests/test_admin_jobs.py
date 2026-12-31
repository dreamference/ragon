"""T10 of specs/DREAMFERENCE_RAGON_ADMIN_UI.md §11: the Admin mode job store, with a fake service manager.

Nothing here reaches the real `systemctl`: `AdminJobs.systemctl` is replaced by a recorder that
keeps the units it was asked to start, and conftest gives every test its own home.
"""

import importlib
import json
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from datetime import UTC, datetime, timedelta
from pathlib import Path, PurePosixPath
from threading import Event

import pytest

from dreamference.admin import jobs as jobs_module
from dreamference.admin import runner as runner_module
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner

ADMIN = {"id": "u-1", "username": "alex"}
OTHER = {"id": "u-2", "username": "sam"}
ADMIN_BIN = "/opt/ragon/bin/ragon-admin"


class FakeServiceManager:
    """Records every `systemctl --user` call and answers `is-active` from its own unit table."""

    def __init__(self, start_code=0):
        self.calls = []
        self.active = set()
        self.start_code = start_code
        self.stop_code = 0

    def __call__(self, arguments):
        arguments = list(arguments)
        self.calls.append(arguments)
        verb, unit = arguments[0], arguments[-1]
        code = {"start": self.start_code, "stop": self.stop_code}.get(verb, 0)
        if verb == "start" and code == 0:
            self.active.add(unit)
        if verb == "stop" and code == 0:
            self.active.discard(unit)
        if verb == "is-active":
            answer = "active" if unit in self.active else "inactive"
            return subprocess.CompletedProcess(arguments, 0, answer + "\n", "")
        return subprocess.CompletedProcess(arguments, code, "", "Unit failed." if code else "")

    def restart_node(self):
        """A node restart ends every unit."""
        self.active.clear()


@pytest.fixture
def manager(monkeypatch):
    fake = FakeServiceManager()
    monkeypatch.setattr(jobs_module.NativeJobUnits, "platform", classmethod(lambda cls: "linux"))
    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(lambda cls, arguments: fake(arguments)))
    if os.name == "nt":
        # A unit file names POSIX paths and refuses a backslash: show it a POSIX job folder.
        render = AdminJobs.render_unit.__func__
        jobs_dir = AdminJobs.jobs_dir.__func__

        def render_unit(cls, admin_bin):
            monkeypatch.setattr(
                cls, "jobs_dir", classmethod(lambda c: PurePosixPath("/var/lib/ragon/jobs"))
            )
            try:
                return render(cls, admin_bin)
            finally:
                monkeypatch.setattr(cls, "jobs_dir", classmethod(jobs_dir))

        monkeypatch.setattr(AdminJobs, "render_unit", classmethod(render_unit))
    return fake


@pytest.fixture
def clock(monkeypatch):
    now = {"t": datetime(2026, 11, 29, 12, 0, tzinfo=UTC)}
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda cls: now["t"]))
    return now


def start(action="models.download", inputs=None, **options):
    request = {
        "node": "node-a",
        "action": action,
        "inputs": inputs or {"model": "m1"},
        "admin": ADMIN,
        **options,
    }
    return AdminJobs.start(request, ADMIN_BIN)


def test_the_store_lives_under_the_test_home():
    assert AdminJobs.jobs_dir() == Path("~/.local/state/dreamference/admin-jobs").expanduser()


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="the systemd template unit is Linux-only by design: its state path must not hold a backslash",
)
def test_start_writes_the_record_and_starts_the_template_unit(manager):
    record = start()
    assert len(record["id"]) == 16 and int(record["id"], 16) >= 0
    assert record["state"] == "queued"
    assert record["admin"] == ADMIN and record["node"] == "node-a"
    assert AdminJobs.read(record["id"]) == record
    assert (AdminJobs.job_dir(record["id"]) / "log.txt").is_file()
    unit = f"ragon-admin-job@{record['id']}.service"
    assert ["start", "--no-block", unit] in manager.calls
    assert ["daemon-reload"] in manager.calls
    template = (AdminJobs.unit_dir() / "ragon-admin-job@.service").read_text(encoding="utf-8")
    assert f"ExecStart={ADMIN_BIN} admin-exec --job %i" in template
    assert "StandardOutput=journal" in template
    assert "StandardError=journal" in template
    assert "StandardOutput=append:" not in template
    assert "StandardError=append:" not in template
    for cap in ("MemoryMax=8G", "MemorySwapMax=0", "RuntimeMaxSec=28800", "TasksMax=4096"):
        assert cap in template
    assert "{" not in template


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="the systemd template unit is Linux-only by design: its state path must not hold a backslash",
)
def test_the_template_is_written_once(manager):
    start()
    start()
    assert manager.calls.count(["daemon-reload"]) == 1


def test_a_unit_path_that_could_break_the_file_is_refused(manager):
    with pytest.raises(ValueError):
        AdminJobs.render_unit("ragon-admin")
    with pytest.raises(ValueError):
        AdminJobs.render_unit("/opt/x\nExecStartPre=/bin/sh")


def test_a_unit_that_cannot_start_leaves_a_failed_record(monkeypatch):
    fake = FakeServiceManager(start_code=1)
    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(lambda cls, arguments: fake(arguments)))
    record = start(inputs={"token": "s3cret"}, secret_fields=("token",))
    assert record["state"] == "failed"
    assert "could not start" in record["note"]
    assert not (AdminJobs.job_dir(record["id"]) / ".secrets.json").exists()


@pytest.mark.parametrize("step", ["prune", "install_unit"])
def test_a_failing_prepare_step_fails_the_job_and_forgets_its_secrets(monkeypatch, step):
    fake = FakeServiceManager()
    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(lambda cls, arguments: fake(arguments)))

    def boom(cls, *arguments):
        raise ValueError("bad path")

    monkeypatch.setattr(AdminJobs, step, classmethod(boom))
    record = start(inputs={"token": "s3cret"}, secret_fields=("token",))
    assert record["state"] == "failed"
    assert "bad path" in record["note"]
    assert AdminJobs.read(record["id"])["state"] == "failed"
    assert not (AdminJobs.job_dir(record["id"]) / ".secrets.json").exists()
    assert not any(c[0] == "start" for c in fake.calls)


def test_a_systemctl_that_raises_fails_the_job_and_forgets_its_secrets(monkeypatch):
    def missing(cls, arguments):
        raise FileNotFoundError("systemctl")

    monkeypatch.setattr(AdminJobs, "install_unit", classmethod(lambda cls, admin_bin: None))
    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(missing))
    record = start(inputs={"token": "s3cret"}, secret_fields=("token",))
    assert record["state"] == "failed"
    assert AdminJobs.read(record["id"])["state"] == "failed"
    assert not (AdminJobs.job_dir(record["id"]) / ".secrets.json").exists()


@pytest.mark.parametrize("failed_file", ["log.txt", ".record.json.*.tmp", "record.json"])
@pytest.mark.parametrize("cleanup_fails", [False, True])
def test_failed_job_file_setup_rolls_back(monkeypatch, failed_file, cleanup_fails):
    private_open = AdminJobs.private_open
    replace = Path.replace
    setup_error = OSError("job file creation failed")

    def fail_open(path, flags):
        assert path.name != ".secrets.json"
        if path.match(failed_file):
            raise setup_error
        return private_open(path, flags)

    def fail_replace(path, target):
        if target.name == failed_file:
            raise setup_error
        return replace(path, target)

    def fail_rmtree(path):
        assert path.parent == AdminJobs.jobs_dir()
        raise PermissionError("job directory removal failed")

    with monkeypatch.context() as patch:
        patch.setattr(AdminJobs, "private_open", staticmethod(fail_open))
        patch.setattr(Path, "replace", fail_replace)
        if cleanup_fails:
            patch.setattr(jobs_module.shutil, "rmtree", fail_rmtree)
        with pytest.raises(OSError) as caught:
            AdminJobs.create("node-1", "models.download", {"hfToken": SECRET}, ADMIN)

    assert caught.value is setup_error
    assert len(list(AdminJobs.jobs_dir().iterdir())) == int(cleanup_fails)
    assert not list(AdminJobs.jobs_dir().glob("*/.secrets.json"))


@pytest.mark.skipif(
    os.name == "nt",
    reason="POSIX umask 0777 directory mode semantics; Windows NTFS ignores umask",
)
@pytest.mark.parametrize("cleanup_fails", [False, True])
def test_failed_job_directory_chmod_preserves_setup_error(monkeypatch, cleanup_fails):
    chmod = Path.chmod
    rmdir = Path.rmdir
    store = AdminJobs.private_dir(AdminJobs.jobs_dir())
    setup_error = PermissionError("job directory chmod failed")

    def fail_chmod(path, mode):
        if path.parent == store:
            raise setup_error
        chmod(path, mode)

    def remove_empty(path):
        assert path.stat().st_mode & 0o777 == 0
        if cleanup_fails:
            raise PermissionError("job directory removal failed")
        rmdir(path)

    def fail_rmtree(path):
        raise PermissionError("cannot read the job directory")

    with monkeypatch.context() as patch:
        patch.setattr(Path, "chmod", fail_chmod)
        patch.setattr(Path, "rmdir", remove_empty)
        patch.setattr(jobs_module.shutil, "rmtree", fail_rmtree)
        previous = os.umask(0o777)
        try:
            with pytest.raises(PermissionError) as caught:
                AdminJobs.create("node-1", "models.download", {}, ADMIN)
        finally:
            os.umask(previous)

    assert caught.value is setup_error
    assert len(list(store.iterdir())) == int(cleanup_fails)
    # The directory this case leaves was made under umask 777: give it its mode back, or pytest
    # cannot remove the test's temporary home and warns "Directory not empty" in later runs.
    for left in store.iterdir():
        left.chmod(0o700)


def test_secrets_never_reach_the_record_but_reach_the_function(manager):
    record = start(inputs={"model": "m1", "token": "s3cret"}, secret_fields=("token",))
    directory = AdminJobs.job_dir(record["id"])
    assert record["inputs"] == {"model": "m1", "token": "<secret>"}
    assert "s3cret" not in (directory / "record.json").read_text()
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(directory / ".secrets.json")
    else:
        assert oct((directory / ".secrets.json").stat().st_mode & 0o777) == "0o600"
    seen = {}

    def function(inputs, progress, log):
        seen.update(inputs)
        return {"ok": True, "once": "a-token-shown-once", "summary": "done"}

    assert AdminJobs.execute(record["id"], function) == 0
    assert seen == {"model": "m1", "token": "s3cret"}
    assert not (directory / ".secrets.json").exists()
    stored = AdminJobs.read(record["id"])
    assert stored["state"] == "done"
    assert stored["result"] == {"ok": True, "summary": "done"}
    every_file = "".join(path.read_text(encoding="utf-8") for path in directory.iterdir())
    assert "s3cret" not in every_file and "a-token-shown-once" not in every_file


class _FailingCloseHandle:
    def __init__(self, inner, path, closed_check):
        self._inner = inner
        self._path = path
        self._closed_check = closed_check

    def write(self, data):
        return self._inner.write(data)

    def __enter__(self):
        self._inner.__enter__()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._inner.flush()
        self._closed_check.append(int(self._path.is_file()))
        self._inner.close()
        raise OSError(28, "No space left on device")


def _track_secrets_fds(monkeypatch):
    real_open = AdminJobs.private_open
    secrets_fds = {}

    def tracking_open(path, flags):
        fd = real_open(path, flags)
        if path.name == ".secrets.json":
            secrets_fds[fd] = path
        return fd

    monkeypatch.setattr(AdminJobs, "private_open", staticmethod(tracking_open))
    return secrets_fds


def _install_secrets_write_failure(monkeypatch, failure):
    closed_check = []
    if failure == "open":
        real_open = AdminJobs.private_open
        monkeypatch.setattr(
            AdminJobs,
            "private_open",
            staticmethod(
                lambda path, flags: (
                    (_ for _ in ()).throw(OSError("secrets open failed"))
                    if path.name == ".secrets.json"
                    else real_open(path, flags)
                )
            ),
        )
        return closed_check
    secrets_fds = _track_secrets_fds(monkeypatch)
    real_fdopen = os.fdopen
    if failure == "fdopen":

        def fail_fdopen(fd, *args, **kwargs):
            if fd in secrets_fds:
                closed_check.append(fd)
                raise OSError("secrets fdopen failed")
            return real_fdopen(fd, *args, **kwargs)

        monkeypatch.setattr(os, "fdopen", fail_fdopen)
    elif failure == "dump":

        def fail_dump(obj, handle, *args, **kwargs):
            handle.write('{"hfToken": "' + SECRET[:14])
            handle.flush()
            closed_check.append(int(secrets_fds[handle.fileno()].is_file()))
            raise OSError(28, "No space left on device")

        monkeypatch.setattr(jobs_module.json, "dump", fail_dump)
    else:
        monkeypatch.setattr(
            os,
            "fdopen",
            lambda fd, *a, **kw: (
                _FailingCloseHandle(real_fdopen(fd, *a, **kw), secrets_fds[fd], closed_check)
                if fd in secrets_fds
                else real_fdopen(fd, *a, **kw)
            ),
        )
    return closed_check


@pytest.mark.parametrize("via_start", [False, True])
@pytest.mark.parametrize("failure", ["open", "fdopen", "dump", "close"])
def test_a_failed_secrets_write_unlinks_secrets_immediately(
    monkeypatch, manager, failure, via_start
):
    checks = _install_secrets_write_failure(monkeypatch, failure)
    with pytest.raises(OSError):
        if via_start:
            start(inputs={"model": "m1", "hfToken": SECRET})
        else:
            AdminJobs.create("node-a", "models.download", {"hfToken": SECRET}, ADMIN)
    if failure == "fdopen":
        with pytest.raises(OSError):
            os.fstat(checks[0])
    elif failure in ("dump", "close"):
        assert checks == [1]
    assert not list(AdminJobs.jobs_dir().glob("*/.secrets.json"))
    assert SECRET[:14] not in every_text(Path.home())
    assert not any(call[0] == "start" for call in manager.calls)


def test_secrets_are_written_under_the_job_lock(monkeypatch):
    secrets_fds = _track_secrets_fds(monkeypatch)
    real_dump = json.dump
    blocked = []

    def check_locked_dump(obj, handle, *args, **kwargs):
        lock_path = secrets_fds[handle.fileno()].with_name(".lock")
        with lock_path.open("a", encoding="utf-8") as probe:
            try:
                jobs_module.FileLock.lock(probe, wait=False)
            except BlockingIOError:
                blocked.append(True)
            else:
                jobs_module.FileLock.unlock(probe)
        return real_dump(obj, handle, *args, **kwargs)

    monkeypatch.setattr(jobs_module.json, "dump", check_locked_dump)
    record = AdminJobs.create("node-a", "models.download", {"hfToken": SECRET}, ADMIN)
    assert blocked == [True]
    with (AdminJobs.job_dir(record["id"]) / ".lock").open("a", encoding="utf-8") as probe:
        jobs_module.FileLock.lock(probe, wait=False)
        jobs_module.FileLock.unlock(probe)


def _finalize_job(job_id, final_state, clock):
    if final_state == "cancelled":
        AdminJobs.cancel(job_id, OTHER)
    elif final_state == "failed":
        AdminJobs.finish(job_id, "failed", note="aborted")
    elif final_state == "done":
        AdminJobs.finish(job_id, "done", {"ok": True})
    else:
        clock["t"] += timedelta(minutes=6)
        AdminJobs.interrupt(job_id)


@pytest.mark.parametrize("via_start", [False, True])
@pytest.mark.parametrize("final_state", ["cancelled", "failed", "done", "interrupted"])
def test_a_job_finalized_before_secrets_creation_leaves_no_secrets(
    monkeypatch, manager, clock, final_state, via_start
):
    real_write = AdminJobs.write.__func__
    fired = []

    def write_then_finalize(cls, record):
        real_write(cls, record)
        if not fired:
            fired.append(record["id"])
            _finalize_job(record["id"], final_state, clock)

    monkeypatch.setattr(AdminJobs, "write", classmethod(write_then_finalize))
    if via_start:
        created = start(inputs={"model": "m1", "hfToken": SECRET}, cancellable=True)
    else:
        created = AdminJobs.create(
            "node-a", "models.download", {"hfToken": SECRET}, ADMIN, cancellable=True
        )
    assert created["state"] == final_state
    assert AdminJobs.read(created["id"])["state"] == final_state
    assert not list(AdminJobs.jobs_dir().glob("*/.secrets.json"))
    assert SECRET not in every_text(Path.home())
    assert not any(call[0] == "start" for call in manager.calls)


@pytest.mark.parametrize("final_state", ["cancelled", "failed"])
def test_a_job_finalized_during_secrets_creation_leaves_no_secrets(
    monkeypatch, manager, clock, final_state
):
    import threading

    real_open = AdminJobs.private_open
    real_lock = jobs_module.FileLock.lock.__func__
    creating_secrets = threading.Event()
    contending = threading.Event()
    target_id = []
    errors = []

    def open_under_contention(path, flags):
        if path.name == ".secrets.json":
            target_id.append(path.parent.name)
            creating_secrets.set()
            assert contending.wait(timeout=5)
        return real_open(path, flags)

    def signal_on_second_lock(cls, handle, wait=True):
        if creating_secrets.is_set() and wait:
            contending.set()
        return real_lock(cls, handle, wait=wait)

    def competitor():
        try:
            assert creating_secrets.wait(timeout=5)
            _finalize_job(target_id[0], final_state, clock)
        except BaseException as exc:  # noqa: BLE001
            errors.append(exc)

    monkeypatch.setattr(AdminJobs, "private_open", staticmethod(open_under_contention))
    monkeypatch.setattr(jobs_module.FileLock, "lock", classmethod(signal_on_second_lock))
    worker = threading.Thread(target=competitor, daemon=True)
    worker.start()
    record = AdminJobs.create(
        "node-a", "models.download", {"hfToken": SECRET}, ADMIN, cancellable=True
    )
    worker.join(timeout=5)
    assert not worker.is_alive() and not errors
    assert AdminJobs.read(record["id"])["state"] == final_state
    assert not list(AdminJobs.jobs_dir().glob("*/.secrets.json"))
    assert SECRET not in every_text(Path.home())


def test_a_record_replaced_as_final_during_secrets_write_forgets_secrets(monkeypatch):
    secrets_fds = _track_secrets_fds(monkeypatch)
    real_dump = json.dump

    def dump_and_replace_record(obj, handle, *args, **kwargs):
        real_dump(obj, handle, *args, **kwargs)
        handle.flush()
        job_id = secrets_fds[handle.fileno()].parent.name
        stored = AdminJobs.read(job_id)
        AdminJobs.write({**stored, "state": "cancelled", "ended": AdminJobs.stamp()})

    monkeypatch.setattr(jobs_module.json, "dump", dump_and_replace_record)
    record = AdminJobs.create(
        "node-a", "models.download", {"hfToken": SECRET}, ADMIN, cancellable=True
    )
    assert record["state"] == "cancelled"
    assert not list(AdminJobs.jobs_dir().glob("*/.secrets.json"))
    assert SECRET not in every_text(Path.home())


def test_progress_is_clamped_and_the_stage_is_one_line(manager):
    record = start()
    states = []

    def function(inputs, progress, log):
        progress(40, "fetching\nshard 2 of 5")
        states.append(AdminJobs.read(record["id"]))
        progress(250, "verifying")
        states.append(AdminJobs.read(record["id"]))
        log("all shards verified")
        return {"ok": True}

    AdminJobs.execute(record["id"], function)
    assert states[0]["state"] == "running"
    assert states[0]["progress"] == 40 and states[0]["stage"] == "fetching shard 2 of 5"
    assert states[1]["progress"] == 100
    assert AdminJobs.read_log(record["id"])[0] == "all shards verified\n"


def test_a_job_without_progress_has_none(manager):
    record = start()
    AdminJobs.execute(record["id"], lambda inputs, progress, log: {"ok": True})
    assert "progress" not in AdminJobs.read(record["id"])


def test_a_failing_function_ends_the_job_failed(manager):
    record = start()

    def function(inputs, progress, log):
        raise RuntimeError("disk full")

    assert AdminJobs.execute(record["id"], function) == 1
    stored = AdminJobs.read(record["id"])
    assert stored["state"] == "failed" and stored["result"]["error"] == "disk full"
    assert "RuntimeError: disk full" in AdminJobs.read_log(record["id"])[0]
    second = start()
    assert AdminJobs.execute(second["id"], lambda inputs, progress, log: {"ok": False}) == 1
    assert AdminJobs.read(second["id"])["state"] == "failed"


@pytest.mark.parametrize("damage", ["corrupt", "mismatched"])
def test_execute_discards_secrets_under_lock_for_an_unreadable_record(monkeypatch, damage):
    record = AdminJobs.create("node-a", "models.download", {"hfToken": SECRET}, ADMIN)
    directory = AdminJobs.job_dir(record["id"])
    record_path = directory / "record.json"
    secrets_path = directory / ".secrets.json"
    assert secrets_path.is_file()
    other_id = f"{int(record['id'], 16) ^ 1:016x}"
    record_contents = "{" if damage == "corrupt" else json.dumps({**record, "id": other_id})
    record_path.write_text(record_contents, encoding="utf-8")
    assert AdminJobs.read(record["id"]) is None

    unlink = os.unlink

    def check_locked_unlink(path, *, dir_fd=None):
        if Path(path).name == secrets_path.name:
            with (
                (directory / ".lock").open("a", encoding="utf-8") as probe,
                pytest.raises(BlockingIOError),
            ):
                jobs_module.FileLock.lock(probe, wait=False)
        unlink(path, dir_fd=dir_fd)

    def unexpected_action(*args, **kwargs):
        pytest.fail("execute ran an action with an unreadable job record")

    monkeypatch.setattr(os, "unlink", check_locked_unlink)
    assert AdminJobs.execute(record["id"], unexpected_action) == 1
    assert not secrets_path.exists()
    assert record_path.read_text(encoding="utf-8") == record_contents


def test_cancel_stops_the_unit_and_the_function_cannot_overwrite_it(manager):
    record = start(cancellable=True)
    unit = AdminJobs.unit_name(record["id"])

    def function(inputs, progress, log):
        AdminJobs.cancel(record["id"], OTHER)
        progress(90, "late")
        return {"ok": True}

    assert AdminJobs.execute(record["id"], function) == 1
    stored = AdminJobs.read(record["id"])
    assert stored["state"] == "cancelled"
    assert stored["cancelled_by"] == OTHER and stored["ended"]
    assert "progress" not in stored
    assert ["stop", "--no-block", unit] in manager.calls


def test_cancel_logs_a_failed_stop(manager):
    manager.stop_code = 1
    record = start(cancellable=True)
    job_id = record["id"]

    cancelled = AdminJobs.cancel(job_id, OTHER)

    assert cancelled["state"] == "cancelled"
    assert AdminJobs.unit_name(job_id) in manager.active
    log, _ = AdminJobs.read_log(job_id)
    assert "could not stop the job's unit (exit code 1)" in log


def test_cancel_before_the_unit_ran_keeps_the_function_from_running(manager):
    record = start(cancellable=True)
    AdminJobs.cancel(record["id"], ADMIN)
    ran = []
    assert (
        AdminJobs.execute(record["id"], lambda inputs, progress, log: ran.append(1) or {"ok": True})
        == 1
    )
    assert not ran and AdminJobs.read(record["id"])["state"] == "cancelled"


def test_cancel_is_refused_without_a_cancel_button_or_after_the_end(manager):
    fixed = start(action="forge.restore", cancellable=False)
    with pytest.raises(ValueError, match="no cancel"):
        AdminJobs.cancel(fixed["id"], ADMIN)
    assert AdminJobs.read(fixed["id"])["state"] == "queued"
    ended = start(cancellable=True)
    AdminJobs.execute(ended["id"], lambda inputs, progress, log: {"ok": True})
    with pytest.raises(ValueError, match="already ended"):
        AdminJobs.cancel(ended["id"], ADMIN)
    with pytest.raises(ValueError, match="no such job"):
        AdminJobs.cancel("0123456789abcdef", ADMIN)
    assert not AdminJobs.job_dir("0123456789abcdef").exists()


def test_a_start_that_leaves_cancellable_out_gets_no_cancel(manager):
    record = start()
    assert record["cancellable"] is False
    with pytest.raises(ValueError, match="no cancel"):
        AdminJobs.cancel(record["id"], ADMIN)


SECRET = "hf_PlantedSecret0123456789"


def private_files(directory):
    """Every file and folder of a job, with its mode."""
    found = {directory: directory.stat().st_mode & 0o777}
    for path in directory.iterdir():
        found[path] = path.stat().st_mode & 0o777
    return found


def every_text(home):
    """Every byte written under the test home, as text, but the 0600 secrets kept until the start."""
    chunks = []
    for path in home.rglob("*"):
        if not path.is_file() or path.name == ".secrets.json":
            continue
        try:
            chunks.append(path.read_bytes().decode("utf-8", "replace"))
        except PermissionError:
            # Windows refuses a read of a lock sentinel another handle holds a byte-range lock on;
            # those files are empty. Any other unreadable file must still fail the check.
            if sys.platform != "win32" or not path.name.endswith(".lock"):
                raise
    return "".join(chunks)


def test_t12_a_secret_in_an_exception_reaches_neither_the_log_nor_the_record(manager):
    record = start(inputs={"model": "m1", "hfToken": SECRET}, secret_fields=("hfToken",))

    def function(inputs, progress, log):
        argv = ["hf", "download", "m1", "--token", inputs["hfToken"]]
        raise subprocess.CalledProcessError(1, argv)

    assert AdminJobs.execute(record["id"], function) == 1
    stored = AdminJobs.read(record["id"])
    assert stored["state"] == "failed"
    assert "'--token', '<secret>'" in stored["result"]["error"]
    log, _ = AdminJobs.read_log(record["id"])
    assert "CalledProcessError" in log and "<secret>" in log
    assert SECRET not in every_text(Path.home())


def test_t12_a_secret_in_a_log_line_stage_or_result_is_scrubbed(manager):
    record = start(inputs={"model": "m1", "botToken": SECRET})

    def function(inputs, progress, log):
        log(f"running with {inputs['botToken']}")
        progress(50, f"stage {inputs['botToken']}")
        assert SECRET not in AdminJobs.read(record["id"])["stage"]
        return {"ok": True, "summary": f"used {inputs['botToken']}", "items": [inputs["botToken"]]}

    assert AdminJobs.execute(record["id"], function) == 0
    stored = AdminJobs.read(record["id"])
    assert stored["inputs"]["botToken"] == "<secret>"
    assert stored["result"] == {"ok": True, "summary": "used <secret>", "items": ["<secret>"]}
    assert "running with <secret>" in AdminJobs.read_log(record["id"])[0]
    assert SECRET not in every_text(Path.home())


@pytest.mark.parametrize("fails", [False, True])
@pytest.mark.parametrize(
    "secret",
    [SECRET, f"{SECRET}\nanother planted line", f"{SECRET}  with spaces"],
    ids=["single_line", "multiline", "repeated_spaces"],
)
def test_runner_captures_job_output_and_scrubs_all_persisted_outputs(manager, capfd, fails, secret):
    record = start(inputs={"model": "m1", "credential": secret}, secret_fields=("credential",))
    job_id = record["id"]

    def function(inputs, progress, log):
        secret = inputs["credential"]
        print(f"stdout: {secret}")
        print(f"stderr: {secret}", file=sys.stderr)
        os.write(1, f"fd 1: {secret}\n".encode())
        os.write(2, f"fd 2: {secret}\n".encode())
        progress(50, f"using {secret}")
        log(f"hook: {secret}")
        if fails:
            raise RuntimeError(f"failed with {secret}")
        return {"ok": True, "fields": {"credential": secret}}

    assert AdminRunner.run_job(job_id, function) == int(fails)
    stored = AdminJobs.read(job_id)
    assert stored["stage"] == "using <secret>"
    text = (AdminJobs.job_dir(job_id) / "log.txt").read_text(encoding="utf-8")
    assert set(text.splitlines()) >= {
        "stdout: <secret>",
        "stderr: <secret>",
        "fd 1: <secret>",
        "fd 2: <secret>",
        "hook: <secret>",
    }
    if fails:
        assert stored["state"] == "failed"
        assert stored["result"] == {"ok": False, "error": "failed with <secret>"}
        assert "error: RuntimeError: failed with <secret>" in text
    else:
        assert stored["state"] == "done"
        assert stored["result"] == {"ok": True, "fields": {"credential": "<secret>"}}
    out, err = capfd.readouterr()
    persisted = out + err + text + json.dumps(stored)
    assert SECRET not in persisted
    assert all(line not in persisted for line in secret.splitlines())


@pytest.mark.parametrize("writer", ["stdout", "stderr", "fd1", "fd2"])
@pytest.mark.parametrize(
    "prefix_len",
    [jobs_module.UNIT_LINE_MAX_BYTES - 10, 4096 - 10],
    ids=["line_cap_64k", "pipe_chunk_4k"],
)
@pytest.mark.parametrize(
    "secret",
    [SECRET, f"{SECRET}\nanother planted line"],
    ids=["single_line", "multiline"],
)
def test_runner_scrubs_secrets_straddling_line_cap_and_read_boundaries(
    manager, writer, prefix_len, secret
):
    record = start(inputs={"model": "m1", "credential": secret}, secret_fields=("credential",))
    job_id = record["id"]

    def function(inputs, progress, log):
        payload = "x" * prefix_len + inputs["credential"] + "tail"
        if writer == "stdout":
            sys.stdout.write(payload)
            sys.stdout.flush()
        elif writer == "stderr":
            sys.stderr.write(payload)
            sys.stderr.flush()
        elif writer == "fd1":
            os.write(1, payload.encode())
        else:
            os.write(2, payload.encode())
        return {"ok": True}

    assert AdminRunner.run_job(job_id, function) == 0
    text = (AdminJobs.job_dir(job_id) / "log.txt").read_text(encoding="utf-8")
    joined = text.replace("\n", "")
    assert SECRET not in text
    assert SECRET not in joined
    assert SECRET[:10] not in joined and SECRET[10:] not in joined
    assert "another planted line" not in joined
    assert joined == "x" * prefix_len + "<secret>tail"
    assert SECRET not in every_text(Path.home())


def test_live_log_replaces_a_long_overlap_at_the_line_cap(manager, monkeypatch):
    hidden = {"first": "ABC", "second": "BCA", "third": "CAB"}
    record = start(inputs=hidden, secret_fields=tuple(hidden))
    job_id = record["id"]
    prefix = b"." * (jobs_module.UNIT_LINE_MAX_BYTES - len(b"<secret>"))
    reads = [prefix[offset : offset + 4096] for offset in range(0, len(prefix), 4096)]
    reads.append(b"ABC" * 8)

    def chunks():
        yield from reads
        live, _ = AdminJobs.read_log(job_id)
        assert live == prefix.decode() + "<secret>\n"
        yield b"A"
        yield b"BC next: BC"
        yield b"A done"
        yield b""

    stream = chunks()
    monkeypatch.setattr(AdminJobs, "_read_pipe_chunk", staticmethod(lambda fd: next(stream)))
    reader, writer = os.pipe()
    os.close(writer)  # Make the descriptor readable while the fixture supplies the chunks.
    AdminJobs._drain_unit_output([reader], job_id, hidden)
    text, _ = AdminJobs.read_log(job_id)
    assert text == prefix.decode() + "<secret>\n<secret> next: <secret> done\n"


def test_runner_scrubs_utf8_and_overlapping_secrets_across_chunk_splits(manager):
    utf8_secret = f"{SECRET}-\U0001f511-\u00e9"
    short_secret = "12ABCD_short_secret"
    long_secret = "CD_short_secret_EXTENDED"
    trailing_nl_secret = f"{SECRET}_line\n"
    record = start(
        inputs={
            "model": "m1",
            "s_utf8": utf8_secret,
            "s_short": short_secret,
            "s_long": long_secret,
            "s_nl": trailing_nl_secret,
        },
        secret_fields=("s_utf8", "s_short", "s_long", "s_nl"),
    )
    job_id = record["id"]
    # Position the 4-byte emoji so byte 4096 splits inside its UTF-8 sequence.
    utf8_prefix_bytes = 4096 - len(f"{SECRET}-".encode()) - 2

    def function(inputs, progress, log):
        os.write(1, (b"a" * utf8_prefix_bytes) + inputs["s_utf8"].encode() + b" done\n")
        os.write(1, b"overlap: 12AB" + inputs["s_long"].encode() + b"\n")
        log(f"hook trailing nl: {inputs['s_nl']}")
        return {"ok": True}

    assert AdminRunner.run_job(job_id, function) == 0
    text, _ = AdminJobs.read_log(job_id)
    joined = text.replace("\n", "")
    for leaked in (utf8_secret, SECRET, short_secret, long_secret, trailing_nl_secret.strip()):
        assert leaked not in text and leaked not in joined
    assert "<secret> done" in text
    assert "overlap: 12AB<secret>" in text
    assert "hook trailing nl: <secret>" in text

    crlf_secret = f"{SECRET}\r\ncrlf planted line"
    second = start(inputs={"model": "m1", "credential": crlf_secret}, secret_fields=("credential",))

    def exit_with_secret(inputs, progress, log):
        os.write(1, f"lf variant: {SECRET}\ncrlf planted line\n".encode())
        raise SystemExit(f"aborted {inputs['credential']}")

    assert AdminRunner.run_job(second["id"], exit_with_secret) == 1
    second_stored = AdminJobs.read(second["id"])
    second_log, _ = AdminJobs.read_log(second["id"])
    assert second_stored["state"] == "failed"
    assert second_stored["result"] == {"ok": False, "error": "aborted <secret>"}
    assert "lf variant: <secret>" in second_log
    assert SECRET not in every_text(Path.home())
    assert "crlf planted line" not in every_text(Path.home())


def test_multiline_secret_job_streams_live_output_in_order_without_tempfiles(manager, monkeypatch):
    monkeypatch.setattr(jobs_module, "LOG_CAP_BYTES", 2048)
    monkeypatch.setattr(
        runner_module.tempfile,
        "TemporaryFile",
        lambda *args, **kwargs: pytest.fail("run_job must stream without TemporaryFile"),
    )
    secret = f"{SECRET}\nanother planted line"
    record = start(inputs={"model": "m1", "credential": secret}, secret_fields=("credential",))
    job_id = record["id"]
    first_live_logged = Event()
    scrubbed_live_logged = Event()
    first_half_drained = Event()
    append_log = AdminJobs._append_log
    advance_scrubbed = AdminJobs._advance_scrubbed
    first_half = f"live stderr: {SECRET}\n"

    def observe_append(target_id, lines, hidden=None):
        append_log(target_id, lines, hidden)
        if "live stdout before return" in lines:
            first_live_logged.set()
        if "live stderr: <secret>" in lines:
            scrubbed_live_logged.set()

    def observe_advance(cls, scrubbed, raw, hidden, compiled, *, flush_all=False):
        result = advance_scrubbed(scrubbed, raw, hidden, compiled, flush_all=flush_all)
        if result[1].endswith(f"{SECRET}\n"):
            first_half_drained.set()
        return result

    monkeypatch.setattr(AdminJobs, "_append_log", staticmethod(observe_append))
    monkeypatch.setattr(AdminJobs, "_advance_scrubbed", classmethod(observe_advance))

    def function(inputs, progress, log):
        for index in range(120):
            print(f"verbose preamble {index:03d}")
        print("live stdout before return", flush=True)
        assert first_live_logged.wait(timeout=5)
        os.write(2, first_half.encode())
        assert first_half_drained.wait(timeout=5)
        mid_log, _ = AdminJobs.read_log(job_id)
        assert "live stdout before return" in mid_log
        assert SECRET not in mid_log
        os.write(2, b"another planted line\n")
        assert scrubbed_live_logged.wait(timeout=5)
        live_log, _ = AdminJobs.read_log(job_id)
        assert "live stderr: <secret>" in live_log
        assert len(live_log.encode()) <= 2048
        assert SECRET not in live_log and "another planted line" not in live_log
        assert SECRET not in every_text(Path.home())
        log("hook after live output")
        return {"ok": True}

    assert AdminRunner.run_job(job_id, function) == 0
    text, _ = AdminJobs.read_log(job_id)
    assert len(text.encode()) <= 2048
    assert SECRET not in text and "another planted line" not in text
    lines = text.splitlines()
    assert lines.index("live stdout before return") < lines.index("hook after live output")
    assert "live stderr: <secret>" in lines


def test_fields_named_like_a_secret_are_hidden_when_the_caller_leaves_them_out(manager):
    record = start(inputs={"model": "m1", "password": "pw-1", "backupPassphrase": "pp-1"})
    assert record["inputs"] == {
        "model": "m1",
        "password": "<secret>",
        "backupPassphrase": "<secret>",
    }
    assert "pw-1" not in every_text(Path.home())


def test_the_store_folders_and_files_are_private_whatever_the_umask(manager):
    previous = os.umask(0o002)
    try:
        record = start(inputs={"model": "m1", "token": SECRET}, cancellable=True)
        AdminJobs.execute(record["id"], lambda inputs, progress, log: log("line") or {"ok": True})
        AdminJobs.index_record(AdminJobs.read(record["id"]))
    finally:
        os.umask(previous)
    directory = AdminJobs.job_dir(record["id"])
    modes = private_files(directory)
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(AdminJobs.jobs_dir())
        assert is_private_path(directory)
        modes.pop(directory)
        assert {path.name for path in modes} >= {"record.json", "log.txt", ".lock"}
        assert all(is_private_path(path) for path in modes)
        assert is_private_path(AdminJobs.index_path())
    else:
        assert AdminJobs.jobs_dir().stat().st_mode & 0o777 == 0o700
        assert modes.pop(directory) == 0o700
        assert {path.name for path in modes} >= {"record.json", "log.txt", ".lock"}
        assert set(modes.values()) == {0o600}
        assert AdminJobs.index_path().stat().st_mode & 0o777 == 0o600


def test_a_job_id_never_builds_a_path_outside_the_store():
    for bad in ("../../etc", "0123456789ABCDEF", "abc", None):
        with pytest.raises(ValueError):
            AdminJobs.job_dir(bad)


def test_a_restart_marks_running_jobs_interrupted(manager, clock):
    running = start()
    manager.active.add(AdminJobs.unit_name(running["id"]))
    AdminJobs.update(running["id"], lambda record: record.update(state="running") or True)
    fresh = start()
    manager.restart_node()
    # A queued job whose unit has had no time to come up is left alone.
    assert AdminJobs.mark_interrupted() == [running["id"]]
    stored = AdminJobs.read(running["id"])
    assert stored["state"] == "interrupted" and stored["ended"] == "2026-11-29T12:00:00Z"
    assert AdminJobs.read(fresh["id"])["state"] == "queued"
    clock["t"] += timedelta(minutes=6)
    assert AdminJobs.status(fresh["id"])["state"] == "interrupted"


def test_the_next_start_settles_interrupted_jobs(manager):
    first = start()
    AdminJobs.update(first["id"], lambda record: record.update(state="running") or True)
    manager.restart_node()
    start()
    assert AdminJobs.read(first["id"])["state"] == "interrupted"


def test_status_leaves_a_live_job_alone(manager):
    record = start()
    AdminJobs.update(record["id"], lambda r: r.update(state="running") or True)
    assert AdminJobs.status(record["id"])["state"] == "running"


def finished_job(clock, minutes_ago=0, **options):
    record = start(**options)
    clock["t"] -= timedelta(minutes=minutes_ago)
    AdminJobs.execute(record["id"], lambda inputs, progress, log: {"ok": True})
    clock["t"] += timedelta(minutes=minutes_ago)
    return record


def test_history_keeps_200_jobs_and_prunes_when_a_new_job_starts(manager, clock):
    ids = []
    for _ in range(205):
        clock["t"] += timedelta(seconds=1)
        ids.append(finished_job(clock)["id"])
    clock["t"] += timedelta(seconds=1)
    newest = start()
    kept = {record["id"] for record in AdminJobs.records()}
    # The new job counts as one of the 200, so the 6 oldest go.
    assert len(kept) == 200 and newest["id"] in kept
    assert not kept & set(ids[:6]) and set(ids[6:]) <= kept
    assert not any(AdminJobs.job_dir(job_id).exists() for job_id in ids[:6])


def test_history_drops_jobs_older_than_90_days_but_never_an_open_one(manager, clock):
    old = finished_job(clock)
    stuck = start()
    manager.active.add(AdminJobs.unit_name(stuck["id"]))
    clock["t"] += timedelta(days=91)
    recent = finished_job(clock)
    start()
    assert AdminJobs.read(old["id"]) is None
    assert AdminJobs.read(stuck["id"])["state"] == "queued"
    assert AdminJobs.read(recent["id"])["state"] == "done"


@pytest.mark.parametrize("obstacle", ["subdirectory", "unlink_failure"])
@pytest.mark.parametrize("via_start", [False, True])
def test_pruning_continues_after_a_job_directory_error(
    manager, clock, monkeypatch, obstacle, via_start
):
    older = finished_job(clock)
    clock["t"] += timedelta(seconds=1)
    job_id = finished_job(clock)["id"]
    record = AdminJobs.read(job_id)
    assert record is not None
    directory = AdminJobs.job_dir(job_id)
    stray = directory / "stray"
    if obstacle == "subdirectory":
        stray.mkdir()
        (stray / "keep").touch()
    else:
        stray.touch()
        original_unlink = os.unlink
        identity = directory.stat().st_ino

        def unlink(path, *, dir_fd=None):
            if path == stray or (
                dir_fd is not None and path == stray.name and os.fstat(dir_fd).st_ino == identity
            ):
                raise PermissionError("test obstruction")
            original_unlink(path, dir_fd=dir_fd)

        monkeypatch.setattr(os, "unlink", unlink)
    clock["t"] += timedelta(days=91)
    if via_start:
        newest = start()
        assert newest["state"] == "queued"
        assert AdminJobs.unit_name(newest["id"]) in manager.active
    else:
        assert AdminJobs.prune() == [older["id"]]

    assert not AdminJobs.job_dir(older["id"]).exists()
    assert AdminJobs.read(job_id) == record
    if obstacle == "subdirectory":
        assert (stray / "keep").is_file()
        (stray / "keep").unlink()
        stray.rmdir()
    else:
        assert stray.is_file()
        monkeypatch.setattr(os, "unlink", original_unlink)

    assert AdminJobs.prune() == [job_id]
    assert not directory.exists()


@pytest.mark.parametrize("via_start", [False, True])
def test_pruning_continues_after_concurrent_job_removal(manager, clock, monkeypatch, via_start):
    older = finished_job(clock)
    clock["t"] += timedelta(seconds=1)
    directory = AdminJobs.job_dir(finished_job(clock)["id"])
    original_rmdir = os.rmdir

    def rmdir(path, *, dir_fd=None):
        if path in (directory, directory.name):
            original_rmdir(path, dir_fd=dir_fd)
        original_rmdir(path, dir_fd=dir_fd)

    monkeypatch.setattr(os, "rmdir", rmdir)
    clock["t"] += timedelta(days=91)
    if via_start:
        newest = start()
        assert newest["state"] == "queued"
        assert AdminJobs.unit_name(newest["id"]) in manager.active
    else:
        assert AdminJobs.prune() == [older["id"]]

    assert not AdminJobs.job_dir(older["id"]).exists()
    assert not directory.exists()


@pytest.mark.parametrize("fail_recovery", [False, True])
def test_pruning_retries_after_final_directory_removal_fails(
    manager, clock, monkeypatch, fail_recovery
):
    job_id = finished_job(clock)["id"]
    record = AdminJobs.read(job_id)
    assert record is not None
    directory = AdminJobs.job_dir(job_id)
    stray = directory / "stray"
    original_rmdir = os.rmdir
    original_replace = os.replace

    def rmdir(path, *, dir_fd=None):
        if path in (directory, directory.name):
            stray.touch()
        original_rmdir(path, dir_fd=dir_fd)

    def replace(src, dst, **kwargs):
        if dst in (directory / "record.json", "record.json"):
            raise PermissionError("test recovery failure")
        original_replace(src, dst, **kwargs)

    clock["t"] += timedelta(days=91)
    with monkeypatch.context() as patch:
        patch.setattr(os, "rmdir", rmdir)
        if fail_recovery:
            patch.setattr(os, "replace", replace)
        assert AdminJobs.prune() == []

    assert stray.is_file()
    assert AdminJobs.records() == [record]
    assert AdminJobs.status(job_id) == record
    stray.unlink()

    assert AdminJobs.prune() == [job_id]
    assert not directory.exists()
    assert not list(AdminJobs.jobs_dir().iterdir())


@pytest.mark.skipif(
    os.name == "nt",
    reason="POSIX rmdir(2) ENOTDIR semantics; Win32 RemoveDirectoryW removes directory symlinks",
)
def test_pruning_does_not_follow_a_job_directory_substituted_during_removal(
    manager, clock, monkeypatch, tmp_path
):
    job_id = finished_job(clock)["id"]
    record = AdminJobs.read(job_id)
    directory = AdminJobs.job_dir(job_id)
    parked = tmp_path / "original"
    outside = tmp_path / "outside"
    outside.mkdir()
    target = tmp_path / "target"
    target.write_text("untouched", encoding="utf-8")
    target.chmod(0o644)
    staging = outside / f".record.json.{os.getpid()}.tmp"
    staging.symlink_to(target)
    original_rmdir = os.rmdir

    def rmdir(path, *, dir_fd=None):
        if path in (directory, directory.name):
            directory.rename(parked)
            directory.symlink_to(outside, target_is_directory=True)
        original_rmdir(path, dir_fd=dir_fd)

    clock["t"] += timedelta(days=91)
    with monkeypatch.context() as patch:
        patch.setattr(os, "rmdir", rmdir)
        assert AdminJobs.prune() == []

    assert target.read_text(encoding="utf-8") == "untouched"
    assert target.stat().st_mode & 0o777 == 0o644
    assert list(outside.iterdir()) == [staging]
    assert staging.is_symlink()
    assert AdminJobs.records() == [record]
    assert AdminJobs.prune() == []
    assert directory.is_symlink()

    directory.unlink()
    directory.mkdir()
    assert AdminJobs.prune() == []
    assert directory.is_dir()
    assert AdminJobs.records() == [record]
    directory.rmdir()

    parked.rename(directory)
    assert AdminJobs.prune() == [job_id]
    assert not directory.exists()
    assert not list(AdminJobs.jobs_dir().iterdir())


def test_the_log_keeps_its_end_under_the_cap(manager):
    record = start()
    path = AdminJobs.job_dir(record["id"]) / "log.txt"
    path.write_text("".join(f"line {n:06d}\n" for n in range(1000)), encoding="utf-8")
    assert AdminJobs.cap_log(record["id"], cap=1000)
    text = path.read_text(encoding="utf-8")
    assert len(text) <= 1000 and text.endswith("line 000999\n") and text.startswith("line ")
    assert not AdminJobs.cap_log(record["id"], cap=1000)
    assert jobs_module.LOG_CAP_BYTES == 5 * 1024 * 1024


def test_capping_preserves_a_concurrent_log_hook_append(manager, monkeypatch):
    job_id = start()["id"]
    path = AdminJobs.job_dir(job_id) / jobs_module.LOG_FILE
    path.write_text("old line\n" * 200 + "recent line\n", encoding="utf-8")
    writer_ready = Event()
    lock = jobs_module.FileLock.lock
    open_path = Path.open

    def observe_contention(handle, wait=True):
        try:
            lock(handle, wait=False)
        except BlockingIOError:
            writer_ready.set()
            lock(handle, wait=wait)

    def append_line():
        try:
            AdminJobs.log_hook(job_id)("concurrent line")
        finally:
            writer_ready.set()

    with ThreadPoolExecutor(max_workers=1) as pool:

        def open_log(self, *args, **kwargs):
            handle = open_path(self, *args, **kwargs)
            if self == path and args == ("r+b",):
                write = handle.write

                def write_after_append_attempt(data):
                    # The capper has read the tail. Let the writer reach the lock or finish.
                    pending.append(pool.submit(append_line))
                    assert writer_ready.wait(timeout=5)
                    return write(data)

                monkeypatch.setattr(handle, "write", write_after_append_attempt)
            return handle

        pending = []
        monkeypatch.setattr(Path, "open", open_log)
        monkeypatch.setattr(jobs_module.FileLock, "lock", observe_contention)
        assert AdminJobs.cap_log(job_id, cap=1000)
        pending[0].result(timeout=5)

    assert path.read_text(encoding="utf-8").endswith("recent line\nconcurrent line\n")


def test_capping_preserves_a_concurrent_unit_output_append(manager, monkeypatch):
    monkeypatch.setattr(jobs_module, "LOG_CAP_BYTES", 1000)
    job_id = start(inputs={"model": "m1", "token": SECRET}, secret_fields=("token",))["id"]
    path = AdminJobs.job_dir(job_id) / jobs_module.LOG_FILE
    path.write_text("old line\n" * 200 + "recent line\n", encoding="utf-8")
    writer_blocked = Event()
    lock = jobs_module.FileLock.lock
    open_path = Path.open
    armed = False

    def observe_contention(handle, wait=True):
        try:
            lock(handle, wait=False)
        except BlockingIOError:
            writer_blocked.set()
            lock(handle, wait=wait)

    def open_log(self, *args, **kwargs):
        nonlocal armed
        handle = open_path(self, *args, **kwargs)
        if armed and self == path and args == ("r+b",):
            armed = False
            write = handle.write

            def write_after_unit_output(data):
                # Capper has read the tail; emit raw unit stdout/stderr on fds 1 and 2 before
                # rewrite and truncate so unserialized unit descriptors would be truncated away.
                os.write(1, f"unit stdout {SECRET}\n".encode())
                os.write(2, b"unit stderr line\n")
                assert writer_blocked.wait(timeout=5)
                return write(data)

            monkeypatch.setattr(handle, "write", write_after_unit_output)
        return handle

    monkeypatch.setattr(Path, "open", open_log)
    monkeypatch.setattr(jobs_module.FileLock, "lock", observe_contention)

    def function(inputs, progress, log):
        nonlocal armed
        armed = True
        assert AdminJobs.cap_log(job_id, cap=1000)
        return {"ok": True}

    assert AdminJobs.execute(job_id, function) == 0
    text = path.read_text(encoding="utf-8")
    assert len(text.encode()) <= 1000
    assert SECRET not in text
    lines = text.splitlines()
    recent_at = lines.index("recent line")
    assert set(lines[recent_at + 1 :]) == {"unit stdout <secret>", "unit stderr line"}


def test_unit_stdout_and_stderr_are_captured_scrubbed_and_capped(manager, monkeypatch):
    monkeypatch.setattr(jobs_module, "LOG_CAP_BYTES", 2048)
    record = start(inputs={"model": "m1", "token": SECRET}, secret_fields=("token",))
    burst_logged = Event()
    append_log = AdminJobs._append_log

    def observe_append(job_id, lines, hidden=None):
        append_log(job_id, lines, hidden)
        if "stdout chunk 249" in lines:
            burst_logged.set()

    monkeypatch.setattr(AdminJobs, "_append_log", staticmethod(observe_append))

    def function(inputs, progress, log):
        for n in range(250):
            print(f"stdout chunk {n}")
        # A late drain of the burst could push the stderr markers out of the capped log.
        assert burst_logged.wait(timeout=5), "stdout burst was never logged"
        sys.stdout.write("split ")
        print(f"stderr chunk with {inputs['token']}", file=sys.stderr)
        sys.stdout.write("stdout line\n")
        subprocess.run(
            [
                sys.executable,
                "-c",
                "import sys; sys.stdout.write('child out\\n'); sys.stdout.flush(); "
                "sys.stderr.write('child err\\n')",
            ],
            check=True,
        )
        return {"ok": True}

    assert AdminJobs.execute(record["id"], function) == 0
    text, _ = AdminJobs.read_log(record["id"])
    assert len(text.encode()) <= 2048
    assert SECRET not in text
    tail_lines = text.splitlines()[-4:]
    assert set(tail_lines) == {
        "stderr chunk with <secret>",
        "split stdout line",
        "child out",
        "child err",
    }


def test_the_log_hook_applies_the_five_megabyte_cap(manager, monkeypatch):
    monkeypatch.setattr(jobs_module, "LOG_CAP_BYTES", 2048)
    record = start()

    def function(inputs, progress, log):
        for n in range(500):
            log(f"downloaded chunk {n}")
        return {"ok": True}

    AdminJobs.execute(record["id"], function)
    text, _ = AdminJobs.read_log(record["id"])
    assert len(text.encode()) <= 2048 and text.endswith("downloaded chunk 499\n")


def test_read_log_follows_from_an_offset_and_restarts_after_a_cut(manager):
    record = start()
    log = AdminJobs.log_hook(record["id"])
    log("one")
    _, offset = AdminJobs.read_log(record["id"])
    log("two")
    assert AdminJobs.read_log(record["id"], offset) == ("two\n", offset + 4)
    assert AdminJobs.read_log(record["id"], 10_000)[0] == "one\ntwo\n"


@pytest.mark.parametrize("existing", [False, True])
def test_index_lock_enforces_private_parent_permissions(existing):
    parent = AdminJobs.index_path().parent
    if existing:
        parent.mkdir(parents=True)
        parent.chmod(0o775)
        if os.name == "nt":
            from dreamference.node.service_key import set_windows_acl

            set_windows_acl(parent, private=False)

    previous = os.umask(0o002)
    try:
        with AdminJobs.index_locked():
            if os.name == "nt":
                from dreamference.node.service_key import is_private_path

                assert is_private_path(parent)
            else:
                assert parent.stat().st_mode & 0o777 == 0o700
    finally:
        os.umask(previous)


def test_records_and_the_index_survive_a_restart_of_the_web_server(manager):
    record = start()
    AdminJobs.index_record(record)
    original = jobs_module.AdminJobs
    try:
        reloaded = importlib.reload(jobs_module).AdminJobs
        assert reloaded.read(record["id"])["action"] == "models.download"
        assert [entry["id"] for entry in reloaded.index_list()] == [record["id"]]
    finally:
        # A reload makes a second class; the importers keep the first, so put it back.
        jobs_module.AdminJobs = original


def test_the_index_lists_running_jobs_first_and_filters(manager, clock):
    done = finished_job(clock)
    clock["t"] += timedelta(minutes=1)
    running = start(action="update.apply")
    member = AdminJobs.read(finished_job(clock, node="node-b")["id"])
    for record in (AdminJobs.read(done["id"]), running, member):
        AdminJobs.index_record(record)
    listed = AdminJobs.index_list()
    assert listed[0]["id"] == running["id"]
    assert set(listed[0]) == {"id", "node", "action", "admin", "started", "ended", "state"}
    assert [entry["id"] for entry in AdminJobs.index_list(node="node-b")] == [member["id"]]
    assert [entry["id"] for entry in AdminJobs.index_list(action="update.apply")] == [running["id"]]
    assert len(AdminJobs.index_list(admin="alex")) == 3
    assert AdminJobs.index_list(admin="sam") == []
    assert [entry["id"] for entry in AdminJobs.index_list(state="done")] == [
        member["id"],
        done["id"],
    ]


def test_the_index_marks_a_lost_node_unknown_until_its_next_read(manager):
    record, other = start(node="node-b"), start(node="node-b")
    for item in (record, other):
        AdminJobs.index_record(item)
    entry = AdminJobs.index_unknown("node-b", record["id"])
    assert (entry["id"], entry["state"], entry["unknown"]) == (record["id"], "queued", True)
    listed = {item["id"]: item for item in AdminJobs.index_list()}
    assert listed[record["id"]]["unknown"] is True and "unknown" not in listed[other["id"]]
    AdminJobs.index_record(dict(record, state="running"))
    entry = next(item for item in AdminJobs.index_list() if item["id"] == record["id"])
    assert entry["state"] == "running" and "unknown" not in entry


def test_a_lost_node_answers_the_requested_jobs_locked_row(manager):
    record, other = start(node="node-b"), start(node="node-b")
    for item in (record, other):
        AdminJobs.index_record(item)
    # Settled since the caller's snapshot: the terminal state stands and nothing is marked.
    AdminJobs.index_record(dict(other, state="done", ended=AdminJobs.stamp()))
    settled = AdminJobs.index_unknown("node-b", other["id"])
    assert settled["state"] == "done" and "unknown" not in settled
    assert AdminJobs.index_unknown("node-b", "0123456789abcdef") is None
    path = AdminJobs.index_path()
    before = path.read_bytes(), path.stat().st_ino
    for node, job in (("node-c", record["id"]), ("node-b", "not-a-job"), ("../b", record["id"])):
        with pytest.raises(ValueError):
            AdminJobs.index_unknown(node, job)
        assert (path.read_bytes(), path.stat().st_ino) == before
    assert all("unknown" not in item for item in AdminJobs.index_list())


def test_the_index_prunes_per_node(manager, clock):
    for _ in range(3):
        AdminJobs.index_record(
            dict(finished_job(clock, node="node-b"), state="done", ended=AdminJobs.stamp())
        )
    old = dict(finished_job(clock, node="node-c"), state="done", ended=AdminJobs.stamp())
    AdminJobs.index_record(old)
    clock["t"] += timedelta(days=91)
    fresh = dict(finished_job(clock, node="node-c"), state="done", ended=AdminJobs.stamp())
    AdminJobs.index_record(fresh)
    nodes = [entry["node"] for entry in AdminJobs.index_list()]
    # node-c's old entry went with node-c's next update; node-b's wait for theirs.
    assert nodes.count("node-c") == 1 and nodes.count("node-b") == 3


def test_the_index_refuses_entries_that_are_not_well_formed(manager):
    with pytest.raises(ValueError):
        AdminJobs.index_record({"id": "../x", "node": "node-a"})
    with pytest.raises(ValueError):
        AdminJobs.index_record({"id": "0123456789abcdef", "node": "bad node\n"})
    AdminJobs.index_path().parent.mkdir(parents=True, exist_ok=True)
    AdminJobs.index_path().write_text("not json", encoding="utf-8")
    assert AdminJobs.index_list() == []
    assert json.loads(json.dumps(AdminJobs.index_entries())) == []


def test_running_worker_cannot_be_claimed_again(manager):
    job = start()
    calls = []

    def work(inputs, **hooks):
        calls.append("first")
        assert AdminJobs.execute(job["id"], lambda *args, **kw: calls.append("second")) == 1
        return {"ok": True}

    assert AdminJobs.execute(job["id"], work) == 0
    assert calls == ["first"]


def test_failed_running_replace_preserves_secrets_for_one_retry(manager, monkeypatch):
    inputs = {"token": SECRET, "model": "<secret>"}
    job_id = start(inputs=inputs)["id"]
    directory = AdminJobs.job_dir(job_id)
    destination = directory / "record.json"
    replace = Path.replace
    calls = []

    def fail_claim(path, target):
        if target == destination:
            assert json.loads(path.read_text(encoding="utf-8"))["state"] == "running"
            raise OSError("record replace failed")
        return replace(path, target)

    def handler(inputs, **_hooks):
        calls.append(inputs)
        return {"ok": True}

    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", fail_claim)
        assert AdminJobs.execute(job_id, handler) == 1
    assert not calls and AdminJobs.read(job_id)["state"] == "queued"
    assert json.loads((directory / ".secrets.json").read_text(encoding="utf-8")) == {
        "token": SECRET
    }
    assert AdminJobs.execute(job_id, handler) == 0
    assert AdminJobs.execute(job_id, handler) == 1
    assert calls == [inputs]
    assert not (directory / ".secrets.json").exists()


@pytest.mark.parametrize("contents", [None, b"{}", b"[", b"[]"])
def test_failed_secret_consumption_settles_claim_without_running(manager, contents):
    job_id = start(inputs={"token": SECRET})["id"]
    path = AdminJobs.job_dir(job_id) / ".secrets.json"
    if contents is None:
        path.unlink()
    else:
        path.write_bytes(contents)
    for _ in range(2):
        assert AdminJobs.execute(job_id, lambda *_a, **_kw: pytest.fail("unexpected handler")) == 1
    assert AdminJobs.read(job_id)["state"] == "failed"
    assert not path.exists()


def test_overlapping_workers_claim_once_consume_secrets_for_winner_and_keep_node_busy(manager):
    import threading

    record = start(
        inputs={"model": "m1", "token": "winner-only-secret"},
        secret_fields=("token",),
    )
    job_id = record["id"]
    entered = threading.Event()
    release = threading.Event()
    seen_inputs: list[dict] = []

    def handler(inputs, progress, log):
        seen_inputs.append(dict(inputs))
        entered.set()
        assert release.wait(timeout=5)
        return {"ok": True, "summary": "completed once"}

    outcomes: list[int] = []
    first = threading.Thread(target=lambda: outcomes.append(AdminJobs.execute(job_id, handler)))
    first.start()
    assert entered.wait(timeout=5)

    # Duplicate worker sees `running`, is declined without invoking `handler`, and cannot end the job.
    assert AdminJobs.execute(job_id, handler) == 1
    assert len(seen_inputs) == 1
    assert seen_inputs[0]["token"] == "winner-only-secret"
    assert AdminJobs.read(job_id)["state"] == "running"
    assert AdminJobs.change_holder(lambda _r: True)["id"] == job_id

    # Even if systemd momentarily reports the unit inactive while the winning worker still runs,
    # the active worker lock keeps the node busy until its sole invocation finishes.
    manager.active.discard(AdminJobs.unit_name(job_id))
    assert AdminJobs.change_holder(lambda _r: True)["id"] == job_id

    release.set()
    first.join(timeout=5)
    assert outcomes == [0]
    assert len(seen_inputs) == 1
    assert AdminJobs.read(job_id)["state"] == "done"
    assert AdminJobs.change_holder(lambda _r: True) is None

    # A worker declined by a non-queued state never consumes `.secrets.json`.
    already_running = start(
        inputs={"model": "m2", "token": "keep-secret"}, secret_fields=("token",)
    )
    running_id = already_running["id"]
    AdminJobs.update(running_id, lambda r: r.update(state="running") or True)
    secrets_file = AdminJobs.job_dir(running_id) / ".secrets.json"
    assert secrets_file.is_file()
    assert AdminJobs.execute(running_id, lambda _i, progress, log: {"ok": True}) == 1
    assert secrets_file.is_file()


def test_bundle_present_verification_and_prune(manager, monkeypatch):
    import gzip
    import hashlib
    import io
    import tarfile

    record = AdminJobs.start(
        {
            "node": "node-1",
            "action": "diag.bundle",
            "inputs": {"node": "node-1"},
            "admin": {"id": "u1", "username": "ana"},
            "secret_fields": [],
            "cancellable": True,
        },
        "/bin/true",
    )
    job_id = record["id"]
    buf = io.BytesIO()
    with (
        gzip.GzipFile(filename="", mode="wb", fileobj=buf, mtime=0) as gz,
        tarfile.open(mode="w", fileobj=gz) as tar,
    ):
        payload = b'{"ok":true}\n'
        info = tarfile.TarInfo(name="versions.json")
        info.size = len(payload)
        tar.addfile(info, io.BytesIO(payload))
    archive_bytes = buf.getvalue()
    sha = hashlib.sha256(archive_bytes).hexdigest()
    bundle_path = AdminJobs.bundle_path(job_id)
    bundle_path.write_bytes(archive_bytes)
    bundle_path.chmod(0o600)

    def finish(_inputs, progress, log):
        return {
            "ok": True,
            "summary": "Support bundle ready for download.",
            "fields": {
                "node": "node-1",
                "fileName": f"ragon-support-node-1-{job_id}.tar.gz",
                "byteSize": len(archive_bytes),
                "sha256": sha,
                "downloadOnly": True,
                "bytes": "MUST_BE_STRIPPED",
                "dataBase64": "MUST_BE_STRIPPED",
            },
        }

    assert AdminJobs.execute(job_id, finish) == 0
    manager.active.discard(AdminJobs.unit_name(job_id))

    shown = AdminJobs.present(AdminJobs.read(job_id))
    assert "bytes" not in shown["result"]["fields"]
    assert "dataBase64" not in shown["result"]["fields"]

    ok_meta = AdminJobs.verify_bundle_download(job_id, expected_node="node-1", admin_id="u1")
    assert ok_meta["ok"] is True
    assert "bytes" not in ok_meta
    assert (
        AdminJobs.verify_bundle_download(job_id, expected_node="node-2", admin_id="u1")["refused"]
        == "wrong_node"
    )
    assert (
        AdminJobs.verify_bundle_download(job_id, expected_node="node-1", admin_id="u2")["refused"]
        == "unowned_job"
    )

    # Pruning an expired job removes bundle.tar.gz along with log.txt and the job directory.
    future = AdminJobs.now() + timedelta(days=95)
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda cls: future))
    pruned = AdminJobs.prune()
    assert job_id in pruned
    assert not bundle_path.exists()


def test_job_store_and_index_work_without_posix_dir_fd_or_getuid(monkeypatch, tmp_path):
    for attr in ("O_DIRECTORY", "O_NOFOLLOW", "O_NONBLOCK", "getuid"):
        monkeypatch.delattr(os, attr, raising=False)
    real_listdir = os.listdir

    def windows_listdir(path):
        if isinstance(path, int):
            raise TypeError("Windows listdir requires a path")
        return real_listdir(path)

    monkeypatch.setattr(os, "listdir", windows_listdir)
    assert AdminJobs._has_dir_fd() is False
    assert isinstance(AdminJobs.user_bus_environment(), dict)
    assert AdminJobs.records() == []

    record = AdminJobs.create(
        "node-win", "backup.now", {"token": "s3cr3t"}, ADMIN, ("token",), True
    )
    job_id = record["id"]
    assert AdminJobs.read(job_id)["inputs"] == {"token": "<secret>"}
    assert [r["id"] for r in AdminJobs.records()] == [job_id]
    AdminJobs.index_record(record)
    assert [r["id"] for r in AdminJobs.index_entries()] == [job_id]

    AdminJobs.finish(job_id, "done", {"ok": True, "summary": "ok"})
    assert AdminJobs.read(job_id)["state"] == "done"

    # Symlinked record files are refused on the Path fallback too.
    sym_id = "abcdef0123456789"
    sym_dir = AdminJobs.job_dir(sym_id)
    sym_dir.mkdir(parents=True)
    outside = tmp_path / "outside.json"
    outside.write_text(json.dumps({"id": sym_id, "state": "done"}), encoding="utf-8")
    (sym_dir / "record.json").symlink_to(outside)
    assert AdminJobs.read(sym_id) is None
    (sym_dir / "record.json").unlink()
    sym_dir.rmdir()

    future = AdminJobs.now() + timedelta(days=95)
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda cls: future))
    assert job_id in AdminJobs.prune()
    assert AdminJobs.records() == []


def test_job_store_tolerates_macos_directory_fsync_enotsup(monkeypatch):
    import errno
    import stat as stat_mod

    real_fsync = os.fsync

    def darwin_fsync(fd: int) -> None:
        if stat_mod.S_ISDIR(os.fstat(fd).st_mode):
            raise OSError(errno.ENOTSUP, "Operation not supported on directory")
        real_fsync(fd)

    monkeypatch.setattr(os, "fsync", darwin_fsync)
    record = AdminJobs.create("node-mac", "backup.now", {}, ADMIN, (), True)
    AdminJobs.index_record(record)
    AdminJobs.finish(record["id"], "done", {"ok": True, "summary": "ok"})
    assert AdminJobs.read(record["id"])["state"] == "done"
    assert [r["id"] for r in AdminJobs.index_entries()] == [record["id"]]


def test_f7_present_attaches_scrubbed_log_lines_for_reloaded_job_drawer(manager):
    record = start(
        action="diag.bundle",
        inputs={"node": "node-a", "token": "keep-secret"},
        secret_fields=("token",),
    )
    job_id = record["id"]

    def work(_inputs, progress, log):
        progress(50, "Collecting diagnostics")
        log("First diagnostic line")
        log("Auth keep-secret value")
        log("Second diagnostic line")
        return {"ok": True, "summary": "Support bundle ready."}

    assert AdminJobs.execute(job_id, work) == 0
    manager.active.discard(AdminJobs.unit_name(job_id))

    raw = AdminJobs.read(job_id)
    assert "log" not in raw
    shown = AdminJobs.present(raw)
    assert shown["log"] == [
        "First diagnostic line",
        "Auth <secret> value",
        "Second diagnostic line",
    ]

    # Overlong multi-megabyte log tails are clipped in both line width and total bytes so
    # member status records stay far below the 1 MiB admin-exec request cap.
    log_path = AdminJobs.job_dir(job_id) / jobs_module.LOG_FILE
    huge_lines = "".join(f"line-{idx:04d}-" + ("x" * 8000) + "\n" for idx in range(250))
    log_path.write_text(huge_lines, encoding="utf-8")
    bounded = AdminJobs.present(AdminJobs.read(job_id))
    assert "log" in bounded and len(bounded["log"]) > 0
    assert all(len(line) <= jobs_module.PRESENT_LOG_LINE_CHARS for line in bounded["log"])
    total_bytes = sum(len(line.encode("utf-8")) + 1 for line in bounded["log"])
    assert total_bytes <= jobs_module.PRESENT_LOG_TAIL_BYTES
    assert bounded["log"][-1].startswith("line-0249-")


def cancel_during_run(monkeypatch, platform, contained=None):
    """Runs a cancellable job on `platform` and cancels it from inside; returns (answer, stored)."""
    units = jobs_module.NativeJobUnits
    monkeypatch.setattr(units, "platform", classmethod(lambda cls: platform))
    monkeypatch.setattr(units, "limit_run_time", classmethod(lambda cls: None))
    if contained is not None:  # darwin and linux run the real contain_children
        monkeypatch.setattr(units, "contain_children", classmethod(lambda cls: contained))
    record = start(cancellable=True)
    answers = []

    def function(inputs, progress, log):
        answers.append(AdminJobs.cancel(record["id"], OTHER))
        return {"ok": True}

    assert AdminJobs.execute(record["id"], function) == 1
    return answers[0], AdminJobs.read(record["id"])


@pytest.mark.parametrize(
    ("platform", "contained"),
    [
        pytest.param("win32", False, id="windows"),
        pytest.param(
            "darwin",
            None,
            id="macos",
            marks=pytest.mark.xfail(
                strict=True, raises=KeyError, reason="bug #5123: the Mac fixture retains a host Job Object"
            ),
        ),
    ],
)
def test_cancel_of_an_uncontained_job_says_its_processes_may_still_run(
    manager, monkeypatch, platform, contained
):
    """#4385: the warning is the cancelled result's summary, as the native runner writes it."""
    if platform == "darwin":
        monkeypatch.setattr(jobs_module.NativeJobUnits, "_job_object", 1)
    answer, stored = cancel_during_run(monkeypatch, platform, contained)
    assert stored["state"] == "cancelled"
    for shown in (answer, stored):
        assert "may still run" in shown["result"]["summary"]
    log, _ = AdminJobs.read_log(stored["id"])
    assert "may still run" in log


@pytest.mark.parametrize(
    ("platform", "contained"), [("win32", True), ("linux", None)], ids=["windows", "linux"]
)
def test_cancel_of_a_contained_job_makes_no_such_claim(manager, monkeypatch, platform, contained):
    answer, stored = cancel_during_run(monkeypatch, platform, contained)
    assert stored["state"] == "cancelled"
    assert "result" not in answer
    assert "result" not in stored


def test_a_cancel_right_after_the_claim_still_sees_the_job_uncontained(manager, monkeypatch):
    """#4385: `uncontained` is written with the claim, so no cancel can slip in before it."""
    monkeypatch.setattr(jobs_module.NativeJobUnits, "platform", classmethod(lambda cls: "darwin"))
    monkeypatch.setattr(jobs_module.NativeJobUnits, "limit_run_time", classmethod(lambda cls: None))
    record = start(cancellable=True)
    claimed, _ = AdminJobs._claim_queued(record["id"], uncontained=True)
    assert claimed["uncontained"] is True
    assert AdminJobs.read(record["id"])["uncontained"] is True
