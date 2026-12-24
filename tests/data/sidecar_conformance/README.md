# The shared sidecar conformance set

One set of request/answer cases for every platform (search, voice, image search, forge, web UI),
recorded from the Linux node. A platform runner does not copy cases: it points this set at its node.

- `cases.json`: per sidecar the loopback port and the cases (`method`, `path`, `status`, then what the
  answer must hold: `shape`, `text`, `equals_at`, `response_headers`, `properties`); `web` (the signed-out
  web UI cases) and `ssh` (the forge's SSH banner); the registry caps per platform.
- `search_answers.json`, `image_search.json`, `check.wav`, `check.webm`: recorded answers and fixtures.
- Code: `tests/sidecar_conformance.py` (the checker, a stand-in node, the live adapter); tests:
  `test_sidecar_conformance.py` (C1-C5), `test_sidecar_search_conformance.py`,
  `test_sidecar_conformance_image.py`, `test_sidecar_conformance_web.py`, `speech_conformance.py`.

Run against the stand-in (any platform): `python -m pytest tests/test_sidecar_conformance*.py -q`.

Point it at a real node (read-only requests, loopback only; forward a remote node's ports first with
`ssh -L <port>:127.0.0.1:<port> <node>`):

| Variable | Meaning |
|--|--|
| `RAGON_SIDECAR_LIVE=<linux|windows|macos>` | runs every sidecar's cases on its recorded loopback port |
| `RAGON_SIDECAR_ON_NODE=1` | the run is on the node itself, not on a machine with forwarded ports |
| `RAGON_IMAGE_SECRET` | the node's image-search credential (the image cases need it) |
| `RAGON_SIDECAR_PIDS={"search":N,"image":N,"speech":N,"forge":N}` | each sidecar's listener process, for the socket scan (`sudo ss -ltnp`; a container's is its `docker-proxy`). The scan itself runs as the node's user |
| `RAGON_SIDECAR_SEARCH_URL=http://127.0.0.1:8888` | search only (the native service on a box with no other sidecar) |
| `RAGON_SIDECAR_WEB_URL=http://127.0.0.1:3100` | the web UI's signed-out cases |
| `RAGON_SIDECAR_FORGE_SSH=2222` | the forge's SSH banner |
| `RAGON_IMAGE_ENDPOINT`, `RAGON_IMAGE_SERVICE_CMD` | image search: a running node, or another implementation started by the harness |

Two checks need the node itself, because they read the machine they run on. Forwarded ports are not enough:

- The service status and memory budget (`test_live_production_status_and_budget`) read the home folder and
  Docker. Without `RAGON_SIDECAR_ON_NODE=1` this check is skipped, and `release_check_suites.py` does not pass.
- The socket scan (`test_c2_live_node_listens_on_loopback_only_bar_declared_ports`) reads the processes in
  `RAGON_SIDECAR_PIDS` and all the machine's listening sockets; on macOS, reading another user's daemon
  processes takes root.

Voice: `py -3 tests/speech_conformance.py --local` on the node, `--web <origin>` through a paired client.
A change in what a sidecar answers is made here first, from the Linux behaviour, then in the platform's code.

Live searches (rule: at most one request per engine per 10 s, stop at the first refusal, no retry, never from a throttled box): the runners pace one search per 10 s (`SearchPacer`), skip the rest after an engine names a refusal, and refuse to run unless `RAGON_SIDECAR_LIVE_SEARCH_OK=1` is set on a box whose engines are not throttled. Capture answers once and reuse them (`search_answers.json`); a unit test never calls a public engine.
