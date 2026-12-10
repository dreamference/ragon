"""The macOS launchd agent for the public page's tunnel (PW-66, row PW16): golden plist, key mode, scan.

`launchctl`, `lsof` and `pmset` never run: the class's `_run` seam is replaced, HOME is the test's own.
"""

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
    monkeypatch.setattr("shutil.which", lambda word: "/usr/bin/ssh")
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
    args = record["ProgramArguments"]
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
    path.parent.mkdir(parents=True)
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
    assert words[1:] == ["web", "serve", "--public", PUBLIC, "--public-port", "3443"]
    record = plistlib.loads(RemoteLaunchd.render_listener_plist(PUBLIC))
    assert record["ProgramArguments"] == words
    assert "public-listener" not in " ".join(words)
    for bad in ("", "a b.example", "-oFoo.bar", "10.0.0.1", "x.example\n--lan"):
        with pytest.raises(LaunchdError):
            RemoteLaunchd.listener_arguments(bad)


def _web_parser_accepts(command: str, argv: list[str]) -> bool:
    """A stand-in for `unexpected_argument` built from the Rust parser's own table in cli.rs."""
    import re

    source = (Path(__file__).parents[1] / "ragon-rs/web/src/cli.rs").read_text()
    row = re.search(r'"serve" \| "start" => \(&\[(?P<s>[^\]]*)\], &\[(?P<v>[^\]]*)\]\)', source)
    assert row, "the serve/start row of the web parser moved"
    switches, valued = (re.findall(r'"([^"]+)"', row.group(k)) for k in ("s", "v"))
    words = iter(argv)
    for word in words:
        if word in valued:
            if next(words, None) is None:
                return False
        elif word not in switches:
            return False
    return True


def test_the_listener_argv_is_accepted_by_the_web_commands_own_parser(monkeypatch):
    words = RemoteLaunchd.listener_arguments(PUBLIC)
    assert words[1:3] == ["web", "serve"]
    assert _web_parser_accepts("serve", words[3:])
    # the stand-in is not vacuous: a flag the parser does not list, or a bare one, is refused
    assert not _web_parser_accepts("serve", [*words[3:], "--public-listener"])
    assert not _web_parser_accepts("serve", ["--public"])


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
