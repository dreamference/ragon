"""Case map of the placement box proof (scripts/placement_box_proof.py) to hermetic tests.

Remote sessions §7.2 and T13, two in-process gates on loopback (`test_model_gate_placement`).

Box case -> test (choice file = test_model_gate_placement_choice.py):

- 1 preflight: `cluster` starts both gates; every test attaches.
- 2 remembered: `test_a_certificate_the_pinned_ca_did_not_sign_is_never_trusted`.
- 3 choice: `test_a_chosen_node_takes_the_next_attach_once_and_then_stays_as_the_last_node`
  (choice file).
- 4 notice: `test_an_attach_at_the_secondary_logs_where_the_primary_placed_it_and_why`, and the
  view test of the choice file.
- 5 least-loaded: `test_auto_skips_the_last_node_and_takes_the_least_loaded` (choice file).
- 6 closed-gate: `test_a_primary_whose_gate_a_run_holds_closed_places_on_the_secondary` and
  `test_a_chosen_node_that_is_down_is_a_refusal_naming_it` (choice file).
- 7 secondary-gate: the `case_7` tests below (primary on a configured port, CA bundle).
- 8 primary-down: the `case_8` test below (gate half; the launcher half is row
  rel11-r-placement-e8).
"""

import json
import pathlib
import time

import pytest
from test_model_gate_placement import (
    ALICE,
    TEXT,
    attach_at,
    body,
    cluster,
    fixed_memory,  # noqa: F401 - autouse: a fixed MemAvailable
    refused_at,
    run,
    say,
    status,
)

from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_service import ModelGateService


@pytest.fixture(autouse=True)
def quiet(monkeypatch):
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


def test_case_7_a_secondary_dials_a_primary_on_a_configured_port_and_reaches_it(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            configured = c.nodes["P"]["port"]
            doc = json.loads((c.nodes["S"]["state"] / mgp.PLACEMENT_FILE).read_text())
            reader, writer, head = await attach_at(c.nodes["S"], ALICE)
            echoed = await say(reader, writer, b"through S")
            writer.close()
            return configured, doc["primary"]["port"], head, echoed, c.frames("P"), c.frames("S")

    configured, dialled, head, echoed, primary, secondary = run(go())
    assert configured == dialled and configured != 8000
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"through S")
    assert primary == [(TEXT, b"through S")] and secondary == []


def test_case_7_a_ca_bundle_that_holds_the_primarys_ca_among_others_is_trusted(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            bundle = tmp_path / "bundle.pem"
            pems = [pathlib.Path(c.cas[name]).read_text() for name in ("S", "P")]
            bundle.write_text("\n".join(pems))
            path = c.nodes["S"]["state"] / mgp.PLACEMENT_FILE
            doc = json.loads(path.read_text())
            doc["primary"]["ca_file"] = str(bundle)
            path.write_text(json.dumps(doc))
            reader, writer, head = await attach_at(c.nodes["S"], ALICE)
            echoed = await say(reader, writer, b"bundled")
            writer.close()
            return head, echoed, c.frames("P")

    head, echoed, primary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"bundled")
    assert primary == [(TEXT, b"bundled")]


def test_case_7_a_secondary_with_the_wrong_ca_for_the_primary_refuses_and_never_forwards(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            path = c.nodes["S"]["state"] / mgp.PLACEMENT_FILE
            doc = json.loads(path.read_text())
            doc["primary"]["ca_file"] = c.cas["S"]  # S's own CA does not sign P
            path.write_text(json.dumps(doc))
            answer = await refused_at(c.nodes["S"], ALICE)
            return answer, c.frames("P")

    answer, primary = run(go())
    assert status(answer) in (401, 502, 503) and primary == []


def test_case_8_the_primary_down_with_nothing_cached_is_refused_within_the_limit(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            c.accounts.down = True
            c.nodes["P"]["gate"].server.close()
            await c.nodes["P"]["gate"].server.wait_closed()
            started = time.monotonic()
            answer = await refused_at(c.nodes["S"], ALICE)
            return answer, time.monotonic() - started

    answer, took = run(go())
    assert status(answer) == 401 and b"authentication server unreachable" in body(answer)
    assert took < 5
