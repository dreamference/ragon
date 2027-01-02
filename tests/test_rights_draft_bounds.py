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
assert len({LOOPBACK, OPEN_ROUTE, STOP_BEFORE_POST, STOP_BEFORE_DELETE}) == 4


def use(monkeypatch, bootstrap):
    monkeypatch.setattr("test_rights_draft.LOOPBACK", bootstrap)


def answer(lab, monkeypatch, change):  # noqa: F811
    """Let a case change single answers of the stand-in; None keeps the usual one."""
    usual = lab.host.dispatch

    def dispatch(state, method, route, query, body):
        changed = change(state, method, route, query)
        return changed or usual(state, method, route, query, body)

    monkeypatch.setattr(lab.host, "dispatch", dispatch)


def record_file(lab):  # noqa: F811
    (path,) = (lab.root / "state").glob("*.json")
    return path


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


def test_stop_between_record_and_create_claims_nothing(lab, monkeypatch):  # noqa: F811
    use(monkeypatch, STOP_BEFORE_POST)
    process = lab.start_try(10)
    assert process.communicate(timeout=10) == ("", "")
    assert process.returncode == 73
    assert json.loads(record_file(lab).read_text())["phase"] == "reserved"
    assert not lab.writes()
    use(monkeypatch, LOOPBACK)
    assert lab.probe(11, code=2)["cause"] == "run-not-ended"
    lab.host.update(completed=[10])
    assert lab.probe(11, code=2)["cause"] == "not-tried"
    assert not lab.writes()
    lab.probe(12)
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]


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
    lab.probe(11)
    assert lab.writes() == [["POST", "/releases"], ["DELETE", "/releases/1"]]
    assert not lab.host.load()["releases"]


def test_tag_of_the_reserved_name_stops_before_the_create(lab):  # noqa: F811
    lab.host.update(tags={"rights-try-10-1": HEAD})
    assert lab.probe(code=2)["cause"] == "ambiguous"
    assert not lab.writes()


def test_hidden_drafts_do_not_count_as_gone(lab):  # noqa: F811
    lab.interrupted()
    lab.host.update(releases=[], push=False)
    lab.probe(11, code=2)
    assert record_file(lab).is_file()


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


def test_plain_denial_is_red_and_leaves_no_record(lab, monkeypatch):  # noqa: F811
    denied = {"message": "Resource not accessible by integration", "private": PRIVATE}
    answer(
        lab, monkeypatch, lambda _s, m, _r, _q: (403, denied, "", False) if m == "POST" else None
    )
    assert lab.probe(code=1) == {"outcome": "red", "cause": "denied"}
    assert not list((lab.root / "state").glob("*.json"))


def test_refused_removal_is_not_counted_later(lab, monkeypatch):  # noqa: F811
    with monkeypatch.context() as patch:
        answer(
            lab,
            patch,
            lambda _s, m, _r, _q: (403, {"message": PRIVATE}, "", False) if m == "DELETE" else None,
        )
        assert lab.probe(code=2)["cause"] == "unfinished"
    lab.host.update(releases=[], completed=[10])
    assert lab.probe(11, code=2)["cause"] == "not-tried"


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
