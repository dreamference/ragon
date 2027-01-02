"""Release copy refresh and installation through their GitHub Actions entry points."""

from __future__ import annotations

import hashlib
import io
import json
import re
import sys
import tarfile
import tomllib
import zipfile
from datetime import UTC, datetime, timedelta
from fnmatch import fnmatchcase
from pathlib import Path

import pytest
import yaml

from tests.fixtures.outside_copies_job.harness import Runner, execute

ROOT = Path(__file__).resolve().parents[1]
ACTION = ".github/actions/outside-copies/action.yml"
WORKFLOW = ".github/workflows/outside-copies.yml"
INVENTORY = ".github/outside-copies.toml"
PRIVATE_BYTES = b"restricted-editor-fixture"
SECOND_PRIVATE_BYTES = b"restricted-codec-fixture"
API_BODY_MARKER = "confidential-api-body-marker"
API_ERROR_MARKER = "confidential-api-error-marker"
FAKE_GH_SCRIPT = """#!/usr/bin/env python3
import json
import os
import shutil
import sys
from pathlib import Path

args = sys.argv[1:]
host = Path(os.environ["FAKE_HOST"])
with (host / "gh-calls").open("a", encoding="utf-8") as calls:
    calls.write(json.dumps(args) + "\\n")


def option(flag):
    return args[args.index(flag) + 1]


if args[:2] == ["run", "list"] and option("--workflow") == "outside-copies.yml":
    print((host / "runs.json").read_text())
elif args[:2] == ["run", "download"] and args[2] == "101":
    if option("--name") != "outside-copies":
        sys.exit("unknown artifact")
    destination = Path(option("--dir"))
    if os.environ.get("FAKE_CUT_DOWNLOAD"):
        destination.mkdir(parents=True, exist_ok=True)
        (destination / "unfinished").write_text("interrupted artifact transfer")
        sys.exit(1)
    shutil.copytree(host / "artifact", destination, dirs_exist_ok=True)
elif args[:1] == ["api"] and len(args) == 2:
    assert os.environ.get("GH_TOKEN") == "fixture-private-token"
    if args[1] != (host / "api-endpoint").read_text():
        sys.exit(f"unexpected api endpoint: {args[1]}")
    sys.stdout.buffer.write((host / "api-body").read_bytes())
    sys.stderr.buffer.write((host / "api-stderr").read_bytes())
    sys.exit(int((host / "api-status").read_text()))
elif args[:3] == ["release", "upload", "outside-copies"]:
    assert os.environ.get("GH_TOKEN") == "fixture-private-token"
    repository = option("--repo")
    (host / "private-upload-repo").write_text(repository)
    sys.stdout.buffer.write(f"uploaded to {repository}\\n".encode())
    if os.environ.get("FAKE_FAIL_PRIVATE_UPLOAD"):
        (host / "private-upload.part").write_bytes(Path(args[3]).read_bytes()[:32])
        sys.exit("release asset upload failed")
    shutil.copyfile(args[3], host / "private-upload")
else:
    sys.exit("unexpected code-host command")
"""
OFFLINE = {
    "file": {
        "CARGO_NET_OFFLINE": "true",
        "npm_config_offline": "true",
        "HF_HUB_OFFLINE": "1",
        "PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD": "1",
    },
    "oci": {"OUTSIDE_COPIES_OCI_PULL_ARGS": "--pull=never"},
    "pypi-wheel": {"PIP_NO_INDEX": "1"},
}


