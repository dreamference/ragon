"""Close the ways in which the draft command could reach a thing that is not its own."""

import json

import pytest
from fixtures.rights_draft import host as fixture
from fixtures.rights_draft.host import CREDENTIAL, HEAD, LOOPBACK, OTHER, PRIVATE, REPO
from test_rights_draft import (  # noqa: F401 - lab is a fixture
    ASSET,
    CANDIDATE,
    VERSION,
    lab,
    release,
)

ELSEWHERE = "elsewhere.example"
# Every host answers here and is written down, so a request to another one would succeed.
OPEN_ROUTE = LOOPBACK.replace(
    'if host != "api.github.com" or port not in (443, None):\n'
    '            raise OSError("external transport disabled")',
    'with open("hosts", "a") as seen:\n            seen.write(host + "\\n")',
)
STOP_BEFORE_POST = LOOPBACK.replace(
    "http.client.HTTPSConnection = Transport",
    """def request(conn, method, *args, **kwargs):
    if method == "POST":
        os._exit(73)
    return http.client.HTTPConnection.request(conn, method, *args, **kwargs)
Transport.request = request
http.client.HTTPSConnection = Transport""",
)
STOP_BEFORE_DELETE = STOP_BEFORE_POST.replace('method == "POST"', 'method == "DELETE"')
# The process dies when it is about to write this phase into a record.
STOP_BEFORE_PHASE = LOOPBACK.replace(
    "script = sys.argv.pop(1)",
    """import json
usual = os.replace
def replace(source, target):
    with open(source) as stream:
        if json.load(stream).get("phase") == "PHASE":
            os._exit(73)
    usual(source, target)
os.replace = replace
script = sys.argv.pop(1)""",
)
SETTING = "RIGHTS_DRAFT_SIDE_EFFECTS"
WITHOUT_SETTING = LOOPBACK.replace(f'os.environ.setdefault("{SETTING}", "none")\n', "")
BOOTSTRAPS = {
    LOOPBACK,
    OPEN_ROUTE,
    STOP_BEFORE_POST,
    STOP_BEFORE_DELETE,
    STOP_BEFORE_PHASE,
    WITHOUT_SETTING,
}
assert len(BOOTSTRAPS) == 6
JOB = {"GITHUB_RUN_ID": "10", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_SHA": HEAD}
ONCE = [["POST", "/releases"], ["DELETE", "/releases/1"]]


def use(monkeypatch, bootstrap):
    monkeypatch.setattr("test_rights_draft.LOOPBACK", bootstrap)


def answer(lab, monkeypatch, change):  # noqa: F811
    """Let a case change single answers of the stand-in; None keeps the usual one."""
    usual = lab.host.dispatch

    def dispatch(state, method, route, query, body):
        changed = change(state, method, route, query)
        return changed or usual(state, method, route, query, body)

    monkeypatch.setattr(lab.host, "dispatch", dispatch)


def record_file(lab, run=10):  # noqa: F811
    paths = (lab.root / "state").glob("*.json")
    (path,) = (path for path in paths if json.loads(path.read_text())["run_id"] == run)
    return path


def stopped(lab, monkeypatch, bootstrap, run=10, attempt=1):  # noqa: F811
    """Run a try that dies where the bootstrap says, then end its run at the host."""
    with monkeypatch.context() as patch:
        use(patch, bootstrap)
        process = lab.start_try(run, attempt)
        assert process.communicate(timeout=10) == ("", "")
        assert process.returncode == 73
    lab.host.update(completed=[run])


def post_body(lab):  # noqa: F811
    return next(body for method, _, _, body in lab.host.load()["calls"] if method == "POST")


@pytest.mark.parametrize("command", ["try", "prelude"])
@pytest.mark.parametrize(
    "link",
    [
        f"https://{ELSEWHERE}/repos/{REPO}/releases?per_page=100&page=2",
        "https://api.github.com/repos/example/other/releases?per_page=100&page=2",
        f"https://api.github.com/repos/{REPO}/releases?per_page=100&page=3",
    ],
    ids=["host", "repository", "page"],
)
def test_page_link_that_leads_elsewhere_stops(lab, monkeypatch, command, link):  # noqa: F811
    use(monkeypatch, OPEN_ROUTE)
    lab.configure(direct=True, latest=True)

    def change(_state, method, route, query):
        if method == "GET" and route == "/releases" and query["page"] == ["1"]:
            return 200, [], f'<{link}>; rel="next"', False
        return None

    answer(lab, monkeypatch, change)
    result = lab.probe(code=2) if command == "try" else lab.choose(code=2)
    assert result["cause"] == "unavailable"
    assert not lab.writes()
    assert set((lab.root / "hosts").read_text().split()) == {"api.github.com"}


@pytest.mark.parametrize("method, route", [("GET", "/releases"), ("POST", "/releases")])
def test_redirect_to_another_host_is_not_followed(lab, monkeypatch, method, route):  # noqa: F811
    use(monkeypatch, OPEN_ROUTE)
    target = f"https://{ELSEWHERE}/repos/{REPO}/releases"
    usual = fixture.Handler.send_response

    def send_response(handler, code, message=None):
        usual(handler, code, message)
        if code == 307:
            handler.send_header("Location", target)

    monkeypatch.setattr(fixture.Handler, "send_response", send_response)
    answer(
        lab,
        monkeypatch,
        lambda _s, m, r, _q: (
            (307, {"message": PRIVATE}, "", False) if (m, r) == (method, route) else None
        ),
    )
    lab.probe(code=2)
    assert lab.writes() == ([["POST", "/releases"]] if method == "POST" else [])
    assert set((lab.root / "hosts").read_text().split()) == {"api.github.com"}


def test_numbered_repository_link_of_the_host_is_read(lab, monkeypatch):  # noqa: F811
    """The real host writes its page links with the number of the repository."""
    lab.host.update(releases=[release(), release(21)])

    def change(state, method, route, query):
        if (method, route) != ("GET", "/releases"):
            return None
        page = int(query["page"][0])
        url = f"https://api.github.com/repositories/7/releases?per_page=100&page={page + 1}"
        link = f'<{url}>; rel="next"' if page == 1 else '<https://api.github.com/x>; rel="prev"'
        return 200, state["releases"][page - 1 : page], link, False

    answer(lab, monkeypatch, change)
    assert lab.choose(code=1)["cause"] == "ambiguous"


def test_stop_between_record_and_create_stays_open(lab, monkeypatch):  # noqa: F811
    """Nobody can tell from here whether the create left, so no later try makes one."""
    stopped(lab, monkeypatch, STOP_BEFORE_POST)
    assert json.loads(record_file(lab).read_text())["phase"] == "sending"
    lab.host.update(completed=[])
    assert lab.probe(11, code=2)["cause"] == "run-not-ended"
    lab.host.update(completed=[10])
    for run in (11, 12, 10):
        assert lab.probe(run, code=2)["cause"] == "unsettled"
    assert not lab.writes()


def test_stop_between_record_and_removal_removes_once(lab, monkeypatch):  # noqa: F811
    use(monkeypatch, STOP_BEFORE_DELETE)
    process = lab.start_try(10)
    assert process.communicate(timeout=10) == ("", "")
    assert process.returncode == 73
    text = record_file(lab).read_text()
    assert json.loads(text)["phase"] == "deleting"
    assert not any(value in text for value in (PRIVATE, CREDENTIAL))
    assert len(lab.host.load()["releases"]) == 1
    use(monkeypatch, LOOPBACK)
    lab.host.update(completed=[10])
    assert lab.probe(11, code=2)["cause"] == "recovered"
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]
    assert not lab.host.load()["releases"]


