"""Exercise the future release-draft command against an offline host."""

import json
import re
import subprocess
import sys
import threading
from collections import Counter
from pathlib import Path

import pytest
from fixtures.rights_draft.host import (
    ACTOR,
    CREDENTIAL,
    HEAD,
    LOOPBACK,
    OTHER,
    PRIVATE,
    REPO,
    STATES,
    WORKFLOWS,
    Host,
)

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "rights_draft.py"
CANDIDATE = "candidate-example"
VERSION = "v1.2.3"
ASSET = {"name": "bundle.zip", "digest": "sha256:" + "c" * 64}


@pytest.fixture
def lab(tmp_path):
    host = Host(tmp_path / "host.json")
    with host.server() as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        thread.start()
        try:
            yield Lab(tmp_path, host, server.server_port)
        finally:
            host.resume.set()
            server.shutdown()
            thread.join()


class Lab:
    def __init__(self, root, host, port):
        self.root, self.host = root, host
        self.env = {
            "PATH": str(root),
            "HOME": str(root),
            "LC_ALL": "C",
            "GITHUB_TOKEN": CREDENTIAL,
            "FIXTURE_PORT": str(port),
        }
        self.candidate = root / "candidate.json"
        self.evidence = root / "prelude.json"
        self.configure()

    def configure(self, **overrides):
        candidate = {
            "candidate_tag": CANDIDATE,
            "version_tag": VERSION,
            "target": HEAD,
            "assets": {ASSET["name"]: ASSET["digest"]},
        }
        self.candidate.write_text(json.dumps(candidate | overrides))

    def command(self, name, *args, ref="line-one"):
        assert SCRIPT.is_file(), "draft command is missing at the tests-first base"
        return subprocess.Popen(
            [sys.executable, "-c", LOOPBACK, str(SCRIPT), name, "--repo", REPO, *args],
            cwd=self.root,
            env=self.env | {"GITHUB_REF": f"refs/heads/{ref}"},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

    @staticmethod
    def result(process, code):
        try:
            stdout, stderr = process.communicate(timeout=10)
        finally:
            if process.returncode is None:
                process.kill()
                process.communicate()
        # Booleans avoid echoing the private strings in an assertion failure.
        assert not any(value in stdout + stderr for value in (PRIVATE, CREDENTIAL))
        assert not stderr, "expected structured output only"
        assert process.returncode == code
        return json.loads(stdout)

    def start_try(self, run, attempt=1, ref="line-one", target=HEAD):
        args = {
            "state-dir": self.root / "state",
            "run-id": run,
            "attempt": attempt,
            "creator": ACTOR,
            "target": target,
        }
        flags = [f"--{name}={value}" for name, value in args.items()]
        return self.command("try", *flags, ref=ref)

    def probe(self, run=10, *, code=0, **kwargs):
        result = self.result(self.start_try(run, **kwargs), code)
        if code == 0:
            assert result == {"outcome": "green", "cause": "verified"}
        return result

    def choose(self, command="prelude", *, code=0):
        result = self.result(
            self.command(
                command, "--candidate", str(self.candidate), "--evidence", str(self.evidence)
            ),
            code,
        )
        assert not self.writes()
        assert not any("/actions/" in route for _, route, _, _ in self.host.load()["calls"])
        if code == 0:
            assert result["outcome"] == "green"
            assert result.keys() <= {"outcome", "way", "latest"}
            assert self.evidence.is_file()
            assert not any(value in self.evidence.read_text() for value in (PRIVATE, CREDENTIAL))
        return result

    def writes(self):
        return [call[:2] for call in self.host.load()["calls"] if call[0] != "GET"]

    def interrupted(self):
        self.host.update(fault="drop-create")
        self.probe(code=2)
        state = self.host.load()
        assert self.writes() == [["POST", "/releases"]]
        assert len(state["releases"]) == 1
        self.host.update(fault="", completed=[10])
        return state["releases"][0]


def release(item_id=20, *, tag=CANDIDATE, target=HEAD, draft=True, assets=None):
    return {
        "id": item_id,
        "tag_name": tag,
        "target_commitish": target,
        "draft": draft,
        "assets": [ASSET.copy()] if assets is None else assets,
        "author": {"login": ACTOR},
        "body": "",
    }


def test_private_try_uses_existing_commit_and_only_its_draft(lab):
    real = release()
    lab.host.update(releases=[real], tags={VERSION: HEAD})
    lab.probe()
    state = lab.host.load()
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]
    assert state["releases"] == [real]
    assert state["tags"] == {VERSION: HEAD}
    assert not state["effects"]
    deletion = next(i for i, call in enumerate(state["calls"]) if call[0] == "DELETE")
    assert any(
        method == "GET" and route in {"/releases", "/releases/1"}
        for method, route, _, _ in state["calls"][deletion + 1 :]
    )
    post = next(body for method, _, _, body in state["calls"] if method == "POST")
    assert post["draft"] is True
    assert post["tag_name"] == "rights-try-10-1"
    assert post["target_commitish"] == HEAD
    marker = json.loads(post["body"])
    assert marker["run_id"] == 10 and marker["attempt"] == 1
    assert re.fullmatch(r"[a-f0-9]{32,64}", marker["nonce"])
    assert any(call[:2] == ["GET", f"/commits/{HEAD}"] for call in state["calls"])
    prior_questions = Counter()
    for method, path, query, _ in state["calls"]:
        if method == "GET" and "/actions/workflows/" in path:
            prior_questions[(path.split("/")[-2], query["status"][0])] += 1
        if method in {"POST", "DELETE"}:
            repeats = 2 if method == "POST" else 1
            assert all(prior_questions[(w, s)] >= repeats for w in WORKFLOWS for s in STATES)
            prior_questions.clear()


