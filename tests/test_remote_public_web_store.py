"""The certificate folders refuse anything that could leak a key or redirect a write."""

import os
import sys
import threading
from pathlib import Path

import pytest

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_store import PublicWebStore, valid_name

NAME = "alice.example.org"


@pytest.fixture
def store(tmp_path: Path) -> PublicWebStore:
    return PublicWebStore(tmp_path / "web-public")


@pytest.mark.parametrize("name", ["a.example.org", "abc", "a-b.c1.example.org", "x" * 63 + ".org"])
def test_good_names(name: str) -> None:
    assert valid_name(name)


@pytest.mark.parametrize(
    "name",
    [
        "",
        "A.org",
        "-a.org",
        "a-.org",
        "a..org",
        "../x",
        "a/b",
        "10.0.0.1",
        "a b",
        "x" * 64 + ".org",
        " a.org",
        "a_b.org",
        "*.org",
    ],
)
def test_bad_names(name: str, store: PublicWebStore) -> None:
    assert not valid_name(name)
    with pytest.raises(PublicRouteError):
        store.folder(name, staging=False)


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no POSIX mode bits")
def test_a_key_is_created_with_its_final_mode(store: PublicWebStore) -> None:
    store.install(NAME, b"KEY", b"CHAIN", staging=False)
    path = store.folder(NAME, staging=False) / "serving.pem"
    assert path.stat().st_mode & 0o777 == 0o600
    assert path.read_bytes() == b"KEY\nCHAIN"
    assert store.serving(NAME, staging=False) == b"KEY\nCHAIN"


def test_an_empty_key_or_chain_is_never_installed(store: PublicWebStore) -> None:
    for key, chain in ((b"", b"c"), (b"k", b" \n"), (b"", b"")):
        with pytest.raises(PublicRouteError):
            store.install(NAME, key, chain, staging=False)
    assert store.serving(NAME, staging=False) is None


def test_a_replaced_pair_is_all_old_or_all_new(store: PublicWebStore) -> None:
    store.install(NAME, b"K1", b"C1", staging=False)
    store.install(NAME, b"K2", b"C2", staging=False)
    assert store.serving(NAME, staging=False) == b"K2\nC2"
    assert [p.name for p in store.folder(NAME, staging=False).iterdir()] == ["serving.pem"]


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no POSIX mode bits")
def test_a_key_file_open_to_others_is_refused(store: PublicWebStore) -> None:
    store.install(NAME, b"K", b"C", staging=False)
    path = store.folder(NAME, staging=False) / "serving.pem"
    path.chmod(0o640)
    with pytest.raises(PublicRouteError, match="open to other users"):
        store.serving(NAME, staging=False)


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no POSIX mode bits")
def test_a_folder_open_to_others_is_refused_before_a_key_is_written(store: PublicWebStore) -> None:
    store.root.mkdir(parents=True)
    store.root.chmod(0o755)
    with pytest.raises(PublicRouteError, match="open to other users"):
        store.install(NAME, b"K", b"C", staging=False)
    assert not (store.root / "production").exists()


def test_a_symlinked_root_or_file_is_refused(tmp_path: Path, store: PublicWebStore) -> None:
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir(mode=0o700)
    store.root.parent.mkdir(parents=True, exist_ok=True)
    Path(store.root).symlink_to(elsewhere)
    with pytest.raises(PublicRouteError):
        store.install(NAME, b"K", b"C", staging=False)
    assert list(elsewhere.iterdir()) == []


def test_a_symlinked_key_file_is_refused(tmp_path: Path, store: PublicWebStore) -> None:
    store.install(NAME, b"K", b"C", staging=False)
    path = store.folder(NAME, staging=False) / "serving.pem"
    target = tmp_path / "target"
    target.write_bytes(b"secret")
    target.chmod(0o600)
    path.unlink()
    Path(path).symlink_to(target)
    with pytest.raises(PublicRouteError):
        store.serving(NAME, staging=False)


@pytest.mark.parametrize("token", ["", "../x", "a/b", "a.b", "x" * 129, "a b", "a\n"])
def test_a_challenge_token_is_a_bare_word(store: PublicWebStore, token: str) -> None:
    with pytest.raises(PublicRouteError):
        store.put_challenge(token, "x")
    with pytest.raises(PublicRouteError):
        store.drop_challenge(token)


def test_the_state_keeps_only_known_fields(store: PublicWebStore) -> None:
    store.save_state(
        NAME, {"not_after": 5, "private_key": "NO", "renewal_failed": True}, staging=False
    )
    record = store.state(NAME, staging=False) or {}
    assert "private_key" not in record and record["not_after"] == 5 and record["name"] == NAME


def test_an_unreadable_state_is_unknown_not_an_error(store: PublicWebStore) -> None:
    store.save_state(NAME, {}, staging=False)
    (store.folder(NAME, staging=False) / "state.json").write_text("{not json")
    assert store.state(NAME, staging=False) is None


