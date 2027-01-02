"""Wave-one release inventory contract, exercised through the reader's CLI."""

import os
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / ".github/workflows/release-rights.toml"
READER = ROOT / "scripts/rights_manifest.py"


def read(path):
    return subprocess.run([sys.executable, READER, path], capture_output=True, text=True, timeout=5)


def test_the_night_still_gets_exactly_the_two_image_rows(monkeypatch):
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    import rights_image
    import rights_night

    assert list(rights_night.inventory.load()) == ["image-write-gb10", "image-write-hip"]
    assert rights_night.inventory.load().keys() == rights_image.PLATFORMS.keys()


def test_two_package_targets_and_duplicate_or_unknown_keys(tmp_path):
    result = read(MANIFEST)
    assert result.returncode == 0, result.stderr
    source = MANIFEST.read_text()
    # The list holds every right; the two that the night tries are its image rows, and only they.
    listed = tomllib.loads(source)["right"]
    rows = [row for row in listed if row["id"].startswith("image-write-")]
    assert len(listed) > len(rows)
    assert {row["target"] for row in rows} == {
        "ghcr.io/dreamference/ragon-serve",
        "ghcr.io/dreamference/ragon-serve-hip",
    }
    assert len(rows) == 2
    first, second = rows
    parts = source.split("[[right]]")
    path = tmp_path / "rights.toml"
    bad = [
        (source.replace(second["id"], "unknown-right"), "id"),
        (source + 'unknown = "secret-canary"\n', "fields"),
        (source + 'id = "extra"\n', "syntax"),
        (source.replace(second["id"], first["id"]), "duplicate"),
        (source.replace('target = "' + second["target"], 'target = "' + first["target"]), "target"),
        (source.replace("version = 1", "version = true"), "version"),
        (source.replace('not_tried = "stop"', 'not_tried = "maybe"'), "not_tried"),
        (source.replace('not_tried = "stop"', 'not_tried = "accept"'), "not_tried"),
        (source.replace("human = true", 'human = "true"'), "human"),
        (source.split("[[right]]")[0], "fields"),
        ("[[right]]".join(part for part in parts if second["id"] not in part), "inventory"),
        ("", "fields"),
    ]
    for key in ("target", "environment", "credential", "not_tried"):
        bad.append(
            (
                "\n".join(line for line in source.splitlines() if not line.startswith(key + " =")),
                "fields",
            )
        )
    for key in ("workflow", "credential", "probe", "when", "grant_page", "environment"):
        bad.append((source.replace(f'{key} = "{first[key]}"', f'{key} = "secret-canary"'), key))
    for content, reason in bad:
        path.write_text(content)
        outcome = read(path)
        assert outcome.returncode == 2 and reason in outcome.stderr
        assert "secret-canary" not in outcome.stderr + outcome.stdout
    path.write_bytes(b"\xff")
    assert "text" in read(path).stderr
    path.unlink()
    assert "file" in read(path).stderr
    os.mkfifo(path)
    assert "file" in read(path).stderr
    path.unlink()
    path.symlink_to(MANIFEST)
    assert "file" in read(path).stderr
    assert "file" in read(tmp_path).stderr
