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
    return store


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