def read_yaml(path):
    if not (ROOT / path).is_file():
        pytest.fail(f"{path} missing", pytrace=False)
    return yaml.load((ROOT / path).read_text(), Loader=yaml.BaseLoader)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def source_rows(repo, env=None):
    result = execute([sys.executable, "scripts/outside_copies.py", "list"], repo, env)
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def make_image():
    config = b"{}"
    manifest = json.dumps(
        {"schemaVersion": 2, "config": {"digest": f"sha256:{sha(config)}"}, "layers": []}
    ).encode()
    digest = sha(manifest)
    media_type = "application/vnd.oci.image.manifest.v1+json"
    index = (
        json.dumps(
            {
                "schemaVersion": 2,
                "manifests": [
                    {"mediaType": media_type, "digest": f"sha256:{digest}", "size": len(manifest)}
                ],
            },
            sort_keys=True,
            separators=(",", ":"),
        ).encode()
        + b"\n"
    )
    blob = io.BytesIO()
    with tarfile.open(fileobj=blob, mode="w") as archive:
        for name, data in {
            "index.json": index,
            "oci-layout": b'{"imageLayoutVersion":"1.0.0"}\n',
            f"blobs/sha256/{digest}": manifest,
            f"blobs/sha256/{sha(config)}": config,
        }.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return digest, blob.getvalue()


def snapshot(root):
    return {
        p.relative_to(root): (p.read_bytes(), p.stat().st_ino, p.stat().st_mtime_ns)
        for p in root.rglob("*")
        if p.is_file()
    }


def seed(runner, entries):
    """Provide one immutable run with real F26 envelopes and an expanded list identity."""
    text = ""
    bundle = runner.host / "artifact"
    store = bundle / "copies"
    store.mkdir(parents=True)
    (store / ".public").touch()
    for name, kind, payload, digest, public in entries:
        fields = {
            "name": name,
            "kind": kind,
            "source": f"https://packages.invalid/{name}",
            "platform": "any",
            "version": "1",
            "sha256": digest,
            "pin": "pins.toml",
            "licence": "test-licence",
            "redistributable": public,
            "max_age_days": 30,
            "pieces": ["X"],
        }
        text += "[[copy]]\n" + "".join(
            f"{key} = {json.dumps(value)}\n" for key, value in fields.items()
        )
        if public:
            header = {k: fields[k] for k in ("kind", "name", "platform", "sha256", "version")}
            header.update(format=1, taken=datetime.now(UTC).replace(microsecond=0).isoformat())
            write_copy(store / f"{name}.copy", header, payload)
    (runner.repo / INVENTORY).write_text(text)
    rows = sorted(source_rows(runner.repo, runner.env), key=lambda row: row["name"])
    (bundle / "inventory-sha256").write_text(
        sha(json.dumps(rows, sort_keys=True, separators=(",", ":")).encode())
    )
    (bundle / "licences.json").write_text(
        json.dumps({row["name"]: row["licence"] for row in rows if row["redistributable"]})
    )
    (runner.host / "runs.json").write_text(
        json.dumps(
            [
                {
                    "databaseId": 101,
                    "headBranch": "main",
                    "conclusion": "success",
                    "status": "completed",
                    "headSha": "b" * 40,
                }
            ]
        )
    )
    configure_private_store(runner)
    return store


def configure_private_store(runner, repository="example/vault", body=None, status=0):
    gh_bin = runner.path / "bin/gh"
    gh_bin.unlink(missing_ok=True)
    gh_bin.write_text(FAKE_GH_SCRIPT)
    gh_bin.chmod(0o755)
    if body is None:
        body = _json_reply(private=True, full_name=repository)
    (runner.host / "api-endpoint").write_text(f"repos/{repository}")
    (runner.host / "api-body").write_bytes(body)
    (runner.host / "api-stderr").write_bytes(f"{API_ERROR_MARKER}\n".encode())
    (runner.host / "api-status").write_text(str(status))
    base_evaluate = Runner.evaluate.__get__(runner, Runner)

    def evaluate(value):
        replaced = re.sub(
            r"\$\{\{\s*vars\.OUTSIDE_COPIES_PRIVATE_REPOSITORY\s*\}\}",
            lambda _: repository,
            value,
        )
        return base_evaluate(replaced)

    runner.evaluate = evaluate


def _json_reply(**fields):
    return json.dumps({"description": API_BODY_MARKER, **fields}).encode()


def _refused(name, body=None, *, repo="example/vault", status=0, no_fetch=False, private=True):
    payload = _json_reply(private=True, full_name="example/vault") if body is None else body
    return (name, repo, status, payload, no_fetch, private)


