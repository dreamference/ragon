"""Release copy refresh and installation through their GitHub Actions entry points."""

from __future__ import annotations

import hashlib
import io
import json
import re
import shutil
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
SMALL_ASSET_LIMIT = 4096
SMALL_PART_LIMIT = (SMALL_ASSET_LIMIT * 7) // 8
GIANT_PRIVATE_BYTES = b"G" * 9500 + b"-restricted-giant-tail"
THIRD_PRIVATE_BYTES = b"C" * 3200 + b"-restricted-addon-tail"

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


def configure_private_store(
    runner, repository="example/vault", body=None, status=0, *, create_release=True
):
    if body is None:
        body = _json_reply(private=True, full_name=repository)
    target = repository
    try:
        parsed = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        parsed = None
    if isinstance(parsed, dict) and isinstance(parsed.get("full_name"), str):
        target = parsed["full_name"]
    (runner.host / "api-endpoint").write_text(f"repos/{repository}")
    (runner.host / "api-body").write_bytes(body)
    (runner.host / "api-stderr").write_bytes(f"{API_ERROR_MARKER}\n".encode())
    (runner.host / "api-status").write_text(str(status))
    (runner.host / "private-target").write_text(target)
    (runner.host / "api-repo-calls").unlink(missing_ok=True)
    (runner.host / "upload-count").unlink(missing_ok=True)
    release_dir = runner.host / "releases/outside-copies"
    if create_release:
        release_dir.mkdir(parents=True, exist_ok=True)
    else:
        shutil.rmtree(runner.host / "releases", ignore_errors=True)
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
    assert starts.keys() == {"push", "workflow_dispatch"}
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
    assert "schedule" not in starts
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
    assert calls[1] == ["api", "-i", "repos/example/other-vault/releases/tags/outside-copies"]
    writes = [index for index, call in enumerate(calls) if call[:1] == ["release"]]
    assert len(writes) == 2
    for index in writes:
        assert index > 0 and calls[index - 1] == ["api", "repos/Example/Old-Vault"]
        assert calls[index][:3] == ["release", "upload", "outside-copies"]
        assert calls[index][calls[index].index("--repo") + 1] == "example/other-vault"
    assert calls[writes[0]][3].endswith("outside-copies-102-part-0001.tar")
    assert calls[writes[1]][3].endswith("outside-copies-102-parts.json")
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


def _publish_green_refresh(runner, run_id):
    artifacts = runner.host / "artifacts" / str(run_id)
    shutil.rmtree(artifacts, ignore_errors=True)
    shutil.copytree(runner.host / "uploaded", artifacts)
    shutil.rmtree(runner.host / "uploaded")
    shutil.rmtree(runner.path / "outside-copies-public", ignore_errors=True)
    runs_path = runner.host / "runs.json"
    runs = json.loads(runs_path.read_text())
    runs.insert(
        0,
        {
            "databaseId": run_id,
            "headBranch": "main",
            "conclusion": "success",
            "status": "completed",
            "headSha": "c" * 40,
            "event": "workflow_dispatch",
        },
    )
    runs_path.write_text(json.dumps(runs))


def _set_small_limit(runner):
    runner.env["FAKE_RELEASE_ASSET_LIMIT"] = str(SMALL_ASSET_LIMIT)
    runner.env["OUTSIDE_COPIES_ASSET_LIMIT"] = str(SMALL_ASSET_LIMIT)


def _seed_multipart_private(runner):
    entries = [
        *files("alpha"),
        ("giant", "file", GIANT_PRIVATE_BYTES, sha(GIANT_PRIVATE_BYTES), False),
        ("addon", "file", THIRD_PRIVATE_BYTES, sha(THIRD_PRIVATE_BYTES), False),
    ]
    seed(runner, entries)
    for name, _, data, _, _ in entries:
        (runner.host / name).write_bytes(data)
    _set_small_limit(runner)
    return entries