def test_tag_of_the_reserved_name_stops_before_the_create(lab):  # noqa: F811
    lab.host.update(tags={"rights-try-10-1": HEAD})
    assert lab.probe(code=2)["cause"] == "ambiguous"
    assert not lab.writes()


def test_hidden_drafts_do_not_count_as_gone(lab):  # noqa: F811
    lab.host.update(fault="busy-after-create")
    assert lab.probe(code=2)["cause"] == "deferred"
    before = record_file(lab).read_bytes()
    assert json.loads(before)["phase"] == "created"
    lab.host.update(fault="", busy=False, completed=[10], releases=[], push=False)
    assert lab.probe(11, code=2)["cause"] == "unavailable"
    assert record_file(lab).read_bytes() == before


@pytest.mark.parametrize("field", ["nonce", "draft_id", "phase"])
def test_repeated_key_in_the_record_removes_nothing(lab, field):  # noqa: F811
    draft = lab.interrupted()
    path = record_file(lab)
    record = json.loads(path.read_text())
    extra = json.dumps({field: record[field]})[1:-1]
    raw = path.read_text()[:-1] + ", " + extra + "}"
    path.write_text(raw)
    assert lab.probe(11, code=2)["cause"] == "record"
    assert lab.host.load()["releases"] == [draft]
    assert lab.writes() == [["POST", "/releases"]]
    assert path.read_text() == raw


