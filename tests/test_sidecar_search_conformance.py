"""Web search conformance (NODE_SIDECARS SC11, C1): the same requests, the same answers.

The cases in `tests/data/sidecar_conformance/cases.json` (`sidecars.search`) are the requests the
node's clients send to port 8888: `ragon-search` (`ragon-web-rs/src/backend.rs`: q, format=json,
categories, language, time_range), the image service (categories=images) and the node probe,
plus SearXNG's refusals. Where the answer depends on the engines upstream, a case names the
properties that must hold (`sidecar_conformance.PROPERTIES`) instead of values.

They run against the stand-in node in `test_sidecar_conformance.py` and here against one live
search service, given by `RAGON_SIDECAR_SEARCH_URL` (a loopback base URL): the Linux node's
SearXNG (`http://127.0.0.1:8888`) or the native Windows service. From another machine, forward
the node's port first: `ssh -L 8888:127.0.0.1:8888 <node>`.
"""

import os

import pytest
import sidecar_conformance as sc

DATA = sc.load()
SEARCH = DATA["sidecars"]["search"]
URL = os.environ.get("RAGON_SIDECAR_SEARCH_URL", "")
LIVE_ONLY = pytest.mark.skipif(not URL, reason="RAGON_SIDECAR_SEARCH_URL not set")


@LIVE_ONLY
@pytest.mark.parametrize("case", SEARCH["cases"], ids=[c["name"] for c in SEARCH["cases"]])
def test_live_search_answers_every_recorded_case(case):
    endpoint = sc.SearchEndpoint(URL)
    try:
        status, body, got = sc.paced_request(
            sc.LIVE_PACER, endpoint.base("search"), case, endpoint.headers(case)
        )
    except sc.LiveStoppedError as why:
        pytest.skip(str(why))
    assert sc.case_errors(case, status, body, got) == []


def test_the_pacer_waits_ten_seconds_and_stops_after_a_refusal(monkeypatch):
    now = [0.0]
    waits = []
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    pacer = sc.SearchPacer(clock=lambda: now[0], sleep=waits.append)
    case = SEARCH["cases"][1]
    pacer.before(case)
    now[0] = 0.001
    pacer.before(case)
    assert waits == [pytest.approx(9.999)]
    pacer.after(case, {"unresponsive_engines": [["brave", "Suspended: too many requests"]]})
    with pytest.raises(sc.LiveStoppedError, match="brave"):
        pacer.before(case)


def test_the_pacer_ignores_what_is_not_a_search_and_calm_answers():
    pacer = sc.SearchPacer(sleep=lambda s: pytest.fail("waited"), live=False)
    other = {"method": "GET", "path": "/health"}
    pacer.before(other)
    pacer.before(other)
    case = SEARCH["cases"][1]
    pacer.after(case, {"unresponsive_engines": [["x", "timeout"]]})
    assert pacer.refused is None


def test_live_searches_are_refused_unless_the_box_allows_them(monkeypatch):
    monkeypatch.delenv("RAGON_SIDECAR_LIVE_SEARCH_OK", raising=False)
    with pytest.raises(sc.LiveStoppedError):
        sc.SearchPacer().before(SEARCH["cases"][1])


def test_the_cases_cover_every_request_the_clients_send():
    paths = [c["path"] for c in SEARCH["cases"]]
    for needle in ("categories=general", "language=pt", "time_range=week", "social+media"):
        assert any(needle in p for p in paths), needle
    assert any("categories=images" in p for p in paths)
    assert {c["status"] for c in SEARCH["cases"]} == {200, 400, 403}


def test_named_shapes_are_resolved_on_load():
    shapes = {c["name"]: c["shape"] for c in SEARCH["cases"] if "shape" in c}
    assert shapes["client general"] == SEARCH["shapes"]["web"]
    assert shapes["image service"] == SEARCH["shapes"]["images"]


def test_optional_lists_and_nullable_fields():
    shape = {"r": {"$list": {"u": "str", "d": "str?", "t?": "str"}}}
    assert sc.shape_errors({"r": []}, shape) == []
    assert sc.shape_errors({"r": [{"u": "a", "d": None, "t": 1}]}, shape) == [
        "$.r[0].t: expected str, got int"
    ]
    assert sc.shape_errors({"r": [{"d": None}]}, shape) == ["$.r[0].u: missing"]
    assert sc.shape_errors({"r": [{"u": "a", "d": None}, {"u": "b", "d": "2026"}]}, shape) == []
    assert sc.shape_errors({"r": [{"u": "a", "d": 3}]}, shape) == [
        "$.r[0].d: expected str, got int"
    ]
    assert sc.shape_errors({"r": {}}, shape) == ["$.r: expected a list, got dict"]