def test_refresh_splits_private_copies_below_host_limit_and_action_installs_them(tmp_path):
    runner = Runner(tmp_path)
    _seed_multipart_private(runner)
    configure_private_store(
        runner,
        repository="Example/Old-Vault",
        body=_json_reply(private=True, visibility="private", full_name="example/other-vault"),
    )
    assert runner.steps(refresh_job_steps()) == 0, runner.log

    release_dir = runner.host / "releases/outside-copies"
    assets = {item.name: item for item in sorted(release_dir.iterdir()) if item.is_file()}
    assert "outside-copies-102-parts.json" in assets
    for path in assets.values():
        assert 0 < path.stat().st_size <= SMALL_PART_LIMIT < SMALL_ASSET_LIMIT

    manifest = json.loads(assets["outside-copies-102-parts.json"].read_text())
    expected_identity = (runner.host / "uploaded/inventory-sha256").read_text().strip()
    assert manifest["format"] == 1
    assert manifest["run"] == 102
    assert manifest["inventory_sha256"] == expected_identity
    assert len(manifest["parts"]) >= 4
    for index, part in enumerate(manifest["parts"], start=1):
        expected_name = f"outside-copies-102-part-{index:04d}.tar"
        assert part["name"] == expected_name
        part_bytes = assets[expected_name].read_bytes()
        assert part["size"] == len(part_bytes)
        assert part["sha256"] == sha(part_bytes)

    calls = [json.loads(line) for line in (runner.host / "gh-calls").read_text().splitlines()]
    uploads = [call[3] for call in calls if call[:3] == ["release", "upload", "outside-copies"]]
    assert uploads[-1].endswith("outside-copies-102-parts.json")

    observations = [
        json.loads(line) for line in (runner.host / "upload-disk.jsonl").read_text().splitlines()
    ]
    total_private = len(GIANT_PRIVATE_BYTES) + len(THIRD_PRIVATE_BYTES)
    assert len(observations) == len(manifest["parts"]) + 1
    for obs in observations[:-1]:
        assert obs["part_files"] == [obs["asset"]]
        assert obs["work_bytes"] < 2 * total_private
    assert observations[-1]["asset"] == "outside-copies-102-parts.json"
    assert observations[-1]["part_files"] == []

    _verify_multipart_action_install(runner)


def _verify_multipart_action_install(runner):
    _publish_green_refresh(runner, 102)
    runner.log = ""
    (runner.host / "gh-calls").unlink()
    action = read_yaml(ACTION)
    runner.inputs = {
        "names": "alpha giant addon",
        "destination": str(runner.target),
        "private-repository": "Example/Old-Vault",
        "private-token": "fixture-private-token",
    }
    assert runner.steps(action["runs"]["steps"]) == 0, runner.log
    assert (runner.target / "files/alpha").read_bytes() == b"alpha"
    assert (runner.target / "files/giant").read_bytes() == GIANT_PRIVATE_BYTES
    assert (runner.target / "files/addon").read_bytes() == THIRD_PRIVATE_BYTES

    action_calls = [
        json.loads(line) for line in (runner.host / "gh-calls").read_text().splitlines()
    ]
    api_index = action_calls.index(["api", "repos/Example/Old-Vault"])
    download_indices = [
        idx
        for idx, call in enumerate(action_calls)
        if call[:3] == ["release", "download", "outside-copies"]
    ]
    assert download_indices and api_index < download_indices[0]
    for idx in download_indices:
        call = action_calls[idx]
        assert call[call.index("--repo") + 1] == "example/other-vault"
    for secret in (
        "fixture-private-token",
        API_BODY_MARKER,
        API_ERROR_MARKER,
        "example/other-vault",
        "Example/Old-Vault",
        "restricted-giant-tail",
        "restricted-addon-tail",
    ):
        assert secret not in runner.log


def _double_archive_parts(release_dir, manifest):
    combined = b"".join((release_dir / p["name"]).read_bytes() for p in manifest["parts"])
    for part in manifest["parts"]:
        (release_dir / part["name"]).unlink()
    first = release_dir / "outside-copies-102-part-0001.tar"
    second = release_dir / "outside-copies-102-part-0002.tar"
    first.write_bytes(combined)
    second.write_bytes(combined)
    digest = sha(combined)
    manifest["parts"] = [
        {"name": first.name, "size": len(combined), "sha256": digest},
        {"name": second.name, "size": len(combined), "sha256": digest},
    ]