@pytest.mark.parametrize("change", ["files", "renamed", "body-key-twice"])
def test_draft_that_somebody_used_stays(lab, change):  # noqa: F811
    draft = lab.interrupted()
    if change == "files":
        draft["assets"] = [ASSET]
    if change == "renamed":
        draft["tag_name"] = CANDIDATE
    if change == "body-key-twice":
        draft["body"] = draft["body"][:-1] + ', "attempt": 1}'
    lab.host.update(releases=[draft])
    assert lab.probe(11, code=2)["cause"] == "changed"
    assert lab.host.load()["releases"] == [draft]


def test_draft_changed_after_the_questions_stays(lab, monkeypatch):  # noqa: F811
    """Somebody publishes the draft while the command asks for running releases."""
    lab.interrupted()
    asked = []

    def change(state, _method, route, _query):
        asked.append(route)
        if sum("/actions/workflows/" in path for path in asked) == 21:
            state["releases"][0]["draft"] = False

    answer(lab, monkeypatch, change)
    assert lab.probe(11, code=2)["cause"] == "changed"
    assert lab.writes() == [["POST", "/releases"]]
    assert lab.host.load()["releases"]


def test_second_try_of_one_ref_stops_before_any_request(lab):  # noqa: F811
    lab.host.update(fault="pause-create")
    first = lab.start_try(10)
    try:
        assert lab.host.created.wait(6)
        calls = lab.host.load()["calls"]
        assert lab.probe(11, code=2)["cause"] == "busy"
        assert lab.host.load()["calls"] == calls
    finally:
        lab.host.resume.set()
        lab.result(first, 0)
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]


def test_plain_denial_is_red_and_is_not_asked_again(lab, monkeypatch):  # noqa: F811
    denied = {"message": "Resource not accessible by integration", "private": PRIVATE}
    answer(
        lab, monkeypatch, lambda _s, m, _r, _q: (403, denied, "", False) if m == "POST" else None
    )
    for _ in range(2):
        assert lab.probe(code=1) == {"outcome": "red", "cause": "denied"}
        assert lab.writes() == [["POST", "/releases"]]


def test_refused_removal_is_not_counted_later(lab, monkeypatch):  # noqa: F811
    with monkeypatch.context() as patch:
        answer(
            lab,
            patch,
            lambda _s, m, _r, _q: (403, {"message": PRIVATE}, "", False) if m == "DELETE" else None,
        )
        assert lab.probe(code=2)["cause"] == "unfinished"
    lab.host.update(releases=[], completed=[10])
    assert lab.probe(11, code=2)["cause"] == "absent"


@pytest.mark.parametrize("way", ["direct", "resume"])
def test_tag_that_points_to_a_tag_object_stops(lab, monkeypatch, way):  # noqa: F811
    if way == "direct":
        lab.configure(direct=True, latest=False)
    else:
        lab.host.update(releases=[release(tag=VERSION, draft=False)])
    target = {"object": {"type": "tag", "sha": HEAD}}
    answer(
        lab,
        monkeypatch,
        lambda _s, _m, r, _q: (200, target, "", False) if r.startswith("/git/ref/") else None,
    )
    assert lab.choose(code=2)["cause"] == "tag-object"
    assert not lab.evidence.exists()


@pytest.mark.parametrize("second", ["same", "other-digest", "extra"])
def test_second_page_of_files_is_compared(lab, monkeypatch, second):  # noqa: F811
    late = {"id": 2, "name": "late.zip", "digest": ASSET["digest"]}
    expected = {ASSET["name"]: ASSET["digest"]}
    if second != "extra":
        expected["late.zip"] = late["digest"]
    if second == "other-digest":
        late["digest"] = "sha256:" + "d" * 64
    lab.configure(assets=expected)
    lab.host.update(releases=[release()])

    def change(_state, _method, route, query):
        if not route.endswith("/assets"):
            return None
        url = f"https://api.github.com/repos/{REPO}{route}?per_page=100&page=2"
        if query["page"] == ["1"]:
            return 200, [dict(ASSET, id=1)], f'<{url}>; rel="next"', False
        return 200, [late], "", False

    answer(lab, monkeypatch, change)
    if second == "same":
        assert lab.choose()["way"] == "promote-draft"
    else:
        assert lab.choose(code=1)["cause"] == "digest-mismatch"