def refresh_job_steps():
    workflow = read_yaml(WORKFLOW)
    (job,) = (
        job
        for job in workflow["jobs"].values()
        if any(step.get("uses", "").startswith("actions/upload-artifact@") for step in job["steps"])
    )
    return job["steps"]


def write_copy(path, header, payload):
    data = json.dumps(header, sort_keys=True, separators=(",", ":")).encode() + b"\n" + payload
    path.write_bytes(data + sha(data).encode())


def files(*names):
    return [(name, "file", name.encode(), sha(name.encode()), True) for name in names]


def test_every_tool_is_told_to_ask_nobody(tmp_path):
    kinds = {row["kind"] for row in source_rows(ROOT)}
    assert kinds <= OFFLINE.keys(), f"copy kinds without offline settings: {kinds - OFFLINE.keys()}"
    action = read_yaml(ACTION)
    runner = Runner(tmp_path)
    digest, image = make_image()
    wheel, wheel_archive = "bravo-1-py3-none-any.whl", io.BytesIO()
    with zipfile.ZipFile(wheel_archive, "w") as archive:
        archive.writestr("bravo-1.dist-info/WHEEL", "Wheel-Version: 1.0\nTag: py3-none-any\n")
    data = wheel_archive.getvalue()
    store = seed(
        runner,
        [
            *files("alpha"),
            ("image", "oci", image, digest, True),
            ("bravo-wheel", "pypi-wheel", data, sha(data), True),
        ],
    )
    (store.parent / "wheel-filenames.json").write_text(json.dumps({"bravo-wheel": wheel}))
    runner.inputs["names"] = "alpha image bravo-wheel"
    assert runner.steps(action["runs"]["steps"]) == 0, runner.log
    env = runner.env
    root = Path(env["OUTSIDE_COPIES_DIR"])
    assert root == runner.target and root.is_dir()
    assert runner.evaluate(action["outputs"]["directory"]["value"]) == str(root)
    assert {key: env.get(key) for kind in kinds for key in OFFLINE[kind]} == {
        key: value for kind in kinds for key, value in OFFLINE[kind].items()
    }
    assert (root / "files/alpha").read_bytes() == b"alpha"
    assert (root / "oci/image/index.json").is_file()
    assert Path(env["PIP_FIND_LINKS"]) == root / "wheels"
    assert (root / "wheels" / wheel).read_bytes() == data
    (root / "wheels" / wheel).unlink()
    result = execute(
        [
            sys.executable,
            "-m",
            "pip",
            "--disable-pip-version-check",
            "download",
            "--no-deps",
            "--index-url",
            "https://packages.invalid/simple",
            "bravo==1",
        ],
        runner.repo,
        env,
    )
    assert result.returncode and "No matching distribution" in result.stderr
    assert "packages.invalid" not in result.stdout + result.stderr


@pytest.mark.parametrize(
    "damage", ["missing", "old", "cut", "other-list", "legacy", "red", "other-branch", "private"]
)
def test_installation_refuses_before_changing_existing_copies(tmp_path, damage):
    action = read_yaml(ACTION)
    runner = Runner(tmp_path)
    entries = files("alpha", "bravo")
    if damage == "private":
        entries[1] = ("bravo", "file", b"bravo", sha(b"bravo"), False)
    store = seed(runner, entries)
    runner.inputs["names"] = "alpha bravo"
    runner.target.mkdir()
    (runner.target / "previous").write_text("last good")
    before = snapshot(runner.target)
    if damage == "missing":
        (store / "bravo.copy").unlink()
    elif damage == "cut":
        (store / "bravo.copy").write_bytes((store / "bravo.copy").read_bytes()[:-1])
    elif damage == "old":
        path = store / "bravo.copy"
        head = json.loads(path.read_bytes().split(b"\n", 1)[0])
        head["taken"] = (datetime.now(UTC) - timedelta(days=30, seconds=2)).isoformat()
        write_copy(path, head, b"bravo")
    elif damage == "other-list":
        inventory = runner.repo / INVENTORY
        inventory.write_text(
            inventory.read_text().replace('licence = "test-licence"', 'licence = "other-licence"')
        )
    elif damage == "legacy":
        (store.parent / "inventory-sha256").unlink()
    elif damage in {"red", "other-branch"}:
        path = runner.host / "runs.json"
        runs = json.loads(path.read_text())
        key, value = ("conclusion", "failure") if damage == "red" else ("headBranch", "topic")
        runs[0][key] = value
        path.write_text(json.dumps(runs))
    assert runner.steps(action["runs"]["steps"]) != 0
    assert re.search(r"own copy[^\n]*\bbravo\b", runner.log), runner.log
    assert snapshot(runner.target) == before
    assert "OUTSIDE_COPIES_DIR" not in runner.env