def test_unknown_commit_cannot_create_draft(lab):
    lab.probe(target=OTHER, code=2)
    assert not lab.writes()


def test_interrupted_create_is_reconciled_by_nonce(lab):
    owned = lab.interrupted()
    distractor = dict(owned, id=50, tag_name="rights-try-100-1")
    lab.host.update(releases=[distractor, owned])
    assert lab.probe(11, code=2)["cause"] == "recovered"
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]
    assert lab.host.load()["releases"] == [distractor]


@pytest.mark.parametrize(
    "case", ["other-creator", "no-nonce", "wrong-nonce", "live-run", "public", "ambiguous"]
)
def test_changed_recovery_target_is_never_deleted(lab, case):
    owned = lab.interrupted()
    if case == "other-creator":
        owned["author"] = {"login": "another-bot"}
    if case == "no-nonce":
        owned["body"] = ""
    if case == "wrong-nonce":
        marker = json.loads(owned["body"])
        chosen = "0" * 32 if marker["nonce"] != "0" * 32 else "1" * 32
        owned["body"] = json.dumps(marker | {"nonce": chosen})
    releases = [owned, dict(owned, id=50)] if case == "ambiguous" else [owned]
    lab.host.update(
        releases=releases,
        completed=[] if case == "live-run" else [10],
        switch=1 if case == "public" else None,
    )
    lab.probe(11, code=2)
    assert lab.writes() == [["POST", "/releases"]]
    if case == "public":
        owned["draft"] = False
    assert lab.host.load()["releases"] == releases


def test_interrupted_delete_confirms_absence_without_repeating_write(lab):
    lab.host.update(fault="drop-delete")
    lab.probe(code=2)
    assert lab.host.load()["releases"] == []
    call_count = len(lab.host.load()["calls"])
    lab.host.update(fault="", completed=[10])
    assert lab.probe(11, code=2)["cause"] == "absent"
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]
    assert any(
        method == "GET" and route in {"/releases", "/releases/1"}
        for method, route, _, _ in lab.host.load()["calls"][call_count:]
    )


def test_second_page_of_drafts_is_read_before_cleanup(lab):
    owned = lab.interrupted()
    unrelated = release()
    lab.host.update(releases=[unrelated, owned], page_size=1)
    assert lab.probe(11, code=2)["cause"] == "recovered"
    assert lab.host.load()["releases"] == [unrelated]
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]


def test_real_release_starting_between_writes_defers_cleanup(lab):
    lab.host.update(fault="busy-after-create")
    assert lab.probe(code=2)["cause"] == "deferred"
    assert lab.writes() == [["POST", "/releases"]]
    assert lab.host.load()["releases"][0]["draft"] is True
    lab.host.update(fault="", busy=False, completed=[10])
    assert lab.probe(11, code=2)["cause"] == "recovered"
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]


