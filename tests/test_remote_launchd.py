"""The macOS launchd agent for the public page's tunnel (PW-66, row PW16): golden plist, key mode, scan.

`launchctl`, `lsof` and `pmset` never run: the class's `_run` seam is replaced, HOME is the test's own.
"""

import json
import plistlib
import subprocess
from pathlib import Path

import pytest

from dreamference.remote import RemoteTunnel
from dreamference.remote.remote_launchd import LABEL, LISTENER_LABEL, LaunchdError, RemoteLaunchd

GOLDEN = Path(__file__).parent / "golden" / "launchd"
NAME = "relay.example.net"
PUBLIC = "chat.example.org"


def _not_found(argv):
    label = argv[-1].rsplit("/", 1)[-1]
    return (
        113,
        "",
        f'Could not find service "{label}" in domain for user gui: {RemoteLaunchd.domain().split("/")[-1]}',
    )


@pytest.fixture(autouse=True)
def _home(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr("dreamference.remote.remote_launchd.NodeSettings.role", lambda: "primary")
    monkeypatch.setattr(RemoteLaunchd, "wait_for_listener", lambda port: True)
    return tmp_path


def _key(mode=0o600, folder=0o700):
    key = RemoteTunnel.key()
    key.parent.mkdir(parents=True, exist_ok=True)
    key.parent.chmod(folder)
    key.write_text("private")
    key.chmod(mode)
    return key


def _calls(monkeypatch, code=None, out="", err="", script=None):
    calls = []

    def fake(cls, argv):
        calls.append(argv)
        if script is not None:
            return subprocess.CompletedProcess(argv, *script(argv))
        if code is None and not out and argv[1] == "print":
            return subprocess.CompletedProcess(argv, *_not_found(argv))
        return subprocess.CompletedProcess(argv, code or 0, out, err)

    monkeypatch.setattr(RemoteLaunchd, "_run", classmethod(fake))
    return calls


def test_the_plist_matches_its_golden_and_is_a_user_agent_started_at_sign_in(_home):
    text = RemoteLaunchd.render_plist(NAME).decode().replace(str(_home), "$HOME")
    assert text == (GOLDEN / "tunnel.plist").read_text()
    record = plistlib.loads(RemoteLaunchd.render_plist(NAME))
    assert record["RunAtLoad"] is True and record["KeepAlive"] is True
    assert record["LimitLoadToSessionType"] == "Aqua" and "UserName" not in record
    assert record["ProgramArguments"][0] == str(_home / ".local/bin/ragon-admin")
    args = RemoteLaunchd.arguments(NAME)
    assert "StrictHostKeyChecking=yes" in args and "ExitOnForwardFailure=yes" in args


def test_the_agent_forwards_only_loopback_ports_of_the_public_route():
    args = RemoteLaunchd.arguments(NAME)
    forwards = [args[i + 1] for i, word in enumerate(args) if word == "-R"]
    assert forwards and all(f.startswith("127.0.0.1:") and ":127.0.0.1:" in f for f in forwards)


@pytest.mark.parametrize(
    "bad",
    [
        "",
        "a b.example",
        "x.example\n-oProxyCommand=id",
        "*.example.net",
        "10.0.0.1",
        "nodot",
        "-oFoo.bar",
    ],
)
def test_a_bad_name_is_refused_before_anything_is_written(bad, monkeypatch):
    calls = _calls(monkeypatch)
    _key()
    with pytest.raises(LaunchdError):
        RemoteLaunchd.install(bad, PUBLIC)
    assert not RemoteLaunchd.plist_path().exists() and calls == []


@pytest.mark.parametrize("mode", [0o644, 0o640, 0o666, 0o400, 0o700])
def test_a_key_that_is_not_mode_0600_stops_the_install(mode, monkeypatch):
    calls = _calls(monkeypatch)
    _key(mode=mode)
    with pytest.raises(LaunchdError, match="mode"):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert not RemoteLaunchd.plist_path().exists() and calls == []


def test_a_key_folder_open_to_others_a_missing_key_or_a_linked_key_stops_the_install(
    monkeypatch, _home
):
    _calls(monkeypatch)
    with pytest.raises(LaunchdError, match="missing"):
        RemoteLaunchd.install(NAME, PUBLIC)
    _key(folder=0o755)
    with pytest.raises(LaunchdError, match="folder"):
        RemoteLaunchd.install(NAME, PUBLIC)
    key = _key()
    key.unlink()
    target = _home / "elsewhere"
    target.write_text("x")
    target.chmod(0o600)
    Path(key).symlink_to(target)
    with pytest.raises(LaunchdError, match="regular"):
        RemoteLaunchd.install(NAME, PUBLIC)


def test_install_writes_the_plist_then_loads_and_starts_it(monkeypatch):
    calls = _calls(monkeypatch)
    _key()
    assert RemoteLaunchd.install(NAME, PUBLIC) is True
    assert RemoteLaunchd.plist_path().read_bytes() == RemoteLaunchd.render_plist(NAME)
    verbs = [
        (c[1], c[-1].rsplit("/", 1)[-1].removesuffix(".plist")) for c in calls if c[1] != "print"
    ]
    assert verbs == [
        (verb, label) for label in (LISTENER_LABEL, LABEL) for verb in ("bootstrap", "kickstart")
    ]
    assert RemoteLaunchd.plist_path(
        LISTENER_LABEL
    ).read_bytes() == RemoteLaunchd.render_listener_plist(PUBLIC)
    assert all(c[0] == "launchctl" for c in calls)
    assert not list(RemoteLaunchd.plist_path().parent.glob("*.new"))


def test_a_launchctl_failure_is_not_success(monkeypatch):
    _calls(
        monkeypatch,
        script=lambda argv: _not_found(argv) if argv[1] in ("print", "bootout") else (5, "", ""),
    )
    _key()
    assert RemoteLaunchd.install(NAME, PUBLIC) is False


def test_a_symlinked_plist_path_is_refused(monkeypatch, _home):
    _calls(monkeypatch)
    _key()
    path = RemoteLaunchd.plist_path()
    path.parent.mkdir(parents=True, mode=0o700)
    Path(path).symlink_to(_home / "victim")
    with pytest.raises(LaunchdError, match="plain file"):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert not (_home / "victim").exists()


def test_remove_unloads_and_deletes_and_keeps_the_key(monkeypatch):
    calls = _calls(monkeypatch)
    key = _key()
    RemoteLaunchd.install(NAME, PUBLIC)
    RemoteLaunchd.remove()
    assert not RemoteLaunchd.plist_path().exists() and key.is_file()
    assert calls[-1][1] == "bootout"
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()


def test_a_failed_bootout_of_a_still_loaded_job_keeps_the_plist_and_raises(monkeypatch):
    _calls(monkeypatch)
    _key()
    RemoteLaunchd.install(NAME, PUBLIC)
    # bootout fails and `print` still finds the job: it is loaded, so nothing may be deleted
    _calls(
        monkeypatch,
        script=lambda argv: (5, "", "Boot-out failed") if argv[1] == "bootout" else (0, "", ""),
    )
    with pytest.raises(LaunchdError, match="did not unload"):
        RemoteLaunchd.remove()
    assert (
        RemoteLaunchd.plist_path().is_file() and RemoteLaunchd.plist_path(LISTENER_LABEL).is_file()
    )


def test_a_failed_bootout_of_an_already_absent_job_still_removes_the_plists(monkeypatch):
    _calls(monkeypatch)
    _key()
    RemoteLaunchd.install(NAME, PUBLIC)
    _calls(monkeypatch, script=lambda argv: _not_found(argv))
    RemoteLaunchd.remove()
    assert not RemoteLaunchd.plist_path().exists()
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()


def test_the_listener_is_its_own_user_agent_started_at_sign_in():
    record = plistlib.loads(RemoteLaunchd.render_listener_plist(PUBLIC))
    assert record["Label"] == LISTENER_LABEL and record["RunAtLoad"] and record["KeepAlive"]
    assert record["LimitLoadToSessionType"] == "Aqua" and "UserName" not in record


def test_readiness_is_a_loopback_connection_to_the_public_port(monkeypatch):
    ports = []
    monkeypatch.setattr(RemoteLaunchd, "owns_listener", lambda port: True)
    monkeypatch.setattr(
        RemoteLaunchd, "_connect", classmethod(lambda cls, port: ports.append(port) or False)
    )
    assert RemoteLaunchd.ready() is False and ports == [3443]


def test_state_reads_launchds_word_and_never_guesses(monkeypatch):
    _calls(monkeypatch)
    assert RemoteLaunchd.state() == "absent"
    _key()
    RemoteLaunchd.install(NAME, PUBLIC)
    _calls(monkeypatch, out=f"{LABEL} = {{\n\tstate = running\n}}")
    assert RemoteLaunchd.state() == "running"
    _calls(monkeypatch, out=f"{LABEL} = {{\n\tstate = not running\n\t\tstate = active\n}}")
    assert RemoteLaunchd.state() == "not running"
    _calls(monkeypatch, out=f"{LABEL} = {{\n\tstate = spawn scheduled\n}}")
    assert RemoteLaunchd.state() == "spawn scheduled"
    _calls(monkeypatch, out="nothing useful")
    assert RemoteLaunchd.state() == "unknown"
    _calls(monkeypatch, code=113)
    assert RemoteLaunchd.state() == "unknown"
    _calls(monkeypatch, script=_not_found)
    assert RemoteLaunchd.state() == "not loaded"


def test_the_status_says_unreachable_while_asleep_and_that_a_reboot_waits_for_sign_in():
    asleep = RemoteLaunchd.status_lines("running", True, listener_state="running", ready=True)
    assert "unreachable while this Mac sleeps" in asleep[0] and "answers again on wake" in asleep[0]
    assert "only once you sign in" in asleep[-1]
    up = {"listener_state": "running", "ready": True}
    assert (
        "reachable: the launchd agents are running"
        in RemoteLaunchd.status_lines("running", False, **up)[0]
    )
    assert "unreachable" in RemoteLaunchd.status_lines("waiting", False, **up)[0]
    assert "not served" in RemoteLaunchd.status_lines("absent", False, **up)[0]


def test_tunnel_up_with_the_listener_down_or_not_answering_is_never_reachable():
    down = RemoteLaunchd.status_lines("running", False, listener_state="waiting", ready=False)[0]
    assert down.startswith("the page is unreachable") and "listener" in down
    silent = RemoteLaunchd.status_lines("running", False, listener_state="running", ready=False)[0]
    assert silent.startswith("the page is unreachable") and "does not answer" in silent
    gone = RemoteLaunchd.status_lines("running", False, listener_state="absent", ready=True)[0]
    assert gone.startswith("the page is unreachable")


def test_sleep_and_wake_come_from_the_last_event_in_the_pmset_log():
    log = "2026-12-01 09:00:00 +0000 Sleep  Entering Sleep\n2026-12-01 09:30:00 +0000 Wake   Wake from Normal Sleep\n"
    assert RemoteLaunchd.asleep(log) is False
    assert RemoteLaunchd.asleep(log + "2026-12-01 10:00:00 +0000 Sleep  Entering Sleep\n") is True
    assert RemoteLaunchd.asleep("") is False


BEFORE = (GOLDEN / "lsof-before.txt").read_text()
AFTER = (GOLDEN / "lsof-after-loopback.txt").read_text()
LEAK = (GOLDEN / "lsof-after-leak.txt").read_text()


def test_the_socket_scan_finds_nothing_new_off_loopback_with_the_listener_on():
    assert RemoteLaunchd.new_exposed(BEFORE, AFTER) == []
    assert ("127.0.0.1", 3443) in RemoteLaunchd.listeners(AFTER)


def test_the_socket_scan_reports_a_new_wildcard_or_lan_listener():
    assert RemoteLaunchd.new_exposed(BEFORE, LEAK) == [("*", 3443), ("192.168.1.20", 3480)]


def test_an_unreadable_scan_line_fails_the_check_instead_of_hiding_a_socket():
    with pytest.raises(LaunchdError):
        RemoteLaunchd.listeners("ragon 1 u 7u IPv4 0x1 0t0 TCP weird (LISTEN)\nfoo bar LISTEN")


def test_a_scan_that_did_not_run_is_an_error_not_a_clean_scan(monkeypatch):
    _calls(monkeypatch, code=127)
    with pytest.raises(LaunchdError):
        RemoteLaunchd.scan()
    _calls(monkeypatch, code=1, out="")
    assert RemoteLaunchd.scan() == ""


def test_exit_1_with_diagnostics_or_partial_output_is_inconclusive(monkeypatch):
    _calls(monkeypatch, code=1, out="", err="lsof: WARNING: can't stat() fuse file system")
    with pytest.raises(LaunchdError, match="incomplete"):
        RemoteLaunchd.scan()
    _calls(monkeypatch, code=1, out=BEFORE, err="")
    with pytest.raises(LaunchdError, match="incomplete"):
        RemoteLaunchd.scan()
    _calls(monkeypatch, code=1, out=BEFORE, err="lsof: can't read")
    with pytest.raises(LaunchdError, match="incomplete"):
        RemoteLaunchd.scan()
    _calls(monkeypatch, code=0, out=BEFORE, err="lsof: can't read")
    with pytest.raises(LaunchdError, match="incomplete"):
        RemoteLaunchd.scan()
    _calls(monkeypatch, code=0, out=BEFORE)
    assert RemoteLaunchd.scan() == BEFORE


def _scripted(monkeypatch, fail_verb=None, fail_label=None, loaded=()):
    # launchctl stand-in: every call is logged; `fail_verb` fails for `fail_label`; `print` answers
    # from `loaded` (labels launchd still knows) and else with the explicit not-found result.
    calls = []

    def script(argv):
        calls.append(argv)
        label = argv[-1].rsplit("/", 1)[-1].removesuffix(".plist")
        if argv[1] == fail_verb and label == fail_label:
            return (5, "", "failed")
        if argv[1] == "bootout":
            return _not_found(argv) if label not in loaded else (5, "", "Boot-out failed")
        if argv[1] == "print":
            return (0, "", "") if label in loaded else _not_found(argv)
        return (0, "", "")

    _calls(monkeypatch, script=script)
    return calls


def test_the_listener_agent_runs_the_foreground_public_serve_with_the_configured_name(monkeypatch):
    words = RemoteLaunchd.listener_arguments(PUBLIC)
    vector = Path(__file__).parents[1] / "ragon-rs/web/vectors/launchd-public.json"
    assert words[0] == str(Path.home() / ".local/bin/ragon")
    assert words[1:] == json.loads(vector.read_text())
    record = plistlib.loads(RemoteLaunchd.render_listener_plist(PUBLIC))
    assert record["ProgramArguments"] == words
    assert "public-listener" not in " ".join(words)
    for bad in ("", "a b.example", "-oFoo.bar", "10.0.0.1", "x.example\n--lan"):
        with pytest.raises(LaunchdError):
            RemoteLaunchd.listener_arguments(bad)


def test_the_public_name_must_differ_from_the_boxs_name(monkeypatch):
    calls = _scripted(monkeypatch)
    _key()
    with pytest.raises(LaunchdError):
        RemoteLaunchd.install(NAME, NAME)
    assert calls == [] and not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()


@pytest.mark.parametrize(
    "result",
    [
        (1, "", "Operation not permitted"),
        (5, "", "Bootstrap failed: 5"),
        (113, "", "domain does not exist"),
        (113, "", 'Could not find service "another" in domain for user gui: 501'),
        (113, "", "Permission denied; could not find service"),
    ],
)
def test_only_the_explicit_not_found_result_proves_the_job_absent(result, monkeypatch):
    _scripted(monkeypatch)
    _key()
    RemoteLaunchd.install(NAME, PUBLIC)
    _calls(
        monkeypatch,
        script=lambda argv: (5, "", "failed") if argv[1] == "bootout" else result,
    )
    with pytest.raises(LaunchdError):
        RemoteLaunchd.remove()
    assert RemoteLaunchd.plist_path().is_file()
    assert RemoteLaunchd.plist_path(LISTENER_LABEL).is_file()


def test_a_listener_failure_stops_before_the_tunnel_and_leaves_nothing(monkeypatch):
    calls = _scripted(monkeypatch, fail_verb="bootstrap", fail_label=LISTENER_LABEL)
    _key()
    assert RemoteLaunchd.install(NAME, PUBLIC) is False
    assert not any(
        c[-1].rsplit("/", 1)[-1].removesuffix(".plist") == LABEL for c in calls if c[1] != "print"
    )
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()
    assert not RemoteLaunchd.plist_path().exists()
    assert not list(RemoteLaunchd.plist_path().parent.glob("*.new"))


def test_a_tunnel_failure_after_the_listener_started_undoes_the_listener_too(monkeypatch):
    calls = _scripted(monkeypatch, fail_verb="kickstart", fail_label=LABEL)
    _key()
    assert RemoteLaunchd.install(NAME, PUBLIC) is False
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()
    assert not RemoteLaunchd.plist_path().exists()
    start = next(i for i, c in enumerate(calls) if c[1] == "kickstart" and c[-1].endswith(LABEL))
    undone = [c[-1] for c in calls[start:] if c[1] == "bootout"]
    assert undone == [
        f"{RemoteLaunchd.domain()}/{LABEL}",
        f"{RemoteLaunchd.domain()}/{LISTENER_LABEL}",
    ]


def test_a_failed_pair_restores_the_earlier_plists(monkeypatch):
    _scripted(monkeypatch)
    _key()
    assert RemoteLaunchd.install(NAME, PUBLIC) is True
    before = {
        label: RemoteLaunchd.plist_path(label).read_bytes() for label in (LABEL, LISTENER_LABEL)
    }
    _scripted(monkeypatch, fail_verb="bootstrap", fail_label=LABEL)
    assert RemoteLaunchd.install(NAME, "other.example.org") is False
    for label, data in before.items():
        assert RemoteLaunchd.plist_path(label).read_bytes() == data


def test_an_exception_during_install_undoes_this_attempt(monkeypatch):
    _scripted(monkeypatch)
    _key()
    monkeypatch.setattr(
        RemoteLaunchd,
        "_install_one",
        classmethod(
            lambda cls, label, data: (
                (_ for _ in ()).throw(OSError("disk"))
                if label == LABEL
                else cls._write_plist(cls.plist_path(label), data) is None
            )
        ),
    )
    with pytest.raises(OSError):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()


def test_an_undo_that_cannot_unload_keeps_the_plist_and_raises(monkeypatch):
    _key()
    _stateful(
        monkeypatch,
        set(),
        lambda verb, label, n: (verb, label) in {("kickstart", LABEL), ("bootout", LISTENER_LABEL)},
    )
    with pytest.raises(LaunchdError, match="could not unload"):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert RemoteLaunchd.plist_path(LISTENER_LABEL).is_file()


def _stateful(monkeypatch, loaded, fail=lambda verb, label, count: False):
    """A launchctl stand-in that tracks which labels are loaded; calls are logged as (verb, label).

    `fail(verb, label, n)` makes the n-th (1-based) call of that verb for that label fail.
    """
    log = []

    def script(argv):
        verb = argv[1]
        label = argv[-1].rsplit("/", 1)[-1].removesuffix(".plist")
        log.append((verb, label))
        if verb == "print":
            return (0, "", "") if label in loaded else _not_found(argv)
        if fail(verb, label, log.count((verb, label))):
            return (5, "", "failed")
        if verb == "bootout":
            if label in loaded:
                loaded.discard(label)
                return (0, "", "")
            return _not_found(argv)
        if verb == "bootstrap":
            loaded.add(label)
        return (0, "", "")

    _calls(monkeypatch, script=script)
    return log


def _earlier_install(monkeypatch):
    _key()
    _scripted(monkeypatch)
    assert RemoteLaunchd.install(NAME, PUBLIC) is True
    return {name: RemoteLaunchd.plist_path(name).read_bytes() for name in (LABEL, LISTENER_LABEL)}


def test_a_failed_pair_reloads_only_the_jobs_that_were_loaded_before(monkeypatch):
    before = _earlier_install(monkeypatch)
    loaded = {LABEL}  # the listener's job was unloaded earlier; its plist stayed on disk
    log = _stateful(
        monkeypatch, loaded, lambda verb, label, n: verb == "kickstart" and label == LABEL
    )
    assert RemoteLaunchd.install(NAME, "other.example.org") is False
    for label, data in before.items():
        assert RemoteLaunchd.plist_path(label).read_bytes() == data
    assert LISTENER_LABEL not in loaded, "a job unloaded before the attempt came back"
    assert LABEL in loaded, "the job loaded before is loaded again"
    assert ("bootstrap", LISTENER_LABEL) in log  # the attempt itself loaded it once
    assert log.count(("bootstrap", LISTENER_LABEL)) == 1, "the restore did not load it again"


def test_a_failed_pair_reloads_the_jobs_that_were_loaded_before(monkeypatch):
    before = _earlier_install(monkeypatch)
    loaded = {LABEL, LISTENER_LABEL}
    log = _stateful(
        monkeypatch, loaded, lambda verb, label, n: verb == "kickstart" and label == LABEL
    )
    assert RemoteLaunchd.install(NAME, "other.example.org") is False
    assert loaded == {LABEL, LISTENER_LABEL}
    for label, data in before.items():
        assert RemoteLaunchd.plist_path(label).read_bytes() == data
    assert log.count(("bootstrap", LISTENER_LABEL)) == 2


def test_a_restore_that_cannot_load_the_old_job_again_raises(monkeypatch):
    _earlier_install(monkeypatch)
    loaded = {LABEL, LISTENER_LABEL}

    def fail(verb, label, n):
        # the tunnel's start fails; later the old listener job refuses to load again
        return (verb == "kickstart" and label == LABEL) or (
            verb == "bootstrap" and label == LISTENER_LABEL and n == 2
        )

    _stateful(monkeypatch, loaded, fail)
    with pytest.raises(LaunchdError, match="could not load"):
        RemoteLaunchd.install(NAME, "other.example.org")


def test_an_unreadable_loaded_state_stops_the_install_before_any_write(monkeypatch):
    _key()
    _calls(monkeypatch, script=lambda argv: (1, "", "Operation not permitted"))
    with pytest.raises(LaunchdError, match="could not tell"):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()
    assert not RemoteLaunchd.plist_path().exists()


def test_one_rollback_per_failed_install_even_when_the_undo_fails_part_way(monkeypatch):
    _key()
    loaded = set()

    def fail(verb, label, n):
        # the tunnel's start fails; in the undo its job then cannot be unloaded
        return (verb == "kickstart" and label == LABEL) or (
            verb == "bootout" and label == LABEL and n == 1
        )

    log = _stateful(monkeypatch, loaded, fail)
    with pytest.raises(LaunchdError, match="could not unload"):
        RemoteLaunchd.install(NAME, PUBLIC)
    after = log[log.index(("kickstart", LABEL)) + 1 :]
    # the listener is unloaded once by the single undo pass; a repeated pass would unload it twice
    assert after.count(("bootout", LISTENER_LABEL)) == 1
    assert after.count(("bootout", LABEL)) == 1
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()
    assert RemoteLaunchd.plist_path().is_file(), "the plist of the job still loaded is kept"


def test_a_loaded_job_without_its_plist_cannot_be_replaced(monkeypatch):
    _key()
    loaded = {LABEL}
    calls = _stateful(monkeypatch, loaded)
    with pytest.raises(LaunchdError, match="plist"):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert loaded == {LABEL}
    assert all(verb == "print" for verb, _ in calls)
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()


def test_a_refused_replacement_bootout_preserves_the_original_job(monkeypatch):
    before = _earlier_install(monkeypatch)
    loaded = {LISTENER_LABEL}
    calls = _stateful(monkeypatch, loaded, lambda verb, label, n: verb == "bootout")
    with pytest.raises(LaunchdError, match="unload"):
        RemoteLaunchd.install(NAME, "changed.example.org")
    assert loaded == {LISTENER_LABEL}
    assert all(verb in {"print", "bootout"} for verb, _ in calls)
    assert calls.count(("bootout", LISTENER_LABEL)) == 1
    assert RemoteLaunchd.plist_path(LISTENER_LABEL).read_bytes() == before[LISTENER_LABEL]


def test_a_partial_successful_socket_scan_is_inconclusive(monkeypatch):
    _calls(monkeypatch, out=BEFORE + "ragon 123 node 10u IPv4\n")
    with pytest.raises(LaunchdError):
        RemoteLaunchd.new_exposed(BEFORE, RemoteLaunchd.scan())


def test_successful_bootstrap_is_required_before_kickstart(monkeypatch):
    _key()
    log = _stateful(monkeypatch, set(), lambda verb, label, n: verb == "bootstrap")
    assert not RemoteLaunchd.install(NAME, PUBLIC)
    assert ("kickstart", LISTENER_LABEL) not in log


def test_status_consults_launchd_when_the_plist_is_missing(monkeypatch):
    _calls(monkeypatch, out="state = running")
    assert RemoteLaunchd.state() == "running"
    _calls(monkeypatch, code=1, err="Operation not permitted")
    assert RemoteLaunchd.state() == "unknown"


def test_restore_write_error_still_rolls_back_the_other_label(monkeypatch):
    before = _earlier_install(monkeypatch)
    loaded = {LISTENER_LABEL, LABEL}
    _stateful(monkeypatch, loaded, lambda verb, label, n: verb == "kickstart" and label == LABEL)
    write = RemoteLaunchd._write_plist

    def fail_restore(path, data):
        if path == RemoteLaunchd.plist_path() and data == before[LABEL] and LABEL not in loaded:
            fail_restore.calls += 1
            if fail_restore.calls == 2:
                raise OSError("disk")
        write(path, data)

    fail_restore.calls = 0
    monkeypatch.setattr(RemoteLaunchd, "_write_plist", staticmethod(fail_restore))
    with pytest.raises(LaunchdError, match="restore"):
        RemoteLaunchd.install(NAME, "other.example.org")
    assert LISTENER_LABEL in loaded
    assert RemoteLaunchd.plist_path(LISTENER_LABEL).read_bytes() == before[LISTENER_LABEL]


def test_only_the_launchd_listeners_own_socket_can_be_ready(monkeypatch):
    def run(argv):
        if argv[0] == "launchctl":
            return 0, "state = running\npid = 777\n", ""
        assert argv == ["lsof", "-nP", "-a", "-p", "777", "-iTCP:3443", "-sTCP:LISTEN", "-Fpn"]
        return 1, "", ""

    _calls(monkeypatch, script=run)
    monkeypatch.setattr(RemoteLaunchd, "_connect", lambda port: True)
    assert not RemoteLaunchd.ready()


def test_listener_bind_failure_never_starts_the_tunnel(monkeypatch):
    _key()
    log = _stateful(monkeypatch, set())
    monkeypatch.setattr(RemoteLaunchd, "wait_for_listener", lambda port: False)
    assert not RemoteLaunchd.install(NAME, PUBLIC)
    assert ("bootstrap", LABEL) not in log
    assert not RemoteLaunchd.plist_path(LISTENER_LABEL).exists()


@pytest.mark.parametrize("role", ["single", "secondary"])
def test_secondary_or_unconfigured_node_starts_no_agents(monkeypatch, role):
    _key()
    log = _stateful(monkeypatch, set())
    monkeypatch.setattr("dreamference.remote.remote_launchd.NodeSettings.role", lambda: role)
    with pytest.raises(LaunchdError, match="primary"):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert not log


def test_mac_setup_records_only_a_successful_box_result(monkeypatch):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.remote.remote_public_route import RemotePublicRoute
    from dreamference.remote.remote_settings import RemoteSettings

    monkeypatch.setattr("sys.platform", "darwin")
    parser = DreamferenceCLIController.build_parser()
    args = parser.parse_args(["web", "public", "setup", PUBLIC, "--box", NAME, "--yes"])
    codes = iter([1, 0, 1])
    seen = []

    def setup(box, name, **options):
        seen.append((box, name, options))
        return next(codes)

    monkeypatch.setattr(RemotePublicRoute, "setup_command", setup)
    assert DreamferenceCLIController._web_public(args) == 1 and RemoteSettings.read() is None
    assert DreamferenceCLIController._web_public(args) == 0
    assert RemoteSettings.read() is None, "public-only setup must not create remote access settings"
    from dreamference.remote.mac_public_web_tunnel import MacPublicWebTunnel

    assert MacPublicWebTunnel.configured_route() == (NAME, PUBLIC)
    assert DreamferenceCLIController._web_public(args) == 1
    assert MacPublicWebTunnel.configured_route() is None
    assert all(
        call == (NAME, PUBLIC, {"ssh_to": None, "box_log": True, "yes": True}) for call in seen
    )


def test_readiness_uses_the_dedicated_job_and_rejects_a_nested_pid(monkeypatch):
    import os

    from dreamference.remote import remote_public_web_admin as public_admin

    monkeypatch.setattr("sys.platform", "darwin")

    def report(command):
        assert command == ["/bin/launchctl", "print", f"gui/{os.getuid()}/{LISTENER_LABEL}"]
        return "\t\tpid = 789\n"

    monkeypatch.setattr(public_admin, "_manager_output", report)
    assert public_admin._service_pid() == 0


def _mac_service_manager(monkeypatch):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    routes = []
    loaded = set()

    def launch(argv):
        assert argv[0] == "launchctl"
        verb = argv[1]
        label = argv[-1].rsplit("/", 1)[-1].removesuffix(".plist")
        if verb == "print":
            return (0, "state = running", "") if label in loaded else _not_found(argv)
        if verb == "bootstrap":
            loaded.add(label)
            if label == LABEL:
                words = plistlib.loads(RemoteLaunchd.plist_path(label).read_bytes())[
                    "ProgramArguments"
                ]
                parsed = DreamferenceCLIController.build_parser().parse_args(words[1:])
                assert parsed.public_command == "activate-tunnel" and parsed.box == NAME
                words = RemoteLaunchd.arguments(parsed.box, challenge_only=parsed.challenge_only)
                routes.append([words[i + 1] for i, word in enumerate(words) if word == "-R"])
        if verb == "bootout":
            loaded.discard(label)
        return 0, "", ""

    _calls(monkeypatch, script=launch)
    return routes, loaded


@pytest.mark.parametrize(
    ("case", "refusal"),
    [
        ("missing route", "run `ragon-admin web public setup` first"),
        ("different box", "cannot verify the relay box"),
        ("oversize settings", "cannot verify the relay box"),
        ("malformed settings", "cannot verify the relay box"),
        ("non-object settings", "cannot verify the relay box"),
        ("symlink settings", "cannot verify the relay box"),
        ("shared settings", "cannot verify the relay box"),
    ],
)
def test_mac_enable_refuses_unverified_box_before_notice(
    monkeypatch, tmp_path, capsys, case, refusal
):
    from dreamference.remote.remote_public_web_admin import PublicWebAdmin
    from dreamference.remote.remote_settings import RemoteSettings
    from tests.test_remote_public_web_admin import Setup

    rig = Setup(tmp_path)
    rig.typed.clear()
    monkeypatch.setattr("sys.platform", "darwin")
    admin = PublicWebAdmin.for_platform()
    admin.airgapped = rig.admin.airgapped

    def eligible_accounts():
        assert case != "missing route", "setup must refuse before checking accounts"
        return 1

    admin.accounts = eligible_accounts
    admin.first_notice = rig.first_notice
    calls = _calls(monkeypatch)

    box = "other.example.net" if case == "different box" else NAME
    RemoteSettings.write({"dns_name": box, "public_route_ready": True})
    path = RemoteSettings.path("remote.json")
    if case != "missing route":
        RemoteSettings.write_private("mac-public-route", f"{NAME}\n{PUBLIC}\n")
    if case == "oversize settings":
        path.write_text(path.read_text() + " " * 65536)
    elif case == "malformed settings":
        path.write_text("{")
    elif case == "non-object settings":
        path.write_text("[]")
    elif case == "symlink settings":
        target = path.rename(tmp_path / "saved-settings")
        path.symlink_to(target)
    elif case == "shared settings":
        path.chmod(0o644)

    assert admin.enable(PUBLIC, staging=True) == 1
    assert rig.asked == 0 and not calls
    assert not admin.settings.path.exists()
    assert refusal in capsys.readouterr().out


@pytest.mark.parametrize(
    ("valid_cert", "remote_access"), [(True, False), (True, True), (False, False)]
)
def test_mac_enable_only_adds_tls_after_verified_issuance(
    monkeypatch, tmp_path, valid_cert, remote_access
):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.remote.mac_public_web_timer import MacPublicWebTimer
    from dreamference.remote.mac_public_web_tunnel import MacPublicWebTunnel
    from dreamference.remote.remote_public_web_admin import PublicWebAdmin
    from dreamference.remote.remote_public_web_settings import PublicWebSettings
    from dreamference.remote.remote_settings import RemoteSettings
    from tests.test_remote_public_web_admin import Setup
    from tests.test_remote_public_web_certificate import NAME as CERTIFICATE_NAME

    _key()
    rig = Setup(tmp_path)
    monkeypatch.setattr("sys.platform", "darwin")
    selected = PublicWebAdmin.for_platform()
    assert selected.tunnel is MacPublicWebTunnel and selected.timer is MacPublicWebTimer
    selected.first_notice = rig.admin.first_notice
    selected.certificate = rig.admin.certificate
    selected.accounts = rig.admin.accounts
    selected.airgapped = rig.admin.airgapped
    selected.serves = lambda name, leaf: valid_cert and name == CERTIFICATE_NAME and bool(leaf)
    selected.listening = lambda port: port == 3480
    monkeypatch.setattr(RemoteLaunchd, "ready", lambda: True)
    RemoteSettings.write_private("mac-public-route", f"{NAME}\n{CERTIFICATE_NAME}\n")
    if remote_access:
        RemoteSettings.write({"dns_name": NAME})
    monkeypatch.setattr(PublicWebAdmin, "for_platform", lambda: selected)
    routes, loaded = _mac_service_manager(monkeypatch)
    args = DreamferenceCLIController.build_parser().parse_args(
        ["web", "public", "enable", "--name", CERTIFICATE_NAME, "--staging"]
    )
    assert DreamferenceCLIController._web_public(args) == (0 if valid_cert else 1)
    assert len(routes[0]) == 1 and routes[0][0].endswith(":3480")
    if valid_cert:
        assert len(routes) == 2 and any(f.endswith(":3443") for f in routes[1])
        assert PublicWebSettings().read() == (CERTIFICATE_NAME, True)
    else:
        assert len(routes) == 1 and not loaded
        assert PublicWebSettings().read() is None


def test_mac_status_uses_observed_sleep_and_reports_sign_in(monkeypatch):
    from dreamference.remote.mac_public_web_tunnel import MacPublicWebTunnel

    _calls(monkeypatch, out="2026-01-02 Sleep Entering Sleep state")
    monkeypatch.setattr(RemoteLaunchd, "ready", lambda: True)
    monkeypatch.setattr(RemoteLaunchd, "state", lambda label=LABEL: "running")
    status = MacPublicWebTunnel.state()
    assert "unreachable while this Mac sleeps" in status and "sign in" in status


@pytest.mark.parametrize(
    ("case", "challenge_only", "ports", "succeeds"),
    [
        ("enabled", False, [3480, 3443], True),
        ("secondary", False, [], False),
        ("airgapped", False, [], False),
        ("notice missing", False, [], False),
        ("stale route", False, [], False),
        ("shared key", False, [], False),
        ("http unowned", True, [3480], False),
        ("tls down", False, [3480, 3443], False),
        ("tls down", True, [3480], True),
    ],
)
def test_launchd_rechecks_policy_and_socket_ownership_on_wake(
    monkeypatch, case, challenge_only, ports, succeeds
):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.remote.mac_public_web_tunnel import MacPublicWebTunnel
    from dreamference.remote.remote_public_web_first_notice import PublicWebFirstNotice
    from dreamference.remote.remote_public_web_settings import PublicWebSettings
    from dreamference.remote.remote_settings import RemoteSettings

    monkeypatch.setattr("sys.platform", "darwin")
    _key(mode=0o644 if case == "shared key" else 0o600)
    recorded = "old.example.org" if case == "stale route" else PUBLIC
    RemoteSettings.write_private("mac-public-route", f"{NAME}\n{recorded}\n")
    PublicWebSettings().write(PUBLIC, staging=True)
    role = "secondary" if case == "secondary" else "primary"
    level = "on" if case == "airgapped" else "off"
    monkeypatch.setattr("dreamference.remote.mac_public_web_tunnel.NodeSettings.role", lambda: role)
    monkeypatch.setattr(
        "dreamference.remote.mac_public_web_tunnel.AirgappedResolver.level", lambda: level
    )
    monkeypatch.setattr(PublicWebFirstNotice, "accepted", lambda self: case != "notice missing")
    queried = []

    def owns(port):
        queried.append(port)
        return port != 3480 or case != "http unowned"

    monkeypatch.setattr(RemoteLaunchd, "owns_listener", owns)
    monkeypatch.setattr(RemoteLaunchd, "_connect", lambda port: port == 3443 and case != "tls down")
    executed = []

    def stand_in(program, args):
        executed.append((program, args))
        raise SystemExit(0)

    monkeypatch.setattr("os.execv", stand_in)
    argv = plistlib.loads(RemoteLaunchd.render_plist(NAME, challenge_only=challenge_only))[
        "ProgramArguments"
    ]
    parsed = DreamferenceCLIController.build_parser().parse_args(argv[1:])
    if succeeds:
        with pytest.raises(SystemExit) as result:
            MacPublicWebTunnel.command(parsed)
        assert result.value.code == 0
        assert executed == [
            ("/usr/bin/ssh", RemoteLaunchd.arguments(NAME, challenge_only=challenge_only))
        ]
    else:
        assert MacPublicWebTunnel.command(parsed) == 1
        assert not executed
    assert queried == ports


@pytest.mark.parametrize("role,box", [("secondary", NAME), ("primary", "other.example.net")])
def test_mac_setup_refuses_before_configuring_the_box(monkeypatch, role, box):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.node.node_settings import NodeSettings
    from dreamference.remote.remote_public_route import RemotePublicRoute
    from dreamference.remote.remote_settings import RemoteSettings

    monkeypatch.setattr("sys.platform", "darwin")
    monkeypatch.setattr(NodeSettings, "role", lambda: role)
    RemoteSettings.write({"dns_name": NAME})
    monkeypatch.setattr(RemotePublicRoute, "setup_command", lambda *a, **kw: pytest.fail("setup"))
    args = DreamferenceCLIController.build_parser().parse_args(
        ["web", "public", "setup", PUBLIC, "--box", box, "--yes"]
    )
    assert DreamferenceCLIController._web_public(args) == 1
    assert not RemoteSettings.path("mac-public-route").exists()


def test_mac_install_refuses_a_stale_route_before_launchctl(monkeypatch):
    from dreamference.remote.mac_public_web_tunnel import MacPublicWebTunnel
    from dreamference.remote.remote_public_web_settings import PublicWebSettings
    from dreamference.remote.remote_settings import RemoteSettings

    _key()
    RemoteSettings.write_private("mac-public-route", f"{NAME}\nold.example.org\n")
    PublicWebSettings().write(PUBLIC, staging=True)
    calls = _calls(monkeypatch)
    assert not MacPublicWebTunnel.install(NAME)
    assert not calls
    assert not any(RemoteLaunchd.plist_path(label).exists() for label in (LISTENER_LABEL, LABEL))


@pytest.mark.parametrize("ready,mode", [(False, 0o600), (True, 0o644)])
def test_tls_promotion_keeps_the_challenge_only_route_on_refusal(monkeypatch, ready, mode):
    from dreamference.remote.mac_public_web_tunnel import MacPublicWebTunnel

    _key(mode=mode)
    path = RemoteLaunchd.plist_path()
    path.parent.mkdir(parents=True)
    challenge = RemoteLaunchd.render_plist(NAME, challenge_only=True)
    path.write_bytes(challenge)
    calls = _calls(monkeypatch)
    monkeypatch.setattr(RemoteLaunchd, "ready", lambda: ready)
    assert not MacPublicWebTunnel.open_tls_route(NAME)
    assert not calls and path.read_bytes() == challenge


def test_a_shared_launch_agent_directory_is_rejected_before_launchctl(monkeypatch):
    _key()
    path = RemoteLaunchd.plist_path()
    path.parent.mkdir(parents=True)
    path.parent.chmod(0o770)
    calls = _calls(monkeypatch)
    with pytest.raises(LaunchdError, match="writable by another user"):
        RemoteLaunchd.install(NAME, PUBLIC)
    assert not calls and not path.exists()


@pytest.mark.parametrize(
    ("fields", "after_pid", "ready"),
    [
        ("p42\nf7\nn127.0.0.1:3443", "42", True),
        ("p43\nf7\nn127.0.0.1:3443", "42", False),
        ("p42\nf7\nn*:3443", "42", False),
        ("p42\nf7\nn127.0.0.1:3443", "43", False),
    ],
)
def test_socket_observation_belongs_to_the_same_live_job(monkeypatch, fields, after_pid, ready):
    pids = iter(["42", after_pid])
    monkeypatch.setattr(RemoteLaunchd, "listener_pid", lambda: next(pids))
    _calls(monkeypatch, code=0, out=fields)
    assert RemoteLaunchd.owns_listener(3443) is ready


@pytest.mark.parametrize("out", ["", "COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\n"])
def test_a_successful_scan_without_records_is_inconclusive(monkeypatch, out):
    _calls(monkeypatch, code=0, out=out)
    with pytest.raises(LaunchdError, match="incomplete"):
        RemoteLaunchd.scan()


@pytest.mark.parametrize("kind", ["writable", "malformed", "symlink", "oversize"])
def test_untrusted_setup_record_cannot_authorize_the_route(monkeypatch, kind):
    from dreamference.remote.mac_public_web_tunnel import MacPublicWebTunnel
    from dreamference.remote.remote_settings import RemoteSettings

    path = RemoteSettings.write_private("mac-public-route", f"{NAME}\n{PUBLIC}\n")
    if kind == "writable":
        path.chmod(0o666)
    elif kind == "malformed":
        path.write_text(f"{NAME}\n--invalid\n")
    elif kind == "symlink":
        real = path.with_suffix(".other")
        path.rename(real)
        path.symlink_to(real)
    else:
        path.write_bytes(b"x" * 513)
    assert MacPublicWebTunnel.box_name() is None