def test_installation_refuses_foreign_destination_folder(tmp_path):
    action = read_yaml(ACTION)
    runner = Runner(tmp_path)
    seed(runner, files("alpha", "bravo"))
    runner.inputs["names"] = "alpha bravo"
    runner.target.mkdir()
    (runner.target / "foreign.txt").write_text("keep")
    before = snapshot(runner.target)
    assert runner.steps(action["runs"]["steps"]) != 0
    assert re.search(r"own copy[^\n]*\balpha\b[^\n]*did not make", runner.log), runner.log
    assert re.search(r"own copy[^\n]*\bbravo\b[^\n]*did not make", runner.log), runner.log
    assert snapshot(runner.target) == before
    assert not list(runner.target.parent.glob(".own-copies-*"))
    assert "OUTSIDE_COPIES_DIR" not in runner.env
    assert not runner.outputs


def test_installation_refuses_pull_request_run_on_main_branch(tmp_path):
    action = read_yaml(ACTION)
    runner = Runner(tmp_path)
    seed(runner, files("alpha"))
    assert runner.steps(action["runs"]["steps"]) == 0, runner.log
    before = snapshot(runner.target)
    runner.env.pop("OUTSIDE_COPIES_DIR")
    runner.outputs.clear()
    runner.log = ""
    path = runner.host / "runs.json"
    runs = json.loads(path.read_text())
    runs[0]["event"] = "pull_request"
    path.write_text(json.dumps(runs))
    assert runner.steps(action["runs"]["steps"]) != 0
    assert re.search(r"own copy[^\n]*\balpha\b[^\n]*no green run", runner.log), runner.log
    assert snapshot(runner.target) == before
    assert "OUTSIDE_COPIES_DIR" not in runner.env
    assert not runner.outputs


def test_installation_recovers_after_interrupted_download_and_is_idempotent(tmp_path):
    action = read_yaml(ACTION)
    runner = Runner(tmp_path)
    seed(runner, files("alpha"))
    runner.env["FAKE_CUT_DOWNLOAD"] = "1"
    assert runner.steps(action["runs"]["steps"]) != 0
    assert "own copy" in runner.log and "alpha" in runner.log
    assert not snapshot(runner.target)
    del runner.env["FAKE_CUT_DOWNLOAD"]
    assert runner.steps(action["runs"]["steps"]) == 0, runner.log
    assert (runner.target / "files/alpha").read_bytes() == b"alpha"
    before = snapshot(runner.target)
    time_before = runner.target.stat().st_mtime_ns
    assert runner.steps(action["runs"]["steps"]) == 0, runner.log
    assert snapshot(runner.target) == before
    assert runner.target.stat().st_mtime_ns == time_before


