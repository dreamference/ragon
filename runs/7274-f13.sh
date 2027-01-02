#!/usr/bin/env bash
# est_minutes=1
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
tmp=$(mktemp -d) || exit 1
trap 'rm -rf -- "$tmp"' EXIT
py="${PYTHON:-python3}"

check_full_receipt_and_handoff() {
  "$py" - "$tmp/handoff" <<'PY'
import gzip
import io
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path.cwd() / "tests"))
from test_plugin_copy import (
    ARCHIVE,
    PIN,
    CopyRig,
    digest,
    set_source,
    source_server,
    tar_bytes,
    write_json,
)

root = Path(sys.argv[1])
root.mkdir(parents=True, exist_ok=True)
proof_sh = Path.cwd() / "scripts" / "plugin_mirror_proof.sh"

with source_server() as (source, address):
    rig = CopyRig(root, source, address)
    set_source(source, rig.pins)

    # Repeated CLI option must be refused with exit 2; non-loopback source-base-url and naive --now with exit 1.
    assert rig.run("check", "--now", "2001-01-01T12:00:00Z").returncode == 2
    assert rig.run("check", now="2001-01-01T12:00:00").returncode == 1
    bad_base = subprocess.run(
        [
            sys.executable,
            str(Path.cwd() / "scripts/plugin_copy.py"),
            "make",
            "--pins",
            str(rig.pins),
            "--copy-dir",
            str(rig.directory),
            "--source-base-url",
            "https://source.example.invalid",
        ],
        env=rig.env,
        cwd=rig.env["HOME"],
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    assert bad_base.returncode == 1 and "own copy" in bad_base.stderr.lower()

    # Differing licences (compound/list or marketplace vs plugin.json) are omitted and named.
    fern_doc = {"name": "fern", "version": "1.0", "license": "MIT"}
    fern_tree = {".codex-plugin/plugin.json": json.dumps(fern_doc).encode("utf-8")}
    fern_bundle = io.BytesIO()
    with gzip.GzipFile(fileobj=fern_bundle, mode="wb", mtime=0) as gz:
        gz.write(tar_bytes(fern_tree))
    mixed_files = {
        "example/plugins/fern/.codex-plugin/plugin.json": fern_tree[".codex-plugin/plugin.json"],
        "example/plugins/split/.codex-plugin/plugin.json": json.dumps(
            {"name": "split", "version": "1.0", "license": ["MIT", "Apache-2.0"]}
        ).encode("utf-8"),
        "example/plugins/clash/.codex-plugin/plugin.json": json.dumps(
            {"name": "clash", "version": "1.0", "license": "MIT"}
        ).encode("utf-8"),
        "example/plugins/headless/README.md": b"no manifest",
        "example/plugins/@bad/.codex-plugin/plugin.json": b"{}",
        "example/.agents/plugins/marketplace.json": json.dumps(
            {"plugins": [{"name": "clash", "license": "Proprietary"}]}
        ).encode("utf-8"),
    }
    source.path = f"/example/plugins/tar.gz/{PIN}"
    source.body = gzip.compress(tar_bytes(mixed_files), mtime=0)
    write_json(
        rig.pins,
        {
            "schema": 1,
            "pinned_date": "2000-10-01",
            "upstream_commit": PIN,
            "upstream_tarball_url": "https://source.example.invalid" + source.path,
            "allowed_hosts": ["source.example.invalid"],
            "upstream_tarball_sha256": digest(source.body),
            "plugins": [{**fern_doc, "sha256": digest(fern_bundle.getvalue())}],
        },
    )
    mixed_made = rig.run("make")
    assert mixed_made.returncode == 0, mixed_made.stdout + mixed_made.stderr
    for dropped_name in ("split", "clash", "headless"):
        assert dropped_name in mixed_made.stderr, mixed_made.stderr

    # Restore standard fixture and verify receipt gates + proof handoff.
    source.requests.clear()
    set_source(source, rig.pins)
    made = rig.run("make")
    assert made.returncode == 0, made.stdout + made.stderr

    # Duplicate JSON key in receipt must be refused (never last-key-wins).
    dup_receipt = root / "dup.json"
    dup_receipt.write_text(
        '{"path": ".github/workflows/plugin-copy.yml", "head_branch": "main", '
        '"conclusion": "failure", "conclusion": "success", "head_sha": "' + ("c" * 40) + '"}',
        encoding="utf-8",
    )
    assert rig.run("install", "--run-receipt", str(dup_receipt), "--out", str(root / "dup-out")).returncode == 1

    # Partial, wrong-workflow, bad-commit, in-progress, PR-event and fork receipts must be refused.
    for idx, bad_doc in enumerate(
        (
            {"head_branch": "main", "conclusion": "success"},
            {
                "path": ".github/workflows/docs.yml",
                "head_branch": "main",
                "conclusion": "success",
                "head_sha": "c" * 40,
            },
            {
                "path": ".github/workflows/plugin-copy.yml",
                "head_branch": "main",
                "conclusion": "success",
                "head_sha": "short",
            },
            {
                "path": ".github/workflows/plugin-copy.yml",
                "head_branch": "main",
                "conclusion": "success",
                "status": "in_progress",
                "head_sha": "c" * 40,
            },
            {
                "path": ".github/workflows/plugin-copy.yml",
                "head_branch": "main",
                "conclusion": "success",
                "event": "pull_request",
                "head_sha": "c" * 40,
            },
            {
                "path": ".github/workflows/plugin-copy.yml",
                "head_branch": "main",
                "conclusion": "success",
                "head_sha": "c" * 40,
                "repository": {"id": 1, "full_name": "example/product"},
                "head_repository": {"id": 2, "full_name": "other/product"},
            },
        )
    ):
        bad_path = write_json(root / f"bad-{idx}.json", bad_doc)
        bad_res = rig.run("install", "--run-receipt", str(bad_path), "--out", str(root / f"bad-out-{idx}"))
        assert bad_res.returncode == 1 and "own copy" in (bad_res.stdout + bad_res.stderr).lower()
        assert not (root / f"bad-out-{idx}" / ARCHIVE).exists()

    # Receipt inside copy-dir must be refused (nothing inside the copy proves itself).
    inside = write_json(
        rig.directory / "inside.json",
        {
            "path": ".github/workflows/plugin-copy.yml",
            "head_branch": "main",
            "conclusion": "success",
            "head_sha": "c" * 40,
        },
    )
    bad_in = rig.run("install", "--run-receipt", str(inside), "--out", str(root / "bad-in"))
    assert bad_in.returncode == 1 and "own copy" in (bad_in.stdout + bad_in.stderr).lower()
    inside.unlink()

    # Complete host receipt succeeds and delivers byte-identical archive to the proof boundary.
    receipt = write_json(
        root / "run.json",
        {
            "path": ".github/workflows/plugin-copy.yml",
            "head_branch": "main",
            "conclusion": "success",
            "status": "completed",
            "event": "schedule",
            "head_sha": "c" * 40,
            "repository": {"id": 1, "full_name": "example/product"},
            "head_repository": {"id": 1, "full_name": "example/product"},
        },
    )
    out = root / "dist"
    good = rig.run("install", "--run-receipt", str(receipt), "--out", str(out))
    assert good.returncode == 0, good.stdout + good.stderr
    installed = out / ARCHIVE

    runner = root / "bwrap"
    runner.write_text(
        '#!/bin/sh\n[ "$1" = --unshare-net ] || exit 5\n'
        'while [ "$#" -gt 1 ]; do\n'
        '  if [ "$1" = --archive ]; then cp -- "$2" "$OBSERVED" || exit 6; exit "$RUNNER_STATUS"; fi\n'
        "  shift\ndone\nexit 6\n",
        encoding="utf-8",
    )
    runner.chmod(0o755)
    client = root / "example-client"
    client.touch()
    scratch = root / "scratch"
    scratch.mkdir()
    for status in (0, 7):
        observed = root / f"observed-{status}"
        done = subprocess.run(
            ["bash", str(proof_sh), str(client), str(installed)],
            env=dict(
                rig.env,
                PATH=f"{root}:{rig.env['PATH']}",
                PYTHON=sys.executable,
                OBSERVED=str(observed),
                RUNNER_STATUS=str(status),
                TMPDIR=str(scratch),
            ),
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        assert done.returncode == status, done.stdout + done.stderr
        assert not list(scratch.iterdir())
        assert observed.read_bytes() == installed.read_bytes() == rig.archive.read_bytes()
    assert not Path(rig.env["ATTEMPTS"]).exists()
PY
}

if command -v zstd >/dev/null &&
  "$py" -m pytest -q --basetemp "$tmp/pytest" \
    tests/test_plugin_copy.py \
    tests/test_plugin_mirror_proof.py \
    -k "not test_the_suite_gets_the_exact_archive_installed_for_shipping and not test_unmodified_codex" &&
  check_full_receipt_and_handoff; then
  result=PASS
fi
printf 'RUN-RESULT issue=7274 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ "$result" == PASS ]]