def _web(case_name):
    return next(c for c in SEARCH["cases"] if c["name"] == case_name)


def test_properties_catch_a_drifted_answer():
    case = _web("client general")
    good = {"query": "lisbon", "results": [{"url": "https://a", "engine": "x", "engines": ["x"]}]}
    assert sc.case_errors({**case, "shape": {}}, 200, good) == []
    assert sc.case_errors({**case, "shape": {}}, 200, {"query": "lisbon", "results": []}) == [
        "no results and no unresponsive engine named"
    ]
    drifted = {
        "query": "other",
        "results": [{"url": "ftp://a", "engine": "y", "engines": ["x"]}],
        "unresponsive_engines": [["brave"]],
    }
    assert sc.case_errors({**case, "shape": {}}, 500, drifted) == [
        "status 500, expected 200",
        "query 'other' is not 'lisbon'",
        "results[0].url is not http(s): 'ftp://a'",
        "results[0].engine 'y' is not among its engines",
        "unresponsive_engines[0] is not [engine, reason]: ['brave']",
    ]


def test_every_engine_failing_still_conforms_when_the_failures_are_named():
    # A hosted runner's address may be refused by every engine: the answer must then say so.
    case = _web("client general")
    body = {
        "query": "lisbon",
        "results": [],
        "answers": [],
        "corrections": [],
        "suggestions": [],
        "infoboxes": [],
        "unresponsive_engines": [["brave", "Suspended: too many requests"]],
    }
    assert sc.case_errors(case, 200, body) == []


def test_image_answers_need_one_http_image():
    case = next(c for c in SEARCH["cases"] if c["name"] == "image service")
    body = {
        "query": "lisbon",
        "unresponsive_engines": [],
        "results": [{"url": "u", "title": "t", "img_src": "//i.example/x"}],
    }
    assert sc.case_errors(case, 200, body) == ["no image result has an http(s) img_src"]
    body["results"].append({"url": "u", "title": "t", "img_src": "https://i.example/y"})
    assert sc.case_errors(case, 200, body) == []


def test_text_cases_compare_the_text():
    case = _web("health")
    assert sc.case_errors(case, 200, "OK\n") == []
    assert sc.case_errors(case, 200, "{}") == ["text '{}', expected 'OK'"]


@pytest.mark.parametrize(
    ("path", "status"),
    [
        ("/search?q=a&format=json&language=de-CH", 200),
        ("/search?q=a&format=json&categories=images", 200),
        ("/search?q=a&format=rss", 403),
        ("/search?q=a&format=xml", 200),
        ("/search?q=a&format=json&pageno=x", 400),
        ("/nothing", 404),
    ],
)
def test_the_stand_in_follows_searxngs_rules(path, status):
    assert sc.search_answer(path)[0] == status


def test_the_search_endpoint_serves_only_search():
    endpoint = sc.SearchEndpoint("http://127.0.0.1:8888/")
    assert endpoint.base("search") == "http://127.0.0.1:8888"
    assert endpoint.headers({"auth": "authorized"}) == {}
    with pytest.raises(ValueError, match="only the search"):
        endpoint.base("image")


def _refused_pacer(tmp_path, monkeypatch):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    state = tmp_path / "pacer.json"
    first = sc.SearchPacer(sleep=lambda s: None, state=state)
    first.before(SEARCH["cases"][1])
    first.after(SEARCH["cases"][1], {"unresponsive_engines": [["brave", "Too many requests"]]})
    return state


def test_one_refusal_stops_every_runner_sharing_the_state(tmp_path, monkeypatch):
    state = _refused_pacer(tmp_path, monkeypatch)
    other_runner = sc.SearchPacer(sleep=lambda s: pytest.fail("slept"), state=state)
    with pytest.raises(sc.LiveStoppedError, match="brave"):
        other_runner.before(SEARCH["cases"][2])