def test_evidence_names_the_candidate_file_by_its_digest(lab):  # noqa: F811
    lab.host.update(releases=[release()])
    lab.choose()
    lab.candidate.write_text(lab.candidate.read_text() + "\n")
    assert lab.choose("recheck", code=1)["cause"] == "way-changed"


@pytest.mark.parametrize("name", ["candidate", "evidence"])
def test_repeated_key_in_a_file_stops(lab, name):  # noqa: F811
    lab.host.update(releases=[release()])
    lab.choose()
    path = getattr(lab, name)
    key = "target" if name == "candidate" else "way"
    path.write_text(json.dumps({key: OTHER})[:-1] + ", " + path.read_text()[1:])
    lab.choose("recheck", code=2)


def test_prelude_leaves_a_foreign_file_alone(lab):  # noqa: F811
    lab.host.update(releases=[release()])
    for path in (lab.candidate, lab.root / "host.json"):
        before = path.read_bytes()
        lab.evidence = path
        command = lab.command(
            "prelude", "--candidate", str(lab.candidate), "--evidence", str(lab.evidence)
        )
        assert lab.result(command, 2)["cause"] == "evidence"
        assert path.read_bytes() == before


@pytest.mark.parametrize("case", ["repeated", "unknown", "missing", "repo"])
def test_bad_arguments_stop_without_a_request(lab, case):  # noqa: F811
    args = ["--candidate", str(lab.candidate), "--evidence", str(lab.evidence)]
    if case == "repeated":
        args += ["--evidence", CREDENTIAL]
    if case == "unknown":
        args += ["--" + PRIVATE]
    if case == "missing":
        args = args[:2]
    if case == "repo":
        args += ["--repo", "example/other"]
    result = lab.result(lab.command("prelude", *args), 2)
    assert result == {"outcome": "missing", "cause": "invalid-input"}
    assert not lab.host.load()["calls"]


def test_finished_try_answers_from_its_record(lab):  # noqa: F811
    lab.probe()
    calls = lab.host.load()["calls"]
    lab.probe()
    assert lab.host.load()["calls"] == calls
    assert lab.writes() == ONCE
    result = lab.probe(target=OTHER, code=2)
    assert result["cause"] == "record"
    assert lab.host.load()["calls"] == calls
    lab.probe(10, attempt=2)
    assert lab.writes() == [*ONCE, ["POST", "/releases"], ["DELETE", "/releases/2"]]


def test_second_answer_of_a_recovery_is_no_proof(lab):  # noqa: F811
    lab.interrupted()
    assert lab.probe(11, code=2)["cause"] == "recovered"
    calls = lab.host.load()["calls"]
    for run, cause in ((11, "cleanup"), (10, "recovered")):
        assert lab.probe(run, code=2) == {"outcome": "missing", "cause": cause}
    assert lab.host.load()["calls"] == calls
    lab.probe(12)
    assert lab.writes() == [*ONCE, ["POST", "/releases"], ["DELETE", "/releases/2"]]


@pytest.mark.parametrize("case", ["died", "refused", "still-listed"])
def test_cleanup_that_stopped_is_not_repeated(lab, monkeypatch, case):  # noqa: F811
    """The pass of run 11 sent its removal; called again it may neither remove nor create."""
    lab.interrupted()
    if case == "died":
        stopped(lab, monkeypatch, STOP_BEFORE_PHASE.replace("PHASE", "recovered"), 11)
    else:
        status = 403 if case == "refused" else 204
        with monkeypatch.context() as patch:
            answer(
                lab,
                patch,
                lambda _s, m, _r, _q: (status, None, "", False) if m == "DELETE" else None,
            )
            assert lab.probe(11, code=2)["cause"] == "unfinished"
    assert lab.writes() == ONCE
    lab.host.update(completed=[10, 11])
    calls = lab.host.load()["calls"]
    for _ in range(2):
        assert lab.probe(11, code=2)["cause"] == "cleanup"
    assert lab.host.load()["calls"] == calls
    assert lab.probe(12, code=2)["cause"] == ("absent" if case == "died" else "recovered")
    assert len(lab.writes()) == (2 if case == "died" else 3)
    assert not lab.host.load()["releases"]