def test_refresh_is_main_only_pinned_and_least_privilege():
    workflow = read_yaml(WORKFLOW)
    starts = workflow["on"]
    assert {"schedule", "push"} <= starts.keys() <= {"schedule", "push", "workflow_dispatch"}
    assert starts["push"]["branches"] == ["main"]
    assert INVENTORY in starts["push"]["paths"]
    locks = tomllib.loads((ROOT / INVENTORY).read_text()).get("cargo_lock", [])
    assert all(
        any(fnmatchcase(lock["path"], pattern) for pattern in starts["push"]["paths"])
        for lock in locks
    )
    assert "workflow_dispatch" in starts
    assert workflow["concurrency"].get("cancel-in-progress", "false") == "false"
    assert workflow["concurrency"]["group"]
    assert len(starts["schedule"]) == 1
    minute, hour, day, month, weekday = starts["schedule"][0]["cron"].split()
    assert minute.isdecimal() and hour.isdecimal() and (day, month) == ("*", "*")
    assert 0 <= int(minute) < 60 and 0 <= int(hour) < 24
    assert re.fullmatch(r"[0-6]|MON|TUE|WED|THU|FRI|SAT|SUN", weekday)
    assert workflow.get("permissions", {}) == {"contents": "read", "actions": "read"}
    for job in workflow["jobs"].values():
        assert (
            job["if"].removeprefix("${{").removesuffix("}}").strip()
            == "github.ref == 'refs/heads/main'"
        )
        assert set(job.get("permissions", {}).items()) <= set(workflow["permissions"].items())
        assert job.get("continue-on-error", "false") == "false"
        for step in job["steps"]:
            assert step.get("continue-on-error", "false") == "false"
            if "uses" in step:
                assert re.fullmatch(r"[^@]+@[a-f0-9]{40}", step["uses"])
                assert not step["uses"].startswith("actions/cache")
    assert set(re.findall(r"secrets\.([\w-]+)", json.dumps(workflow))) <= {
        "GITHUB_TOKEN",
        "OUTSIDE_COPIES_PRIVATE_TOKEN",
    }


@pytest.mark.parametrize("mode", ["public", "private", "failed-fetch", "damaged-before-check"])
def test_refresh_checks_before_upload_and_keeps_previous_generation(tmp_path, mode):
    workflow = read_yaml(WORKFLOW)
    runner = Runner(tmp_path)
    entries = files("alpha", "bravo")
    if mode == "private":
        entries.append(("editor", "file", PRIVATE_BYTES, sha(PRIVATE_BYTES), False))
    seed(runner, entries)
    before = snapshot(runner.host / "artifact")
    for name, _, data, _, _ in entries:
        if mode != "failed-fetch" or name != "bravo":
            (runner.host / name).write_bytes(data)
    if mode == "failed-fetch":
        runner.env["FAKE_OBSERVE_PREVIOUS"] = "bravo"
    if mode == "damaged-before-check":
        runner.env["FAKE_CUT_BEFORE_CHECK"] = "bravo"
    (job,) = (
        job
        for job in workflow["jobs"].values()
        if any(step.get("uses", "").startswith("actions/upload-artifact@") for step in job["steps"])
    )
    status = runner.steps(job["steps"])
    assert bool(status) == (mode in {"failed-fetch", "damaged-before-check"}), runner.log
    requested = (runner.host / "requests").read_text().splitlines()
    assert {"alpha", "bravo"} <= set(requested)
    if mode == "failed-fetch":
        assert (runner.host / "reader-observed").read_text() == "bravo"
    if mode == "damaged-before-check":
        assert (runner.host / "check-damaged").read_text() == "bravo"
    assert snapshot(runner.host / "artifact") == before
    public = runner.host / "uploaded"
    if mode in {"failed-fetch", "damaged-before-check"}:
        assert not public.exists()
        assert re.search(r"own copy[^\n]*\bbravo\b", runner.log), runner.log
    else:
        assert {p.name for p in (public / "copies").glob("*.copy")} == {
            "alpha.copy",
            "bravo.copy",
        }
        assert json.loads((public / "licences.json").read_text()) == dict.fromkeys(
            ("alpha", "bravo"), "test-licence"
        )
        assert (public / "inventory-sha256").read_text().strip() == (
            runner.host / "artifact/inventory-sha256"
        ).read_text()
        assert PRIVATE_BYTES.decode() not in runner.log
        assert "editor" not in runner.log
        assert "fixture-private-token" not in runner.log
        if mode == "private":
            with tarfile.open(runner.host / "private-upload") as archive:
                private_members = [
                    member
                    for member in archive.getmembers()
                    if member.name.endswith("/editor.copy")
                ]
                (member,) = private_members
                assert PRIVATE_BYTES in archive.extractfile(member).read()
            assert "editor" not in json.loads((public / "licences.json").read_text())
        public_files = snapshot(public)
        assert public_files.keys() <= {
            Path(name)
            for name in (
                "copies/alpha.copy",
                "copies/bravo.copy",
                "copies/.public",
                "inventory-sha256",
                "licences.json",
                "wheel-filenames.json",
            )
        }
        assert all(
            PRIVATE_BYTES not in item[0] and b"fixture-private-token" not in item[0]
            for item in public_files.values()
        )