def test_the_interval_holds_across_runners_sharing_the_state(tmp_path, monkeypatch):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    now, waits, state = [100.0], [], tmp_path / "pacer.json"
    one = sc.SearchPacer(clock=lambda: now[0], sleep=waits.append, state=state)
    two = sc.SearchPacer(clock=lambda: now[0], sleep=waits.append, state=state)
    one.before(SEARCH["cases"][1])
    now[0] = 103.0
    two.before(SEARCH["cases"][2])
    assert waits == [pytest.approx(7.0)]


def test_the_shared_pacer_is_the_one_both_runners_use():
    import test_sidecar_conformance as all_runner

    assert all_runner.sc.LIVE_PACER is sc.LIVE_PACER


def test_the_image_post_is_gated_before_any_transport(tmp_path, monkeypatch):
    state = _refused_pacer(tmp_path, monkeypatch)
    post = {"method": "POST", "path": "/search", "body": {"queries": ["x"]}}
    with pytest.raises(sc.LiveStoppedError, match="fixture upstreams"):
        sc.SearchPacer(state=state).before(post)
    with pytest.raises(sc.LiveStoppedError, match="refusal"):
        sc.SearchPacer(state=state).before(SEARCH["cases"][1])
    monkeypatch.delenv("RAGON_SIDECAR_LIVE_SEARCH_OK")
    with pytest.raises(sc.LiveStoppedError, match="LIVE_SEARCH_OK"):
        sc.SearchPacer(state=tmp_path / "fresh.json").before(SEARCH["cases"][1])
    health = {"method": "GET", "path": "/health"}
    sc.SearchPacer(state=state).before(health)


def test_the_checker_flags_an_empty_engines_list():
    case = {"properties": ["engine_in_engines"]}
    body = {"results": [{"engine": "brave", "engines": []}]}
    assert sc.PROPERTIES["engine_in_engines"](case, body)
    ok = {"results": [{"engine": "brave", "engines": ["brave", "x"]}]}
    assert sc.PROPERTIES["engine_in_engines"](case, ok) == []


@pytest.mark.parametrize("src", ["http-invalid", "http://", "ftp://h/x", "", None, 5])
def test_the_checker_flags_invalid_image_sources(src):
    assert sc.PROPERTIES["image_sources"]({}, {"results": [{"img_src": src}]})
    good = {"results": [{"img_src": "x"}, {"img_src": "https://example.test/a.jpg"}]}
    assert sc.PROPERTIES["image_sources"]({}, good) == []


def test_a_refusal_recorded_during_a_request_stops_the_runner_waiting_behind_it(
    tmp_path, monkeypatch
):
    """Two runners overlap: the second waits on the lock while the first's answer is recorded."""
    import threading

    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    state = tmp_path / "pacer.json"
    case = SEARCH["cases"][1]
    first_in, release, sent = threading.Event(), threading.Event(), []

    def transport_one(*_):
        first_in.set()
        release.wait(5)
        sent.append("first")
        return 200, {"unresponsive_engines": [["brave", "Too many requests"]]}, {}

    def transport_two(*_):
        sent.append("second")
        return 200, {"results": []}, {}

    outcome = []

    def second():
        first_in.wait(5)
        pacer = sc.SearchPacer(interval=0, sleep=lambda s: None, state=state)
        try:
            monkeypatch.setattr(sc, "request_full", transport_two)
            sc.paced_request(pacer, "http://127.0.0.1:1", case)
            outcome.append("dispatched")
        except sc.LiveStoppedError:
            outcome.append("stopped")

    monkeypatch.setattr(sc, "request_full", transport_one)
    one = sc.SearchPacer(interval=0, sleep=lambda s: None, state=state)
    runner = threading.Thread(
        target=lambda: sc.paced_request(one, "http://127.0.0.1:1", case), daemon=True
    )
    runner.start()
    first_in.wait(5)
    waiting = threading.Thread(target=second, daemon=True)
    waiting.start()
    release.set()
    runner.join(5)
    waiting.join(5)
    assert outcome == ["stopped"]
    assert sent == ["first"]


def test_a_live_image_search_never_reaches_the_transport(monkeypatch):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    post = {"method": "POST", "path": "/search", "body": {"queries": ["x"]}}
    calls = []
    monkeypatch.setattr(sc, "request_full", lambda *a: calls.append(a))
    with pytest.raises(sc.LiveStoppedError, match="fixture upstreams"):
        sc.paced_request(sc.SearchPacer(), "http://127.0.0.1:1", post)
    assert calls == []
    # the cases that stop at the door (bad token, no queries) never reach an engine
    for body, auth in (({"queries": ["x"]}, "invalid"), ({"queries": []}, "authorized")):
        gate = {"method": "POST", "path": "/search", "body": body, "auth": auth}
        sc.SearchPacer().before(gate)