def test_finished_try_is_not_tried_without_the_setting(lab):  # noqa: F811
    lab.probe()
    calls = lab.host.load()["calls"]
    lab.env[SETTING] = ""
    assert lab.probe(code=2)["cause"] == "not-tried"
    assert lab.host.load()["calls"] == calls


@pytest.mark.parametrize("settled", [False, True])
def test_create_that_arrives_late_is_still_known(lab, monkeypatch, settled):  # noqa: F811
    """The first list is empty because the host has not yet applied the create."""
    with monkeypatch.context() as patch:
        answer(lab, patch, lambda _s, m, _r, _q: (0, None, "", False) if m == "POST" else None)
        assert lab.probe(code=2)["cause"] == "unfinished"
    lab.host.update(completed=[10])
    assert lab.probe(11, code=2)["cause"] == "unsettled"
    if settled:
        args = ("--state-dir", str(lab.root / "state"), "--run-id", "10", "--attempt")
        assert lab.result(lab.command("settle", *args, "2"), 2)["cause"] == "record"
        assert lab.result(lab.command("settle", *args, "1"), 0) == {"outcome": "settled"}
        assert lab.result(lab.command("settle", *args, "1"), 2)["cause"] == "record"
        assert lab.probe(10, code=2)["cause"] == "settled"
        lab.probe(11)
        assert len(lab.writes()) == 3
        return
    late = dict(post_body(lab), id=1, author={"login": fixture.ACTOR}, assets=[])
    lab.host.update(releases=[late])
    assert lab.probe(11, code=2)["cause"] == "recovered"
    assert lab.writes() == ONCE
    assert not lab.host.load()["releases"]


@pytest.mark.parametrize(
    "phase, cause, after",
    [
        ("sending", "not-tried", []),
        ("created", "recovered", ONCE),
        ("deleting", "recovered", ONCE),
        ("verified", "absent", ONCE),
    ],
)
def test_stop_before_a_record_writes_once(lab, monkeypatch, phase, cause, after):  # noqa: F811
    stopped(lab, monkeypatch, STOP_BEFORE_PHASE.replace("PHASE", phase))
    assert lab.probe(11, code=2)["cause"] == cause
    assert lab.writes() == after
    assert not lab.host.load()["releases"]
    lab.probe(12)
    assert len(lab.writes()) == len(after) + 2


def test_removal_by_somebody_else_proves_nothing(lab, monkeypatch):  # noqa: F811
    stopped(lab, monkeypatch, STOP_BEFORE_DELETE)
    assert json.loads(record_file(lab).read_text())["phase"] == "deleting"
    lab.host.update(releases=[])
    assert lab.probe(11, code=2)["cause"] == "absent"
    assert lab.writes() == [["POST", "/releases"]]


@pytest.mark.parametrize("marker", [{"attempt": True}, {"run_id": 10.0}])
def test_marker_of_another_type_is_not_ours(lab, marker):  # noqa: F811
    draft = lab.interrupted()
    draft["body"] = json.dumps(json.loads(draft["body"]) | marker)
    lab.host.update(releases=[draft])
    assert lab.probe(11, code=2)["cause"] == "changed"
    assert lab.host.load()["releases"] == [draft]


@pytest.mark.parametrize("run_id", [10.0, "10"])
def test_run_of_another_type_has_not_ended(lab, monkeypatch, run_id):  # noqa: F811
    lab.interrupted()
    run = {"id": run_id, "status": "completed"}
    answer(
        lab,
        monkeypatch,
        lambda _s, _m, r, _q: (200, run, "", False) if r == "/actions/runs/10" else None,
    )
    assert lab.probe(11, code=2)["cause"] == "run-not-ended"
    assert lab.writes() == [["POST", "/releases"]]