def _double_archive_member(release_dir, manifest):
    combined = b"".join((release_dir / p["name"]).read_bytes() for p in manifest["parts"])
    with tarfile.open(fileobj=io.BytesIO(combined), mode="r:") as original:
        items = [(m, original.extractfile(m).read()) for m in original.getmembers()]
    rebuilt = io.BytesIO()
    with tarfile.open(fileobj=rebuilt, mode="w") as dup_tar:
        for member, payload in [*items, items[0]]:
            info = tarfile.TarInfo(member.name)
            info.size = len(payload)
            dup_tar.addfile(info, io.BytesIO(payload))
    blob = rebuilt.getvalue()
    for part in manifest["parts"]:
        (release_dir / part["name"]).unlink()
    only = release_dir / "outside-copies-102-part-0001.tar"
    only.write_bytes(blob)
    manifest["parts"] = [{"name": only.name, "size": len(blob), "sha256": sha(blob)}]


def _corrupt_manifest_only(manifest_path, manifest, damage):
    if damage == "missing-list":
        manifest_path.unlink()
    elif damage == "damaged-list-json":
        manifest_path.write_text('{"format": 1, "run": 102')
    elif damage == "duplicate-key-list":
        raw = json.dumps(manifest)
        manifest_path.write_text('{"run": 101, ' + raw[1:])
    elif damage == "other-run-in-list":
        manifest["run"] = 101
        manifest_path.write_text(json.dumps(manifest))
    elif damage == "other-run-part-name":
        manifest["parts"][0]["name"] = "outside-copies-101-part-0001.tar"
        manifest_path.write_text(json.dumps(manifest))
    elif damage == "other-inventory-in-list":
        manifest["inventory_sha256"] = "0" * 64
        manifest_path.write_text(json.dumps(manifest))
    else:
        return False
    return True


def _corrupt_private_release(release_dir, damage):
    manifest_path = release_dir / "outside-copies-102-parts.json"
    manifest = json.loads(manifest_path.read_text())
    if _corrupt_manifest_only(manifest_path, manifest, damage):
        return
    second = release_dir / manifest["parts"][1]["name"]
    if damage == "missing-second-part":
        second.unlink()
    elif damage == "cut-part":
        second.write_bytes(second.read_bytes()[:-1])
    elif damage == "tampered-part-sum":
        raw_bytes = bytearray(second.read_bytes())
        raw_bytes[0] ^= 0xFF
        second.write_bytes(bytes(raw_bytes))
    elif damage == "doubled-part-in-list":
        manifest["parts"].append(dict(manifest["parts"][0]))
        manifest_path.write_text(json.dumps(manifest))
    elif damage == "doubled-part-archive":
        _double_archive_parts(release_dir, manifest)
        manifest_path.write_text(json.dumps(manifest))
    elif damage == "doubled-member-across-parts":
        _double_archive_member(release_dir, manifest)
        manifest_path.write_text(json.dumps(manifest))


@pytest.mark.parametrize(
    "damage",
    [
        "missing-list",
        "damaged-list-json",
        "duplicate-key-list",
        "other-run-in-list",
        "other-run-part-name",
        "other-inventory-in-list",
        "missing-second-part",
        "cut-part",
        "tampered-part-sum",
        "doubled-part-in-list",
        "doubled-part-archive",
        "doubled-member-across-parts",
    ],
)
def test_action_refuses_damaged_or_mismatched_private_parts(tmp_path, damage):
    runner = Runner(tmp_path)
    _seed_multipart_private(runner)
    assert runner.steps(refresh_job_steps()) == 0, runner.log
    _publish_green_refresh(runner, 102)

    action = read_yaml(ACTION)
    runner.inputs = {
        "names": "alpha",
        "destination": str(runner.target),
    }
    assert runner.steps(action["runs"]["steps"]) == 0, runner.log
    before = snapshot(runner.target)
    runner.env.pop("OUTSIDE_COPIES_DIR")
    runner.outputs.clear()
    runner.log = ""

    _corrupt_private_release(runner.host / "releases/outside-copies", damage)
    runner.inputs = {
        "names": "alpha giant",
        "destination": str(runner.target),
        "private-repository": "example/vault",
        "private-token": "fixture-private-token",
    }
    assert runner.steps(action["runs"]["steps"]) != 0
    assert re.search(r"own copy[^\n]*\bgiant\b", runner.log), runner.log
    assert snapshot(runner.target) == before
    assert "OUTSIDE_COPIES_DIR" not in runner.env
    assert not runner.outputs
    for secret in ("fixture-private-token", API_BODY_MARKER, API_ERROR_MARKER, "example/vault"):
        assert secret not in runner.log