def test_refresh_refuses_when_private_upload_fails(tmp_path):
    workflow = read_yaml(WORKFLOW)
    runner = Runner(tmp_path)
    entries = [
        *files("alpha", "bravo"),
        ("editor", "file", PRIVATE_BYTES, sha(PRIVATE_BYTES), False),
    ]
    seed(runner, entries)
    before = snapshot(runner.host / "artifact")
    for name, _, data, _, _ in entries:
        (runner.host / name).write_bytes(data)
    runner.env["FAKE_FAIL_PRIVATE_UPLOAD"] = "1"
    (job,) = (
        job
        for job in workflow["jobs"].values()
        if any(step.get("uses", "").startswith("actions/upload-artifact@") for step in job["steps"])
    )
    assert runner.steps(job["steps"]) != 0
    assert (runner.host / "private-upload.part").is_file()
    assert not (runner.host / "uploaded").exists()
    assert snapshot(runner.host / "artifact") == before
    assert re.search(r"own copy[^\n]*\beditor\b", runner.log), runner.log
    assert PRIVATE_BYTES.decode() not in runner.log
    assert "fixture-private-token" not in runner.log


REFUSED_PRIVATE_STORES = [
    _refused("public-store", _json_reply(private=False, full_name="example/vault")),
    _refused(
        "internal-store",
        _json_reply(private=True, visibility="internal", full_name="example/vault"),
    ),
    _refused("missing-answer", b"", status=1),
    _refused("empty-answer", b""),
    _refused("unreadable-answer", b"\xff\xfe\xfd"),
    _refused("not-json", f"<html>{API_BODY_MARKER}</html>".encode()),
    _refused("json-list", json.dumps([{"private": True, "full_name": "example/vault"}]).encode()),
    _refused(
        "duplicate-key",
        (
            '{"private":false,"private":true,"full_name":"example/vault",'
            f'"description":"{API_BODY_MARKER}"}}'
        ).encode(),
    ),
    _refused("without-private", _json_reply(full_name="example/vault")),
    _refused("without-full-name", _json_reply(private=True)),
    _refused("private-word-true", _json_reply(private="true", full_name="example/vault")),
    _refused("private-number-one", _json_reply(private=1, full_name="example/vault")),
    _refused("variable-with-host-this-repo", repo="github.com/example/product", no_fetch=True),
    _refused(
        "variable-with-host-other-repo",
        repo="https://github.com/example/vault",
        no_fetch=True,
    ),
    _refused("variable-dot-git-this-repo", repo="example/product.git", no_fetch=True),
    _refused(
        "variable-non-plain-public-only",
        repo="github.com/example/vault",
        no_fetch=True,
        private=False,
    ),
    _refused(
        "answer-this-repo-older-name",
        _json_reply(private=True, full_name="example/product"),
        repo="example/old-product",
    ),
    _refused(
        "answer-this-repo-other-case",
        _json_reply(private=True, full_name="Example/Product"),
        repo="example/old-product",
    ),
    _refused(
        "answer-this-repo-with-host",
        _json_reply(private=True, full_name="github.com/example/product"),
        repo="example/old-product",
    ),
    _refused(
        "answer-other-repo-with-host",
        _json_reply(private=True, full_name="github.com/example/vault"),
        repo="example/old-vault",
    ),
]


