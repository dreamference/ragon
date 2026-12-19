"""The enterprise secret box on its own: key file, purpose binding, damaged input."""

import base64
import stat

import pytest

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_secret_box import (
    NONCE_BYTES,
    SECRET_KEY_BYTES,
    SECRET_KEY_FILE,
    EnterpriseSecretBox,
)


@pytest.fixture
def box(tmp_path):
    return EnterpriseSecretBox(tmp_path / "state" / SECRET_KEY_FILE)


def test_nothing_is_written_until_something_is_sealed(box):
    assert not box.path.parent.exists()
    box.seal("x", "p")
    assert box.path.exists()


def test_the_key_is_made_owner_only_with_the_right_length_and_leaves_no_temp_file(box):
    box.seal("x", "p")
    assert stat.S_IMODE(box.path.stat().st_mode) == 0o600
    assert len(box.path.read_bytes()) == SECRET_KEY_BYTES
    assert [item.name for item in box.path.parent.iterdir()] == [SECRET_KEY_FILE]


def test_a_loose_key_file_mode_is_tightened_on_next_use(box):
    box.seal("x", "p")
    box.path.chmod(0o644)
    box.seal("y", "p")
    assert stat.S_IMODE(box.path.stat().st_mode) == 0o600


def test_an_existing_key_is_kept_and_a_new_box_opens_what_the_old_sealed(box):
    sealed = box.seal("client-secret", "client")
    before = box.path.read_bytes()
    other = EnterpriseSecretBox(box.path)
    assert other.open(sealed, "client") == "client-secret"
    assert box.path.read_bytes() == before


def test_a_sealed_value_opens_only_for_its_purpose(box):
    sealed = box.seal("tokens", "waiting")
    assert box.open(sealed, "waiting") == "tokens"
    with pytest.raises(EnterpriseError) as refused:
        box.open(sealed, "refresh")
    assert refused.value.code == "secret-key"


def test_sealing_twice_gives_different_texts_and_the_text_is_not_visible(box):
    one, two = box.seal("same", "p"), box.seal("same", "p")
    assert one != two
    raw = base64.b64decode(one)
    assert b"same" not in raw
    assert len(raw) == NONCE_BYTES + len(b"same") + 16


def test_a_text_with_non_ascii_characters_round_trips(box):
    assert box.open(box.seal("Zoë ✓", "p"), "p") == "Zoë ✓"


def test_a_flipped_byte_is_refused(box):
    raw = bytearray(base64.b64decode(box.seal("x", "p")))
    raw[-1] ^= 1
    with pytest.raises(EnterpriseError) as refused:
        box.open(base64.b64encode(bytes(raw)).decode(), "p")
    assert refused.value.code == "secret-key"


@pytest.mark.parametrize("garbage", ["", "not base64!!", "AAAA", "A" * 30])
def test_garbage_is_refused_as_an_enterprise_error_not_a_crash(box, garbage):
    with pytest.raises(EnterpriseError) as refused:
        box.open(garbage, "p")
    assert refused.value.code == "secret-key"


def test_a_value_sealed_under_another_key_is_refused(tmp_path):
    one = EnterpriseSecretBox(tmp_path / "one.key")
    two = EnterpriseSecretBox(tmp_path / "two.key")
    with pytest.raises(EnterpriseError):
        two.open(one.seal("x", "p"), "p")


@pytest.mark.parametrize("size", [0, SECRET_KEY_BYTES - 1, SECRET_KEY_BYTES + 1])
def test_a_key_file_of_the_wrong_size_is_reported_damaged_not_replaced(box, size):
    box.seal("x", "p")
    box.path.write_bytes(b"k" * size)
    with pytest.raises(EnterpriseError) as refused:
        box.seal("y", "p")
    assert refused.value.code == "secret-key"
    assert "damaged" in str(refused.value)
    assert box.path.read_bytes() == b"k" * size


def test_a_losing_racer_leaves_the_winners_key(box, monkeypatch):
    box.path.parent.mkdir(parents=True)
    winner = b"w" * SECRET_KEY_BYTES
    real_link = __import__("os").link

    def late(made, target):
        box.path.write_bytes(winner)
        return real_link(made, target)

    monkeypatch.setattr("os.link", late)
    assert box.key() == winner
    assert [item.name for item in box.path.parent.iterdir()] == [SECRET_KEY_FILE]