@pytest.mark.parametrize("change", [{"version": 1}, {"attempt": True}, {"draft_id": 1.0}])
def test_record_of_another_type_or_version_stays(lab, change):  # noqa: F811
    lab.interrupted()
    path = record_file(lab)
    path.write_text(json.dumps(json.loads(path.read_text()) | change))
    before = path.read_bytes()
    assert lab.probe(11, code=2)["cause"] == "record"
    assert path.read_bytes() == before
    assert lab.writes() == [["POST", "/releases"]]


@pytest.mark.parametrize(
    "change",
    [
        {"version": True},
        {"latest": 0},
        {"version_tag_present": 0},
        {"run_id": 10.0},
        {"attempt": True},
    ],
    ids=str,
)
def test_evidence_of_another_type_stops(lab, change):  # noqa: F811
    lab.env.update(JOB)
    lab.configure(direct=True, latest=False)
    lab.choose()
    lab.evidence.write_text(json.dumps(json.loads(lab.evidence.read_text()) | change))
    assert lab.choose("recheck", code=2)["cause"] == "evidence"


@pytest.mark.parametrize(
    "change",
    [{"GITHUB_RUN_ID": "11"}, {"GITHUB_RUN_ATTEMPT": "2"}, {"GITHUB_SHA": OTHER}],
    ids=str,
)
def test_evidence_of_another_job_stops(lab, change):  # noqa: F811
    lab.env.update(JOB)
    lab.host.update(releases=[release()])
    lab.choose()
    receipt = json.loads(lab.evidence.read_text())
    assert (receipt["run_id"], receipt["attempt"], receipt["head"]) == (10, 1, HEAD)
    lab.choose("recheck")
    lab.env.update(change)
    assert lab.choose("recheck", code=1)["cause"] == "way-changed"


@pytest.mark.parametrize("case", ["one-missing", "malformed", "none-on-a-runner"])
def test_unclear_job_stops_without_a_request(lab, case):  # noqa: F811
    lab.env.update(JOB)
    if case == "one-missing":
        del lab.env["GITHUB_SHA"]
    if case == "malformed":
        lab.env["GITHUB_RUN_ATTEMPT"] = "01"
    if case == "none-on-a-runner":
        for name in JOB:
            del lab.env[name]
        lab.env["GITHUB_ACTIONS"] = "true"
    assert lab.choose(code=2)["cause"] == "invalid-input"
    assert not lab.host.load()["calls"]


@pytest.mark.parametrize("field", ["repository", "candidate", "run_id", "no-run"])
def test_prelude_keeps_a_receipt_of_somebody_else(lab, field):  # noqa: F811
    lab.env.update(JOB)
    lab.configure(direct=True, latest=False)
    lab.choose()
    values = {
        "repository": {"repository": "example/other"},
        "candidate": {"candidate": "sha256:" + "d" * 64},
        "run_id": {"run_id": 11},
        "no-run": {"run_id": None, "attempt": None, "head": None},
    }
    lab.evidence.write_text(json.dumps(json.loads(lab.evidence.read_text()) | values[field]))
    before = lab.evidence.read_bytes()
    assert lab.choose(code=2)["cause"] == "evidence"
    assert lab.evidence.read_bytes() == before


def test_prelude_replaces_its_own_receipt(lab):  # noqa: F811
    lab.env.update(JOB)
    lab.configure(direct=True, latest=False)
    lab.choose()
    lab.host.update(fault="list-unavailable")
    lab.choose(code=2)
    assert not lab.evidence.exists()
    lab.host.update(fault="")
    lab.choose()
    lab.choose()


def test_receipt_that_appears_meanwhile_is_kept(lab, monkeypatch):  # noqa: F811
    """Another program writes its receipt there after this one looked."""
    lab.host.update(releases=[release()])

    def change(_state, _method, route, _query):
        if route.endswith("/assets"):
            lab.evidence.write_text("another receipt")

    answer(lab, monkeypatch, change)
    assert lab.choose(code=2)["cause"] == "evidence"
    assert lab.evidence.read_text() == "another receipt"


@pytest.mark.parametrize("command", ["try", "prelude"])
@pytest.mark.parametrize("change", [{"tag_name": None}, {"tag_name": ""}, {"draft": 0}], ids=str)
def test_row_that_cannot_be_read_stops(lab, command, change):  # noqa: F811
    lab.configure(direct=True, latest=False)
    lab.host.update(releases=[release() | change])
    result = lab.probe(code=2) if command == "try" else lab.choose(code=2)
    assert result["cause"] == "unavailable"
    assert not lab.writes()
    assert not lab.evidence.exists()