def test_refresh_creates_missing_release_after_verifying_private_store(tmp_path):
    runner = Runner(tmp_path)
    entries = [
        *files("alpha"),
        ("editor", "file", PRIVATE_BYTES, sha(PRIVATE_BYTES), False),
    ]
    seed(runner, entries)
    configure_private_store(
        runner,
        repository="Example/Old-Vault",
        body=_json_reply(private=True, visibility="private", full_name="example/other-vault"),
        create_release=False,
    )
    for name, _, data, _, _ in entries:
        (runner.host / name).write_bytes(data)
    assert not (runner.host / "releases/outside-copies").exists()

    assert runner.steps(refresh_job_steps()) == 0, runner.log
    assert (runner.host / "releases/outside-copies/outside-copies-102-parts.json").is_file()
    calls = [json.loads(line) for line in (runner.host / "gh-calls").read_text().splitlines()]
    assert calls[0] == ["api", "repos/Example/Old-Vault"]
    assert calls[1] == ["api", "-i", "repos/example/other-vault/releases/tags/outside-copies"]
    create_indices = [
        idx for idx, call in enumerate(calls) if call[:3] == ["release", "create", "outside-copies"]
    ]
    assert len(create_indices) == 1
    create_idx = create_indices[0]
    assert calls[create_idx - 1] == ["api", "repos/Example/Old-Vault"]
    assert calls[create_idx][calls[create_idx].index("--repo") + 1] == "example/other-vault"


AMBIGUOUS_RELEASE_ANSWERS = [
    (
        "http-403",
        1,
        b'HTTP/2.0 403 Forbidden\r\n\r\n{"message":"Resource not accessible"}',
    ),
    (
        "http-500",
        1,
        b'HTTP/2.0 500 Internal Server Error\r\n\r\n{"message":"Internal Error"}',
    ),
    (
        "http-404-html",
        1,
        b"HTTP/2.0 404 Not Found\r\n\r\n<html>Not Found</html>",
    ),
    (
        "http-404-wrong-message",
        1,
        b'HTTP/2.0 404 Not Found\r\n\r\n{"message":"Moved Permanently"}',
    ),
    (
        "http-404-duplicate-key",
        1,
        b'HTTP/2.0 404 Not Found\r\n\r\n{"message":"Denied","message":"Not Found"}',
    ),
    ("empty-error", 1, b""),
    ("non-utf8", 1, b"HTTP/2.0 404 Not Found\r\n\r\n\xff\xfe\xfd"),
    (
        "http-200-draft",
        0,
        b'HTTP/2.0 200 OK\r\n\r\n{"tag_name":"outside-copies","draft":true,"assets":[]}',
    ),
    (
        "http-200-missing-assets",
        0,
        b'HTTP/2.0 200 OK\r\n\r\n{"tag_name":"outside-copies","draft":false}',
    ),
]


