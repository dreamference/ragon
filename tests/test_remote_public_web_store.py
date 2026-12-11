"""The certificate folders refuse anything that could leak a key or redirect a write."""

import os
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


def test_a_key_file_open_to_others_is_refused(store: PublicWebStore) -> None:
    store.install(NAME, b"K", b"C", staging=False)
    path = store.folder(NAME, staging=False) / "serving.pem"
    path.chmod(0o640)
    with pytest.raises(PublicRouteError, match="open to other users"):
        store.serving(NAME, staging=False)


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


def _serving_path(store: PublicWebStore) -> Path:
    store.install(NAME, b"K", b"C", staging=False)
    return store.folder(NAME, staging=False) / "serving.pem"


def test_a_link_swapped_in_after_the_check_is_never_read(
    tmp_path: Path, store: PublicWebStore, monkeypatch: pytest.MonkeyPatch
) -> None:
    path = _serving_path(store)
    target = tmp_path / "target"
    target.write_bytes(b"secret")
    target.chmod(0o600)
    check = store._check

    def check_then_swap(checked: Path, **kwargs: bool) -> None:
        check(checked, **kwargs)
        checked.unlink()
        checked.symlink_to(target)  # the race: the name is a link only after it passed the check

    monkeypatch.setattr(store, "_check", check_then_swap)
    with pytest.raises((PublicRouteError, OSError)):
        store.serving(NAME, staging=False)
    assert path.is_symlink(), "the swap really happened"


def test_a_file_replaced_between_open_and_the_identity_check_is_refused(
    tmp_path: Path, store: PublicWebStore, monkeypatch: pytest.MonkeyPatch
) -> None:
    path = _serving_path(store)
    other = tmp_path / "other"
    other.write_bytes(b"other")
    other.chmod(0o600)
    real = store._check_open_file

    def swap_then_check(checked: Path, opened: os.stat_result) -> None:
        Path(other).replace(checked)  # a different private file now holds the name
        real(checked, opened)

    monkeypatch.setattr(store, "_check_open_file", swap_then_check)
    with pytest.raises(PublicRouteError, match="changed during open"):
        store.serving(NAME, staging=False)
    assert path.read_bytes() == b"other"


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