def test_direct_start_needs_its_commit_at_the_host(lab):  # noqa: F811
    lab.configure(direct=True, latest=False, target=OTHER)
    assert lab.choose(code=2)["cause"] == "target"
    assert not lab.evidence.exists()


@pytest.mark.parametrize("value", [None, "", "None", "true"])
@pytest.mark.parametrize("leftover", [False, True])
def test_unknown_side_effects_are_not_tried(lab, monkeypatch, value, leftover):  # noqa: F811
    if leftover:
        lab.interrupted()
    calls = lab.host.load()["calls"]
    if value is None:
        use(monkeypatch, WITHOUT_SETTING)
    else:
        lab.env[SETTING] = value
    assert lab.probe(11, code=2) == {"outcome": "missing", "cause": "not-tried"}
    assert lab.host.load()["calls"] == calls


@pytest.mark.parametrize("case", ["changed", "ambiguous", "unsettled"])
def test_leftover_comes_with_directions(lab, case):  # noqa: F811
    draft = lab.interrupted()
    rows = {
        "changed": [dict(draft, name="kept")],
        "ambiguous": [draft, dict(draft, id=50)],
        "unsettled": [],
    }
    lab.host.update(releases=rows[case])
    result = lab.probe(11, code=2)
    assert result["cause"] == case
    words = ("draft_id", "nonce", "private", "settle", "Leave alone")
    assert all(word in result["look"] for word in words)
    assert json.loads(draft["body"])["nonce"] not in result["look"]


@pytest.mark.parametrize(
    "change",
    [
        {"id": 22},
        {"name": "kept"},
        {"target_commitish": OTHER},
        {"published_at": "2027-01-02T00:00:00Z"},
    ],
    ids=str,
)
def test_detail_that_differs_stops_the_removal(lab, monkeypatch, change):  # noqa: F811
    draft = lab.interrupted()
    answer(
        lab,
        monkeypatch,
        lambda _s, m, r, _q: (
            (200, draft | change, "", False) if (m, r) == ("GET", "/releases/1") else None
        ),
    )
    assert lab.probe(11, code=2)["cause"] == "changed"
    assert lab.writes() == [["POST", "/releases"]]
    assert lab.host.load()["releases"] == [draft]


def test_list_that_shows_an_id_twice_stops(lab):  # noqa: F811
    lab.configure(direct=True, latest=False)
    lab.host.update(releases=[release(tag="v1.2.1"), release(tag="v1.2.2")])
    assert lab.choose(code=2)["cause"] == "unavailable"


def reply(lab, attempt, run=31):  # noqa: F811
    """Call one attempt and hand back its exit and word, so the writes can be judged first."""
    process = lab.start_try(run, attempt)
    stdout, stderr = process.communicate(timeout=10)
    assert not stderr
    result = json.loads(stdout)
    return process.returncode, result["cause"], result.get("look", "")


def counted(lab):  # noqa: F811
    """Count what was sent: creates, removals."""
    methods = [method for method, _ in lab.writes()]
    assert set(methods) <= {"POST", "DELETE"}
    return methods.count("POST"), methods.count("DELETE")


def removal_fails(lab, monkeypatch, case, attempt):  # noqa: F811
    """Let the removal of this attempt end badly, and its run end after it."""
    if case == "died":
        stopped(lab, monkeypatch, STOP_BEFORE_DELETE, 31, attempt)
        return
    status = 503 if case == "refused" else 0
    with monkeypatch.context() as patch:
        if case == "cut-applied":
            lab.host.update(fault="drop-delete")
        else:
            answer(
                lab,
                patch,
                lambda _s, m, _r, _q: (status, None, "", False) if m == "DELETE" else None,
            )
        assert reply(lab, attempt)[:2] == (2, "unfinished")
    lab.host.update(fault="", completed=[31])


