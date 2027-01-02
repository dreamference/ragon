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


def test_two_package_targets_and_duplicate_or_unknown_keys(tmp_path):
    result = read(MANIFEST)
    assert result.returncode == 0, result.stderr
    source = MANIFEST.read_text()
    rows = tomllib.loads(source)["right"]
    assert {row["target"] for row in rows} == {
        "ghcr.io/dreamference/ragon-serve",
        "ghcr.io/dreamference/ragon-serve-hip",
    }
    assert len(rows) == 2
    first, second = rows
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
        (source.rsplit("[[right]]", 1)[0], "inventory"),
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
