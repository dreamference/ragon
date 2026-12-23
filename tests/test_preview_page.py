"""Unit tests for dreamference.audit.preview_page."""

import urllib.request

from dreamference.audit.preview_page import FRAME_PATH, FRAMES, PAGE, SEEN_PATH, PreviewPage


def _get(url: str) -> tuple[int, str, str]:
    with urllib.request.urlopen(url, timeout=5) as response:
        return response.status, response.headers["Content-Type"], response.read().decode()


def test_page_names_only_reserved_example_hosts() -> None:
    assert SEEN_PATH == "/seen"
    assert 'fetch("/seen")' in PAGE
    for host in ("example.com", "example.org", "example.net"):
        assert host in PAGE
    assert "RTCPeerConnection" in PAGE
    assert "dns-prefetch" in PAGE and "preconnect" in PAGE


def test_url_and_port_are_loopback() -> None:
    page = PreviewPage()
    try:
        assert page.port > 0
        assert page.url == f"http://127.0.0.1:{page.port}/"
    finally:
        page._server.server_close()


def test_serves_page_and_records_paths() -> None:
    with PreviewPage() as page:
        status, content_type, body = _get(page.url)
        assert status == 200
        assert content_type == "text/html; charset=utf-8"
        assert body == PAGE
        assert page.paths == ["/"]


def test_loaded_only_after_the_page_and_every_frame_ran() -> None:
    with PreviewPage() as page:
        assert page.loaded() is False
        _get(page.url)
        seen = ["seen", *(f"seen-{name}" for name in FRAMES)]
        for path in seen:
            assert page.loaded() is False
            _get(page.url + path)
        assert page.loaded() is True
        assert page.paths == ["/", *(f"/{path}" for path in seen)]


def test_every_kind_of_frame_tries_a_peer_connection_with_its_own_server_name() -> None:
    assert FRAMES == ("blank", "srcdoc", "sandbox", "origin")
    assert 'attempt(window, "page")' in PAGE
    assert 'attempt(frame(() => {}).contentWindow, "blank")' in PAGE
    assert 'made.sandbox = "allow-scripts"; made.srcdoc' in PAGE
    assert f'"http://localhost:" + location.port + "{FRAME_PATH}"' in PAGE
    # A frame's script must not end the page's own.
    assert PAGE.count("</script>") == 2
    for name in ("srcdoc", "sandbox"):
        assert f"attempt(window, '{name}')" in PAGE and f"{SEEN_PATH}-{name}'" in PAGE
    with PreviewPage() as page:
        body = _get(page.url + FRAME_PATH[1:])[2]
        assert "attempt(window, 'origin')" in body
        assert f"http://127.0.0.1:{page.port}{SEEN_PATH}-origin" in body
        assert "turn:turn." in body


def test_start_returns_self_and_stop_closes_port() -> None:
    page = PreviewPage().start()
    assert isinstance(page, PreviewPage)
    url = page.url
    page.stop()
    try:
        _get(url)
    except OSError:
        return
    raise AssertionError("port still open after stop")


def test_context_manager_stops_server() -> None:
    with PreviewPage() as page:
        url = page.url
        assert _get(url)[0] == 200
    try:
        _get(url)
    except OSError:
        return
    raise AssertionError("port still open after exit")
