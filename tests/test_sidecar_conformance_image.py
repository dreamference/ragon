"""Image search conformance (NODE_SIDECARS SC11, C1): same requests, same answers.

The cases (`tests/data/sidecar_conformance/image_search.json`) were recorded once from the Linux
sidecar and run against every target `image_conformance.targets()` names: the Linux service
itself (always), `RAGON_IMAGE_SERVICE_CMD` (another implementation, e.g. the native Windows
service, started by the harness against the same upstream stand-ins), and
`RAGON_IMAGE_ENDPOINT` with `RAGON_IMAGE_SECRET` (a running node's service: the `http` cases and
the `live` properties only).
"""

import json

import image_conformance as ic
import pytest
import sidecar_conformance as sc

from dreamference.chat import image_search_service

DATA = ic.load()
CONSTANTS = DATA["constants"]


@pytest.fixture(scope="module", params=ic.targets())
def target(request):
    service = ic.open_target(request.param)
    yield service
    service.close()


def _request(target, case, headers):
    """The funnel and live cases' POST /search; a running node's is paced and can be stopped."""
    request = {"method": "POST", "path": "/search", "body": case["body"]}
    if target.upstreams is None:  # a node's own upstreams: the public engines
        try:
            sc.LIVE_PACER.before(request)
        except sc.LiveStoppedError as why:
            pytest.skip(str(why))
    return ic.request_json(target.base, request, headers, ic.SEARCH_TIMEOUT_S)


@pytest.mark.parametrize("case", DATA["http"], ids=[c["name"] for c in DATA["http"]])
def test_http_case_gets_the_recorded_answer(target, case):
    if target.upstreams is None:
        try:
            sc.LIVE_PACER.before(case)
        except sc.LiveStoppedError as why:
            pytest.skip(str(why))
    status, body = ic.request_json(
        target.base, case, ic.auth_headers(case, target.token, DATA["auth_header"])
    )
    assert status == case["status"]
    if "equals" in case:
        assert body == case["equals"]
    assert sc.shape_errors(body, case.get("shape", {})) == []


@pytest.mark.parametrize("case", DATA["funnel"], ids=[c["name"] for c in DATA["funnel"]])
def test_funnel_case_asks_the_upstreams_and_answers_as_recorded(target, case):
    if target.upstreams is None:
        pytest.skip(
            "a running node's upstreams are its own: the funnel cases need the harness's stand-ins"
        )
    target.upstreams.script(case)
    headers = {DATA["auth_header"]: target.token}
    status, body = _request(target, case, headers)
    assert ic.funnel_errors(target, case, status, body, CONSTANTS) == []


@pytest.mark.parametrize("case", DATA["live"], ids=[c["name"] for c in DATA["live"]])
def test_live_search_answer_holds_the_properties(target, case):
    if target.upstreams is not None:
        target.upstreams.script({"searxng": {"results": []}})
    headers = {DATA["auth_header"]: target.token}
    status, body = _request(target, case, headers)
    count = case["body"].get("count", CONSTANTS["default_count"])
    assert ic.live_errors(target, status, body, count, CONSTANTS, DATA["auth_header"]) == []


# The recorded constants are the Linux service's own; a drift there is a drift of the contract.


def test_recorded_constants_are_the_linux_services():
    linux = image_search_service
    assert DATA["port"] == linux.SERVICE_PORT == sc.load()["sidecars"]["image"]["port"]
    assert DATA["auth_header"] == linux.AUTH_HEADER
    assert (CONSTANTS["max_count"], CONSTANTS["default_count"]) == (
        linux.MAX_RESULT_COUNT,
        linux.RESULT_COUNT,
    )
    assert CONSTANTS["candidate_pool"] == linux.CANDIDATE_POOL_SIZE
    assert CONSTANTS["rank_candidates"] == linux.RANK_CANDIDATES


def test_the_empty_and_full_answers_are_the_linux_services(tmp_path):
    class Store:
        def lookup_source(self, url):
            return {"file_id": "0123456789abcdef", "title": "a [red] bicycle"}

    class Searxng:
        host = ""

        def search_images(self, query):
            return [
                {
                    "image_url": "https://example.test/a.jpg",
                    "thumb_url": "https://example.test/t.jpg",
                    "title": "t",
                }
            ]

    service = image_search_service.ImageSearchService(Store(), Searxng(), None, None)
    service._run_funnel = lambda query, entries, need: []
    assert service.search(["x"]) == {
        "response": CONSTANTS["empty_response"],
        "instructions": CONSTANTS["empty_instructions"],
    }
    service._run_funnel = lambda query, entries, need: [
        {"file_id": "0123456789abcdef", "title": "a [red] bicycle"}
    ]
    answer = service.search(["x"], count=1)
    assert answer["instructions"] == CONSTANTS["instructions_prefix"] + answer["response"]
    assert ic._MARKDOWN_LINE.fullmatch(answer["response"])


def test_the_live_properties_catch_a_drifted_answer():
    target = ic.Target("drift", "http://127.0.0.1:9", "t")
    bad = {"response": "![x](https://elsewhere.test/a.jpg)", "instructions": "y"}
    errors = ic.live_errors(target, 200, bad, 2, CONSTANTS, DATA["auth_header"])
    assert any("verbatim" in e for e in errors) and any("not an image line" in e for e in errors)
    assert ic.live_errors(target, 500, {"error": "x"}, 2, CONSTANTS, DATA["auth_header"]) == [
        "status 500"
    ]
    empty = {
        "response": CONSTANTS["empty_response"],
        "instructions": CONSTANTS["empty_instructions"],
    }
    assert ic.live_errors(target, 200, empty, 2, CONSTANTS, DATA["auth_header"]) == []


def test_the_command_target_needs_a_json_argv(monkeypatch):
    monkeypatch.setenv(ic.SERVICE_CMD_ENV, json.dumps("not a list"))
    with pytest.raises(ValueError, match="JSON list"):
        ic.open_target("command")


def test_an_endpoint_off_loopback_is_refused():
    with pytest.raises(ValueError, match="loopback"):
        ic.request("http://192.0.2.1:8768", {"method": "GET", "path": "/health"}, {})


def test_every_funnel_case_says_what_it_expects():
    for case in DATA["funnel"]:
        assert case["expect"].get("status") in (200, 500), case["name"]
        assert set(case["expect"]) - {"status"}, case["name"]


def test_the_funnel_checks_catch_a_drifted_service():
    up = ic.Upstreams()
    try:
        target = ic.Target("drift", "http://127.0.0.1:9", "t", up)
        case = next(c for c in DATA["funnel"] if c["name"].startswith("thumbnails come through"))
        up.script(case)
        up.searxng_log.append({"q": "cats", "categories": "images", "format": "html"})
        up.fetch_log.append({"host": "127.0.0.1", "path": "/full/0.png", "headers": {}})
        up.fetch_log.append({"host": "localhost", "path": "/private-thumb/0.png", "headers": {}})
        up.embedder_log.append({"modality": "text", "input": ["cats"]})
        errors = ic.funnel_errors(
            target, case, 200, {"response": "x", "instructions": "y"}, CONSTANTS
        )
        joined = "\n".join(errors)
        for needle in (
            "not the empty answer",
            "full images fetched",
            "fetched [",
            "User-Agent",
            "embedder calls",
        ):
            assert needle in joined, needle
    finally:
        up.close()