@pytest.mark.parametrize(
    "src", ["https://example.test:bad/image.jpg", "https://example.test:65536/image.jpg"]
)
def test_the_checker_flags_image_sources_with_an_unusable_port(src):
    assert sc.PROPERTIES["image_sources"]({}, {"results": [{"img_src": src}]})


def _live(monkeypatch, tmp_path, run="r1", **kw):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    return sc.SearchPacer(
        interval=0, sleep=lambda s: None, state=tmp_path / "pacer.json", run=run, **kw
    )


@pytest.mark.parametrize(
    ("status", "body", "headers"),
    [
        (429, {"error": "slow down"}, {"retry-after": "30"}),
        (429, "<html>busy</html>", {}),
        (503, "unavailable", {"retry-after": "5"}),
        (200, {"unresponsive_engines": [["brave", "rate limited"]]}, {}),
    ],
    ids=["429-json", "429-undecodable", "503-retry-after", "200-rate-limited"],
)
def test_explicit_throttling_stops_the_next_request(monkeypatch, tmp_path, status, body, headers):
    pacer, calls = _live(monkeypatch, tmp_path), []
    case = SEARCH["cases"][1]

    def transport(*_):
        calls.append(1)
        return status, body, headers

    monkeypatch.setattr(sc, "request_full", transport)
    sc.paced_request(pacer, "http://127.0.0.1:1", case)
    with pytest.raises(sc.LiveStoppedError):
        sc.paced_request(pacer, "http://127.0.0.1:1", case)
    assert calls == [1]


def test_the_expected_unsupported_format_403_is_not_a_refusal(monkeypatch, tmp_path):
    pacer = _live(monkeypatch, tmp_path)
    forbidden = next(c for c in SEARCH["cases"] if c["status"] == 403)
    monkeypatch.setattr(sc, "request_full", lambda *a: (403, {"error": "x"}, {}))
    sc.paced_request(pacer, "http://127.0.0.1:1", forbidden)
    assert pacer.refused is None


def test_an_undecodable_error_answer_keeps_its_status():
    class Response:
        status = 429

        def read(self, n):
            return b"<html>busy</html>"

    assert sc.decode_response(Response()) == (429, "<html>busy</html>")


def test_threads_sharing_one_pacer_cannot_dispatch_after_a_refusal(monkeypatch, tmp_path):
    import threading

    pacer = _live(monkeypatch, tmp_path)
    case, sent = SEARCH["cases"][1], []
    first_in, release = threading.Event(), threading.Event()

    def transport(*_):
        sent.append(threading.current_thread().name)
        if len(sent) == 1:
            first_in.set()
            release.wait(5)
            return 200, {"unresponsive_engines": [["brave", "Too many requests"]]}, {}
        return 200, {"results": []}, {}

    monkeypatch.setattr(sc, "request_full", transport)
    outcome = {}

    def run(name):
        try:
            sc.paced_request(pacer, "http://127.0.0.1:1", case)
            outcome[name] = "sent"
        except sc.LiveStoppedError:
            outcome[name] = "stopped"

    one = threading.Thread(target=run, args=("one",), name="one", daemon=True)
    two = threading.Thread(target=run, args=("two",), name="two", daemon=True)
    one.start()
    first_in.wait(5)
    two.start()
    release.set()
    one.join(5)
    two.join(5)
    assert outcome == {"one": "sent", "two": "stopped"}
    assert sent == ["one"]


def test_a_refusal_ends_its_run_only_and_the_interval_spans_runs(monkeypatch, tmp_path):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    now, waits, state = [1000.0], [], tmp_path / "pacer.json"

    def pacer(run):
        return sc.SearchPacer(clock=lambda: now[0], sleep=waits.append, state=state, run=run)

    case = SEARCH["cases"][1]
    old = pacer("old")
    old.before(case)
    old.after(case, {"unresponsive_engines": [["brave", "Suspended"]]})
    with pytest.raises(sc.LiveStoppedError):
        pacer("old").before(case)  # a worker of the same run
    now[0] += 3
    pacer("new").before(case)  # a later run, started on purpose, executes
    assert waits == [pytest.approx(7.0)]  # but the ten seconds still hold
    with pytest.raises(sc.LiveStoppedError):
        old.before(case)