def test_two_tries_cannot_remove_each_others_draft(lab):
    lab.host.update(fault="pause-create")
    first = lab.start_try(10)
    try:
        assert lab.host.created.wait(6), "first try did not reach the host write"
        first_draft = lab.host.load()["releases"][0]
        lab.probe(20, ref="line-two")
        assert lab.host.load()["releases"] == [first_draft]
        assert lab.writes() == [
            ["POST", "/releases"],
            ["POST", "/releases"],
            ["DELETE", "/releases/2"],
        ]
    finally:
        lab.host.resume.set()
        lab.result(first, 0)
    state = lab.host.load()
    assert not state["releases"]
    assert lab.writes()[-1] == ["DELETE", "/releases/1"]
    bodies = [body for method, _, _, body in state["calls"] if method == "POST"]
    assert {body["tag_name"] for body in bodies} == {"rights-try-10-1", "rights-try-20-1"}
    assert json.loads(bodies[0]["body"])["nonce"] != json.loads(bodies[1]["body"])["nonce"]


def test_promote_draft(lab):
    lab.host.update(releases=[release()])
    assert lab.choose()["way"] == "promote-draft"
    assert lab.choose("recheck")["way"] == "promote-draft"


@pytest.mark.parametrize("latest, tags", [(True, {}), (False, {VERSION: HEAD})])
def test_create_direct(lab, latest, tags):
    lab.configure(direct=True, latest=latest)
    lab.host.update(tags=tags, releases=[release(tag="v1.2.2", draft=False)])
    for command in ("prelude", "recheck"):
        result = lab.choose(command)
        assert result["way"] == "create-direct"
        assert result["latest"] is latest


def test_resume_published(lab):
    lab.host.update(releases=[release(tag=VERSION, draft=False)], tags={VERSION: HEAD})
    assert lab.choose()["way"] == "resume-published"
    assert lab.choose("recheck")["way"] == "resume-published"


@pytest.mark.parametrize("way", ["promote", "resume"])
@pytest.mark.parametrize("mismatch", ["tag", "commit", "digest"])
def test_candidate_mismatch_stops(lab, way, mismatch):
    draft = way == "promote"
    tag = CANDIDATE if draft else VERSION
    item = release(tag=tag, draft=draft)
    if mismatch == "tag":
        item["tag_name"] += "-different"
    if mismatch == "commit":
        item["target_commitish"] = OTHER
    if mismatch == "digest":
        item["assets"][0]["digest"] = "sha256:" + "d" * 64
    lab.host.update(releases=[item], tags={} if draft else {VERSION: HEAD})
    lab.choose(code=1)
    assert not lab.evidence.exists()


def test_create_direct_refuses_other_commit_at_version_tag(lab):
    lab.configure(direct=True, latest=False)
    lab.host.update(tags={VERSION: OTHER})
    lab.choose(code=1)


def test_create_direct_requires_write_permission(lab):
    lab.configure(direct=True, latest=False)
    lab.host.update(push=False)
    lab.choose(code=1)


def test_default_does_not_infer_direct_start(lab):
    lab.choose(code=1)


def test_two_drafts(lab):
    lab.host.update(releases=[release(), release(21)], page_size=1)
    lab.choose(code=1)


def test_draft_beside_public_release(lab):
    lab.host.update(
        releases=[release(), release(21, tag=VERSION, draft=False)], tags={VERSION: HEAD}
    )
    lab.choose(code=1)


def test_no_answer_stops_without_a_write(lab):
    lab.configure(direct=True, latest=True)
    lab.host.update(fault="list-unavailable")
    lab.choose(code=2)
    assert not lab.evidence.exists()


def test_way_changed_between_prelude_and_write(lab):
    lab.configure(direct=True, latest=True)
    assert lab.choose()["way"] == "create-direct"
    lab.host.update(releases=[release()])
    assert lab.choose("recheck", code=1).get("way") is None


def test_same_way_with_changed_digest_stops_on_second_read(lab):
    draft = release()
    lab.host.update(releases=[draft])
    assert lab.choose()["way"] == "promote-draft"
    draft["assets"][0]["digest"] = "sha256:" + "d" * 64
    lab.host.update(releases=[draft])
    lab.choose("recheck", code=1)


def test_recheck_requires_prelude_evidence(lab):
    lab.host.update(releases=[release()])
    lab.choose("recheck", code=2)


def test_unreadable_draft_list_never_authorizes_creation(lab):
    lab.host.update(fault="list-unavailable")
    lab.probe(code=2)
    assert not lab.writes()