@pytest.mark.parametrize("case", ["refused", "cut", "cut-applied", "died"])
def test_sent_removal_is_never_sent_again_by_its_try(lab, monkeypatch, case):  # noqa: F811
    removal_fails(lab, monkeypatch, case, 3)
    sent = (1, 0 if case == "died" else 1)
    gone = case == "cut-applied"
    assert counted(lab) == sent
    for completed in ([31], []):
        lab.host.update(completed=completed)
        code, cause, look = reply(lab, 3)
        assert counted(lab) == sent
        # No answer, and no later reading, takes back that the removal was sent.
        phase = json.loads(record_file(lab, 31).read_text())["phase"]
        assert phase == ("absent" if gone else "deleting")
        assert (code, cause) == (2, "absent" if gone else "open")
        assert gone or all(word in look for word in ("sends nothing more", "later try", "person"))
    lab.host.update(completed=[31])
    if not gone:
        assert reply(lab, 4)[:2] == (2, "recovered")
        assert counted(lab) == (1, sent[1] + 1)
    before = counted(lab)
    assert reply(lab, 5)[:2] == (0, "verified")
    assert counted(lab) == (before[0] + 1, before[1] + 1)
    assert not lab.host.load()["releases"]


@pytest.mark.parametrize("fault", ["drop-create", "busy-after-create"])
def test_try_that_sent_its_create_only_reads_afterwards(lab, fault):  # noqa: F811
    """Neither the same attempt nor an earlier one of its run removes what stands there."""
    lab.host.update(fault=fault)
    assert reply(lab, 3)[0] == 2
    lab.host.update(fault="", busy=False, completed=[31])
    for attempt in (3, 2, 3):
        code, cause, _ = reply(lab, attempt)
        assert counted(lab) == (1, 0)
        assert (code, cause) == (2, "open")
    assert reply(lab, 4)[:2] == (2, "recovered")
    assert counted(lab) == (1, 1)
    assert reply(lab, 5)[:2] == (0, "verified")
    assert counted(lab) == (2, 2)


def test_attempt_that_only_cleans_is_not_verified(lab):  # noqa: F811
    foreign = release()
    lab.host.update(fault="drop-create", releases=[foreign])
    assert reply(lab, 3)[:2] == (2, "unfinished")
    lab.host.update(fault="", completed=[31])
    assert reply(lab, 4)[:2] == (2, "recovered")
    assert counted(lab) == (1, 1)
    calls = lab.host.load()["calls"]
    assert reply(lab, 4)[:2] == (2, "cleanup")
    assert lab.host.load()["calls"] == calls
    assert reply(lab, 5)[:2] == (0, "verified")
    assert counted(lab) == (2, 2)
    assert lab.host.load()["releases"] == [foreign]


@pytest.mark.parametrize("case", ["cut-applied", "by-hand", "died"])
def test_attempt_that_finds_the_draft_gone_is_not_verified(lab, monkeypatch, case):  # noqa: F811
    """A lost answer or another hand removed the draft; the pass that sees it is used up."""
    removal_fails(lab, monkeypatch, "cut" if case == "by-hand" else "cut-applied", 3)
    lab.host.update(releases=[])
    if case == "died":
        stopped(lab, monkeypatch, STOP_BEFORE_PHASE.replace("PHASE", "absent"), 31, 4)
    else:
        assert reply(lab, 4)[:2] == (2, "absent")
    calls = lab.host.load()["calls"]
    assert reply(lab, 4)[:2] == (2, "cleanup")
    assert lab.host.load()["calls"] == calls
    if case == "died":
        assert reply(lab, 5)[:2] == (2, "absent")
    assert counted(lab) == (1, 1)
    assert reply(lab, 6)[:2] == (0, "verified")
    assert counted(lab) == (2, 2)


@pytest.mark.parametrize("case", ["refused", "cut", "died"])
def test_each_later_attempt_removes_at_most_once(lab, monkeypatch, case):  # noqa: F811
    lab.host.update(fault="drop-create")
    assert reply(lab, 3)[:2] == (2, "unfinished")
    lab.host.update(fault="", completed=[31])
    removal_fails(lab, monkeypatch, case, 4)
    sent = (1, 0 if case == "died" else 1)
    for attempt, cause in ((4, "cleanup"), (3, "open"), (4, "cleanup")):
        result = reply(lab, attempt)
        assert counted(lab) == sent
        assert result[:2] == (2, cause)
    assert reply(lab, 5)[:2] == (2, "recovered")
    assert counted(lab) == (1, sent[1] + 1)
    assert reply(lab, 6)[:2] == (0, "verified")
    assert counted(lab) == (2, sent[1] + 2)
    assert not lab.host.load()["releases"]