@pytest.mark.parametrize(
    "case", AMBIGUOUS_RELEASE_ANSWERS, ids=[item[0] for item in AMBIGUOUS_RELEASE_ANSWERS]
)
def test_refresh_refuses_ambiguous_release_answer_without_creating(tmp_path, case):
    _, status_code, raw_answer = case
    runner = Runner(tmp_path)
    entries = [
        *files("alpha"),
        ("editor", "file", PRIVATE_BYTES, sha(PRIVATE_BYTES), False),
    ]
    seed(runner, entries)
    configure_private_store(runner, create_release=False)
    (runner.host / "release-api-raw").write_bytes(raw_answer)
    (runner.host / "release-api-status").write_text(str(status_code))
    for name, _, data, _, _ in entries:
        (runner.host / name).write_bytes(data)

    assert runner.steps(refresh_job_steps()) != 0
    assert not (runner.host / "releases/outside-copies").exists()
    assert not (runner.host / "uploaded").exists()
    calls = [json.loads(line) for line in (runner.host / "gh-calls").read_text().splitlines()]
    assert not any(call[:2] == ["release", "create"] for call in calls)
    assert not any(call[:2] == ["release", "upload"] for call in calls)
    assert re.search(r"own copy[^\n]*\beditor\b", runner.log), runner.log
    for secret in ("fixture-private-token", API_BODY_MARKER, API_ERROR_MARKER, "example/vault"):
        assert secret not in runner.log


def test_interrupted_upload_keeps_last_good_run_usable_and_retry_prunes_safely(tmp_path):
    runner = Runner(tmp_path)
    _seed_multipart_private(runner)
    release_dir = runner.host / "releases/outside-copies"
    (release_dir / "manual-notes.txt").write_text("keep")
    (release_dir / "outside-copies-legacy.tar").write_text("keep-legacy")
    (release_dir / "outside-copies-99-part-0001.tar").write_text("orphan-part")

    for completed_run in (101, 102):
        runner.env["GITHUB_RUN_ID"] = str(completed_run)
        (runner.host / "upload-count").unlink(missing_ok=True)
        assert runner.steps(refresh_job_steps()) == 0, runner.log
        _publish_green_refresh(runner, completed_run)

    present_after_two = {item.name for item in release_dir.iterdir()}
    assert "outside-copies-101-parts.json" in present_after_two
    assert "outside-copies-102-parts.json" in present_after_two
    assert "outside-copies-99-part-0001.tar" not in present_after_two
    assert {"manual-notes.txt", "outside-copies-legacy.tar"} <= present_after_two

    runner.env["GITHUB_RUN_ID"] = "103"
    runner.env["FAKE_STOP_UPLOAD_AFTER"] = "1"
    (runner.host / "upload-count").unlink(missing_ok=True)
    assert runner.steps(refresh_job_steps()) != 0
    assert (release_dir / "outside-copies-103-part-0001.tar").is_file()
    assert not (release_dir / "outside-copies-103-parts.json").exists()
    assert "outside-copies-101-parts.json" in {item.name for item in release_dir.iterdir()}

    action = read_yaml(ACTION)
    runner.inputs = {
        "names": "alpha giant addon",
        "destination": str(runner.target),
        "private-repository": "example/vault",
        "private-token": "fixture-private-token",
    }
    assert runner.steps(action["runs"]["steps"]) == 0, runner.log
    assert (runner.target / "files/giant").read_bytes() == GIANT_PRIVATE_BYTES

    del runner.env["FAKE_STOP_UPLOAD_AFTER"]
    (runner.host / "upload-count").unlink(missing_ok=True)
    assert runner.steps(refresh_job_steps()) == 0, runner.log
    present_after_retry = {item.name for item in release_dir.iterdir()}
    assert "outside-copies-103-parts.json" in present_after_retry
    assert "outside-copies-102-parts.json" in present_after_retry
    assert not any(name.startswith("outside-copies-101-") for name in present_after_retry)
    assert {"manual-notes.txt", "outside-copies-legacy.tar"} <= present_after_retry

    shutil.rmtree(runner.host / "uploaded")
    shutil.rmtree(runner.path / "outside-copies-public", ignore_errors=True)
    runner.env["GITHUB_RUN_ID"] = "104"
    (runner.host / "upload-count").unlink(missing_ok=True)
    assert runner.steps(refresh_job_steps()) == 0, runner.log
    present_protecting_green = {item.name for item in release_dir.iterdir()}
    assert "outside-copies-104-parts.json" in present_protecting_green
    assert "outside-copies-103-parts.json" in present_protecting_green
    assert "outside-copies-102-parts.json" in present_protecting_green
    assert {"manual-notes.txt", "outside-copies-legacy.tar"} <= present_protecting_green