def test_the_run_is_named_by_the_environment(monkeypatch):
    monkeypatch.delenv("PYTEST_XDIST_TESTRUNUID", raising=False)
    monkeypatch.delenv("RAGON_SIDECAR_RUN_ID", raising=False)
    assert sc.run_id().startswith("pid-")
    monkeypatch.setenv("PYTEST_XDIST_TESTRUNUID", "x1")
    assert sc.run_id() == "x1"
    monkeypatch.setenv("RAGON_SIDECAR_RUN_ID", "night")
    assert sc.run_id() == "night"


def test_each_run_keeps_its_own_stop_when_both_are_refused(monkeypatch, tmp_path):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    now, state = [0.0], tmp_path / "pacer.json"

    def pacer(run):
        return sc.SearchPacer(clock=lambda: now[0], sleep=lambda s: None, state=state, run=run)

    case = SEARCH["cases"][1]
    a, b = pacer("A"), pacer("B")
    a.before(case)
    a.after(case, {"unresponsive_engines": [["brave", "Suspended"]]})
    now[0] = 10
    b.before(case)
    b.after(case, {"unresponsive_engines": [["bing", "Too many requests"]]})
    now[0] = 20
    with pytest.raises(sc.LiveStoppedError, match="brave"):
        pacer("A").before(case)
    with pytest.raises(sc.LiveStoppedError, match="bing"):
        pacer("B").before(case)


def test_an_unexpected_403_stops_the_run_but_the_recorded_403_does_not(monkeypatch, tmp_path):
    pacer = _live(monkeypatch, tmp_path)
    case = SEARCH["cases"][1]
    assert case["status"] == 200
    monkeypatch.setattr(sc, "request_full", lambda *a: (403, {"error": "Access denied"}, {}))
    sc.paced_request(pacer, "http://127.0.0.1:1", case)
    with pytest.raises(sc.LiveStoppedError, match="403"):
        sc.paced_request(pacer, "http://127.0.0.1:1", case)
    unsupported = next(c for c in SEARCH["cases"] if c["status"] == 403)
    (tmp_path / "other").mkdir()
    calm = _live(monkeypatch, tmp_path / "other")
    monkeypatch.setattr(sc, "request_full", lambda *a: (403, {"error": "x"}, {}))
    sc.paced_request(calm, "http://127.0.0.1:1", unsupported)
    assert calm.refused is None


def test_a_throttle_seen_before_the_body_failed_is_kept_and_the_error_survives(
    monkeypatch, tmp_path
):
    import http.client

    class Response:
        status = 429

        def getheaders(self):
            return [("Retry-After", "30")]

        def read(self, n):
            raise http.client.IncompleteRead(b"par")

    class Client:
        def __init__(self, *a, **k):
            pass

        def request(self, *a, **k):
            pass

        def getresponse(self):
            return Response()

        def close(self):
            pass

    monkeypatch.setattr(sc, "HTTPConnection", Client)
    pacer = _live(monkeypatch, tmp_path)
    case = SEARCH["cases"][1]
    with pytest.raises(http.client.IncompleteRead):
        sc.paced_request(pacer, "http://127.0.0.1:1", case)
    with pytest.raises(sc.LiveStoppedError, match="429"):
        sc.paced_request(pacer, "http://127.0.0.1:1", case)


@pytest.mark.parametrize(
    "old",
    [
        '{"last": 995.0, "refused": "brave"}',
        '{"last": 995.0, "refused": {"run": "A", "engine": "brave"}}',
    ],
    ids=["bare string", "single record"],
)
def test_state_written_by_an_older_head_is_read_and_its_timestamp_kept(monkeypatch, tmp_path, old):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE_SEARCH_OK", "1")
    state, waits = tmp_path / "pacer.json", []
    state.write_text(old, encoding="utf-8")
    pacer = sc.SearchPacer(clock=lambda: 1000.0, sleep=waits.append, state=state, run="B")
    pacer.before(SEARCH["cases"][1])  # no AttributeError; run B is not stopped
    assert waits == [pytest.approx(5.0)]
    same_run = sc.SearchPacer(clock=lambda: 1000.0, sleep=waits.append, state=state, run="A")
    if "run" in old:  # the single record is run A's stop; a bare string names no run
        with pytest.raises(sc.LiveStoppedError, match="brave"):
            same_run.before(SEARCH["cases"][1])
    else:
        same_run.before(SEARCH["cases"][1])


