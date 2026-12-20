"""The shipped speech sidecar against the recorded conformance cases (NODE_SIDECARS SC11, C1).

`test_sidecar_conformance.py` runs every case against `StandInPlatform`, a handler written inside
the test helper, so breaking `speech_native` left it green (audit row 49). Here the real server
(`dreamference.chat.speech_native.make_server`, what the macOS LaunchDaemon runs) answers the
speech cases, with only its speech model stood in. The image service runs real in
`test_sidecar_conformance_image.py`; the web guards and the forge SSH port need `ragon web` and a
node (`RAGON_SIDECAR_WEB_URL`, `RAGON_SIDECAR_FORGE_SSH`).
"""

import threading

import pytest
import sidecar_conformance as sc

from dreamference.chat import speech_native
from dreamference.chat.speech_stand_in import StandInTranscriber

SPEECH = [c for c in sc.load()["sidecars"]["speech"]["cases"]]


@pytest.fixture(scope="module")
def real_speech():
    server = speech_native.make_server(StandInTranscriber("check"), port=0)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://{sc.LOOPBACK}:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


@pytest.mark.parametrize("case", SPEECH, ids=[c["name"] for c in SPEECH])
def test_the_real_speech_server_gets_the_recorded_shape(real_speech, case):
    pacer = sc.SearchPacer(interval=0, live=False)
    status, body, got = sc.paced_request(pacer, real_speech, case, {})
    assert sc.case_errors(case, status, body, got) == []