def test_refresh_checks_store_privacy_before_every_write(tmp_path):
    runner = Runner(tmp_path)
    _seed_multipart_private(runner)
    (runner.host / "api-flip-after").write_text("2")
    (runner.host / "api-flip-body").write_bytes(
        _json_reply(private=False, full_name="example/vault")
    )
    (runner.host / "api-flip-status").write_text("0")

    assert runner.steps(refresh_job_steps()) != 0
    release_dir = runner.host / "releases/outside-copies"
    present = {item.name for item in release_dir.iterdir()}
    assert "outside-copies-102-part-0001.tar" in present
    assert "outside-copies-102-part-0002.tar" not in present
    assert "outside-copies-102-parts.json" not in present
    assert not (runner.host / "uploaded").exists()
    assert re.search(r"own copy[^\n]*\bgiant\b", runner.log), runner.log


ACTION_REFUSED_STORES = [
    ("host-this-repo", "github.com/example/product", 0, None, True, True),
    ("url-other-repo", "https://github.com/example/vault", 0, None, True, True),
    ("dot-git", "example/vault.git", 0, None, True, True),
    ("non-plain-public-only", "github.com/example/vault", 0, None, True, False),
    ("this-repo-case", "Example/Product", 0, None, True, True),
    (
        "public-store",
        "example/vault",
        0,
        _json_reply(private=False, full_name="example/vault"),
        False,
        True,
    ),
    (
        "internal-store",
        "example/vault",
        0,
        _json_reply(private=True, visibility="internal", full_name="example/vault"),
        False,
        True,
    ),
    ("missing-answer", "example/vault", 1, b"", False, True),
    (
        "duplicate-key",
        "example/vault",
        0,
        (
            '{"private":false,"private":true,"full_name":"example/vault",'
            f'"description":"{API_BODY_MARKER}"}}'
        ).encode(),
        False,
        True,
    ),
    (
        "redirected-this-repo",
        "example/old-product",
        0,
        _json_reply(private=True, full_name="Example/Product"),
        False,
        True,
    ),
    ("failed-download-silent", "example/vault", 0, None, False, True),
]


@pytest.mark.parametrize(
    "case", ACTION_REFUSED_STORES, ids=[item[0] for item in ACTION_REFUSED_STORES]
)
def test_action_verifies_plain_and_private_store_before_reading(tmp_path, case):
    case_id, private_repo, status, body, expects_no_gh, wants_private = case
    runner = Runner(tmp_path)
    entries = [*files("alpha"), ("editor", "file", PRIVATE_BYTES, sha(PRIVATE_BYTES), False)]
    seed(runner, entries)
    configure_private_store(runner, repository=private_repo, body=body, status=status)
    if case_id == "failed-download-silent":
        runner.env["FAKE_FAIL_PRIVATE_DOWNLOAD"] = "1"

    action = read_yaml(ACTION)
    runner.inputs = {
        "names": "alpha editor" if wants_private else "alpha",
        "destination": str(runner.target),
        "private-repository": private_repo,
        "private-token": "fixture-private-token",
    }
    assert runner.steps(action["runs"]["steps"]) != 0
    expected_name = "editor" if wants_private else "alpha"
    assert re.search(rf"own copy[^\n]*\b{expected_name}\b", runner.log), runner.log
    assert not snapshot(runner.target)
    assert "OUTSIDE_COPIES_DIR" not in runner.env
    if expects_no_gh:
        assert not (runner.host / "gh-calls").exists()
    elif case_id != "failed-download-silent":
        calls = [json.loads(line) for line in (runner.host / "gh-calls").read_text().splitlines()]
        assert not any(call[:2] == ["release", "download"] for call in calls)
    for secret in (
        "fixture-private-token",
        API_BODY_MARKER,
        API_ERROR_MARKER,
        "example/vault",
        "example/old-product",
    ):
        assert secret not in runner.log