def test_an_unexpected_403_over_the_real_request_path_stops_the_run(monkeypatch, tmp_path):
    """The same through `request_full` (a faked connection), not a patched transport."""
    sent = []

    class Response:
        status = 403

        def getheaders(self):
            return [("Content-Type", "application/json")]

        def read(self, n):
            return b'{"error": "Access denied"}'

    class Client:
        def __init__(self, *a, **k):
            pass

        def request(self, *a, **k):
            sent.append(1)

        def getresponse(self):
            return Response()

        def close(self):
            pass

    monkeypatch.setattr(sc, "HTTPConnection", Client)
    pacer, case = _live(monkeypatch, tmp_path), SEARCH["cases"][1]
    assert sc.paced_request(pacer, "http://127.0.0.1:1", case)[0] == 403
    with pytest.raises(sc.LiveStoppedError, match="403"):
        sc.paced_request(pacer, "http://127.0.0.1:1", case)
    assert sent == [1]


@pytest.fixture(scope="module")
def built_service():
    """The shipped `ragon-search-service` router over offline fixture engines on a loopback port.

    `RAGON_SEARCH_SERVICE_FIXTURE_BIN` names the built `conformance_server` example
    (`cargo build -p ragon-search-service --example conformance_server`); the search-service
    workflow builds it on every pull request and sets the variable.
    """
    import subprocess
    import tempfile

    binary = os.environ.get("RAGON_SEARCH_SERVICE_FIXTURE_BIN", "")
    if not binary:
        pytest.skip("RAGON_SEARCH_SERVICE_FIXTURE_BIN not set")
    with tempfile.TemporaryDirectory() as home:
        env = {**os.environ, "HOME": home, "XDG_CONFIG_HOME": home, "XDG_DATA_HOME": home}
        proc = subprocess.Popen(
            [binary, "--listen", f"{sc.LOOPBACK}:0"], stdout=subprocess.PIPE, text=True, env=env
        )
        try:
            line = proc.stdout.readline().strip()
            assert line.startswith("listening http://"), line
            yield line.removeprefix("listening ")
        finally:
            proc.kill()
            proc.wait()


@pytest.mark.parametrize("case", SEARCH["cases"], ids=[c["name"] for c in SEARCH["cases"]])
def test_the_built_service_answers_every_recorded_case(built_service, case):
    endpoint = sc.SearchEndpoint(built_service)
    pacer = sc.SearchPacer(live=False)
    status, body, got = sc.paced_request(
        pacer, endpoint.base("search"), case, endpoint.headers(case)
    )
    assert sc.case_errors(case, status, body, got) == []


@pytest.mark.parametrize(
    ("options", "query", "engine"),
    [
        ([], "lisbon tram", "fixture-general"),
        (["-c", "news", "-t", "week"], "lisbon", "fixture-news"),
        (["-l", "pt"], "lisbon", "fixture-general"),
    ],
    ids=["general", "category and time", "language"],
)
def test_the_built_command_prints_the_built_services_answer(
    built_service, tmp_path, options, query, engine
):
    """What the agent types against what a node runs.

    `RAGON_SEARCH_CLI_BIN` names the built `ragon-search` (`cargo build --bin ragon-search` in
    ragon-web-rs); the search-service workflow builds it and sets the variable.
    """
    import json
    import subprocess

    binary = os.environ.get("RAGON_SEARCH_CLI_BIN", "")
    if not binary:
        pytest.skip("RAGON_SEARCH_CLI_BIN not set")
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(tmp_path),
        "DREAMFERENCE_SEARXNG_URL": built_service,
        "RAGON_SEARCH_CACHE_DIR": "off",
    }
    command = [binary, "--json", *options, *query.split()]
    done = subprocess.run(command, env=env, capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, done.stdout + done.stderr
    assert json.loads(done.stdout)["results"] == [
        {
            "title": f"{engine} result for {query}",
            "url": f"https://example.org/{engine}/{query.replace(' ', '-')}",
            "snippet": f"offline fixture answer about {query}",
            "engine": engine,
            "engines": [engine],
        }
    ]