@pytest.mark.parametrize(
    "case", REFUSED_PRIVATE_STORES, ids=[item[0] for item in REFUSED_PRIVATE_STORES]
)
def test_refresh_refuses_unverified_or_non_private_store(tmp_path, case):
    _, repository, status, body, expects_no_fetch, has_private = case
    runner = Runner(tmp_path)
    entries = files("alpha")
    if has_private:
        entries.extend(
            [
                ("editor", "file", PRIVATE_BYTES, sha(PRIVATE_BYTES), False),
                ("codec", "file", SECOND_PRIVATE_BYTES, sha(SECOND_PRIVATE_BYTES), False),
            ]
        )
    seed(runner, entries)
    configure_private_store(runner, repository=repository, body=body, status=status)
    before = snapshot(runner.host / "artifact")
    for name, _, data, _, _ in entries:
        (runner.host / name).write_bytes(data)
    assert runner.steps(refresh_job_steps()) != 0
    assert not (runner.host / "private-upload").exists()
    assert not (runner.host / "private-upload-repo").exists()
    assert not (runner.host / "uploaded").exists()
    assert snapshot(runner.host / "artifact") == before
    assert not list(runner.path.glob("outside-copies-private-*"))
    if has_private:
        assert re.search(r"own copy[^\n]*\beditor\b", runner.log), runner.log
        assert re.search(r"own copy[^\n]*\bcodec\b", runner.log), runner.log
    else:
        assert re.search(r"own copy[^\n]*\balpha\b", runner.log), runner.log
    if expects_no_fetch:
        assert not (runner.host / "requests").exists()
        assert not (runner.host / "gh-calls").exists()
    for secret in (
        "fixture-private-token",
        API_BODY_MARKER,
        API_ERROR_MARKER,
        PRIVATE_BYTES.decode(),
        SECOND_PRIVATE_BYTES.decode(),
    ):
        assert secret not in runner.log


def test_refresh_uploads_private_copies_only_to_verified_private_full_name(tmp_path):
    runner = Runner(tmp_path)
    entries = [
        *files("alpha"),
        ("editor", "file", PRIVATE_BYTES, sha(PRIVATE_BYTES), False),
        ("codec", "file", SECOND_PRIVATE_BYTES, sha(SECOND_PRIVATE_BYTES), False),
    ]
    seed(runner, entries)
    configure_private_store(
        runner,
        repository="Example/Old-Vault",
        body=_json_reply(private=True, visibility="private", full_name="example/other-vault"),
    )
    for name, _, data, _, _ in entries:
        (runner.host / name).write_bytes(data)
    assert runner.steps(refresh_job_steps()) == 0, runner.log
    calls = [json.loads(line) for line in (runner.host / "gh-calls").read_text().splitlines()]
    assert calls[0] == ["api", "repos/Example/Old-Vault"]
    assert calls[1][:3] == ["release", "upload", "outside-copies"]
    assert len(calls) == 2
    assert (runner.host / "private-upload-repo").read_text() == "example/other-vault"
    with tarfile.open(runner.host / "private-upload") as archive:
        names = set(archive.getnames())
        assert {"copies/editor.copy", "copies/codec.copy"} <= names
        assert PRIVATE_BYTES in archive.extractfile("copies/editor.copy").read()
        assert SECOND_PRIVATE_BYTES in archive.extractfile("copies/codec.copy").read()
    public = snapshot(runner.host / "uploaded")
    assert Path("copies/alpha.copy") in public
    assert Path("copies/editor.copy") not in public
    assert Path("copies/codec.copy") not in public
    for secret in (
        "fixture-private-token",
        API_BODY_MARKER,
        API_ERROR_MARKER,
        "example/other-vault",
        "Example/Old-Vault",
        "editor",
        "codec",
        PRIVATE_BYTES.decode(),
        SECOND_PRIVATE_BYTES.decode(),
    ):
        assert secret not in runner.log
        assert all(secret.encode() not in item[0] for item in public.values())
