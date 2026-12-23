# Admin API conformance

Fixtures and checks for the official Admin REST API (`/api/admin/v1`). The API is unstable until
after 1.0. Everything here is standard-library Python (and one Node module), so it runs away from
the source tree.

| File | What it is |
|---|---|
| `vectors/policy.json` | Per catalogue action: the least key scope, whether a confirmation is required, what `when` rules raise it to, whether its job can be cancelled. Generated: `python3 policy_vectors.py --write`. |
| `policy_vectors.py` | Generates the matrix; `cases()` expands a row into accepted and refused requests with the status each must get. |
| `vectors/screens.json` | The screen and action audit before the move to the API: per screen set, the control, the request it sends today and what vets it. `class` is `H` (usable HTTP call), `P` (page-shaped) or `N` (no request). |
| `admin_api_conformance.py` | Runs a node's own description against the node. `--suite read-only` sends GET requests only and reports pass, fail or unavailable per operation. Writes, cancel and replay are in the next file. |
| `admin_api_disposable.py` | Writes, confirmation, replay, cancel and the operation routes, on a disposable node only: `--disposable NODE_ID`. |
| `recorder.mjs` | Records a Playwright page's requests: method, path, query names. No header, body or query value. |
| `trace_check.py` | Holds a trace to a node's `openapi.json`: only documented operations, listed assets and listed pages. The legacy wire, private sockets and IPC are violations. |

Check a trace:

    python3 trace_check.py trace.jsonl --openapi openapi.json --allow allow.json

Check a node with a read key:

    RAGON_ADMIN_KEY=... python3 admin_api_conformance.py --origin https://node:port --node NODE_ID