def test_a_writer_that_loses_the_exclusive_create_leaves_the_other_writers_file(
    store: PublicWebStore, monkeypatch: pytest.MonkeyPatch
) -> None:
    store.prepare(NAME, staging=False)
    folder = store.folder(NAME, staging=False)
    monkeypatch.setattr("secrets.token_hex", lambda _n: "fixed")
    other = folder / f".serving.pem.{os.getpid()}.fixed.new"
    other.write_bytes(b"the other writer's half-written key")
    other.chmod(0o600)
    with pytest.raises(FileExistsError):
        store.install(NAME, b"K", b"C", staging=False)
    assert other.read_bytes() == b"the other writer's half-written key"
    assert store.serving(NAME, staging=False) is None


def test_every_write_has_its_own_temporary_file(
    store: PublicWebStore, monkeypatch: pytest.MonkeyPatch
) -> None:
    names: list[str] = []
    real_open = os.open

    def spy(path: object, *args: object, **kwargs: object) -> int:
        names.append(str(path))
        return real_open(path, *args, **kwargs)  # type: ignore[arg-type]

    monkeypatch.setattr(os, "open", spy)
    store.install(NAME, b"K", b"C", staging=False)
    store.install(NAME, b"K2", b"C2", staging=False)
    temporaries = [n for n in names if n.endswith(".new")]
    assert len(temporaries) == 2
    assert len(set(temporaries)) == 2


@pytest.mark.skipif(
    sys.platform == "win32", reason="Windows refuses to replace a file another thread holds open"
)
def test_concurrent_writers_all_succeed_and_leave_no_temporary_file(store: PublicWebStore) -> None:
    store.prepare(NAME, staging=False)
    errors: list[BaseException] = []

    def write(number: int) -> None:
        try:
            store.install(NAME, b"K%d" % number, b"C", staging=False)
        except BaseException as error:  # noqa: BLE001
            errors.append(error)

    threads = [threading.Thread(target=write, args=(n,)) for n in range(16)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert errors == []
    assert not [p for p in store.root.rglob("*") if p.name.endswith(".new")]
    served = store.serving(NAME, staging=False)
    assert served is not None
    assert served.startswith(b"K")


def test_an_oversized_saved_account_is_refused_without_replacing_it(store):
    from dreamference.remote.remote_public_web_store import MAX_FILE

    store.save_account_key(b"original", staging=True)
    with pytest.raises(PublicRouteError):
        store.save_account_key(b"x" * (MAX_FILE + 1), staging=True)
    assert store.account_key(staging=True) == b"original"
    (store.root / "staging" / "account.key").write_bytes(b"x" * (MAX_FILE + 1))
    with pytest.raises(PublicRouteError):
        store.account_key(staging=True)


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no POSIX mode bits")
def test_the_internet_bar_list_round_trips_under_the_sign_in_key(store: PublicWebStore) -> None:
    """Row 74 security review (PW-6): `deny` writes the list the node's sign-in reads."""
    import json

    from dreamference.remote.remote_public_web_store import DENIED

    assert store.denied() == []
    assert store.set_denied(" Ann ", True)
    assert not store.set_denied("ANN", True)
    assert store.denied() == ["ann"]
    path = store.root / DENIED
    assert path.stat().st_mode & 0o777 == 0o600
    assert json.loads(path.read_text()) == {"denied": ["ann"]}
    assert store.set_denied("ann", False)
    assert store.denied() == []
    with pytest.raises(PublicRouteError):
        store.set_denied("  ", True)


def test_an_unreadable_bar_list_is_an_error_not_an_empty_list(store: PublicWebStore) -> None:
    from dreamference.remote.remote_public_web_store import DENIED

    store.set_denied("ann", True)
    (store.root / DENIED).write_text("not json")
    with pytest.raises(PublicRouteError):
        store.denied()


def test_the_bar_list_file_and_key_are_the_ones_the_node_reads() -> None:
    from dreamference.remote.remote_public_web_store import DENIED, NAME_KEY_CHARS

    rs = Path(__file__).resolve().parents[1] / "ragon-rs/web/src"
    assert f'pub const DENIED: &str = "{DENIED}";' in (rs / "public_front.rs").read_text()
    limits = (rs / "public_limits.rs").read_text()
    assert f"pub const NAME_CHARS: usize = {NAME_KEY_CHARS};" in limits
    assert "name.trim().to_lowercase().chars().take(NAME_CHARS).collect()" in limits


def test_deny_and_allow_are_admin_commands(store: PublicWebStore, capsys) -> None:
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.remote.remote_public_web_admin import PublicWebAdmin

    args = DreamferenceCLIController.build_parser().parse_args(["web", "public", "deny", "Ann"])
    assert (args.public_command, args.user) == ("deny", "Ann")
    admin = PublicWebAdmin(certificate=object(), settings=object(), notice=object())  # type: ignore[arg-type]
    assert admin.deny("Ann", store) == 0
    assert store.denied() == ["ann"]
    assert admin.allow("ann", store) == 0
    assert store.denied() == []
    assert "ann is barred from the internet" in capsys.readouterr().out
