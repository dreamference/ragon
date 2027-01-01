"""The repeat-start snapshot keeps the Windows launcher's generated aliases in scope."""

import pytest
from test_migrated_rollout_paths import assert_files, files


@pytest.mark.xfail(strict=True, reason="bug #7090: Windows patch aliases retain the random directory")
def test_windows_batch_aliases_survive_a_repeat_start_snapshot(tmp_path):
    original = tmp_path / "tmp" / "arg0" / "codex-arg0-one"
    original.mkdir(parents=True)
    for name in ("apply_patch.bat", "applypatch.bat"):
        (original / name).write_bytes(b"fixture launcher")
    expected = files(tmp_path, repeat_start=True)

    restarted = original.rename(original.with_name("codex-arg0-two"))
    assert_files(tmp_path, expected, repeat_start=True)

    alias = restarted / "apply_patch.bat"
    alias.write_bytes(b"changed")
    with pytest.raises(AssertionError, match="apply_patch.bat"):
        assert_files(tmp_path, expected, repeat_start=True)
    alias.write_bytes(b"fixture launcher")

    (restarted / "unexpected.bat").write_bytes(b"untracked")
    with pytest.raises(AssertionError, match="unexpected.bat"):
        assert_files(tmp_path, expected, repeat_start=True)
