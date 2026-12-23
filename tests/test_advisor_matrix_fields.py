"""AD3: matrix fields role/exclusive/mmap_weights_gb, advisor=1, disk pre-flight, exclusive profile.

ADV-N1 (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md section 2) and ADV-M2 (section 4.5).
"""

import re
from pathlib import Path

import pytest

from dreamference.hardware import model_disk_check
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.hardware.model_spec import ModelSpec
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_service_file import NodeServiceFile


def _spec(**kw):
    base = {
        "name": "Stub Advisor",
        "params_b": 1.0,
        "supported_precisions": ["FP8"],
        "min_memory_gb": 1,
        "max_memory_gb": 2,
        "compatible_gb10": True,
        "notes": "",
        "hf_repo_id": "stub/advisor",
    }
    return ModelSpec(**{**base, **kw})


@pytest.fixture
def stub_matrix(monkeypatch):
    matrix = dict(ModelMatrixRegistry.MATRIX)
    matrix["stub-advisor"] = _spec(role="advisor", exclusive=True, mmap_weights_gb=400.0)
    matrix["stub-main"] = _spec(name="Stub Main", hf_repo_id="stub/main")
    monkeypatch.setattr(ModelMatrixRegistry, "MATRIX", matrix)


def _records(text):
    return re.findall(r"<txt-record>([^<]*)</txt-record>", text)


def test_fields_default_to_a_main_model_that_is_not_exclusive_or_mapped():
    spec = _spec()
    assert (spec.role, spec.exclusive, spec.mmap_weights_gb) == ("main", False, None)


def test_registry_reads_the_fields(stub_matrix):
    assert ModelMatrixRegistry.role_of("stub-advisor") == "advisor"
    assert ModelMatrixRegistry.role_of("stub-main") == "main"
    assert ModelMatrixRegistry.role_of("nope") == "main"
    assert ModelMatrixRegistry.is_exclusive("stub-advisor") is True
    assert ModelMatrixRegistry.mmap_weights_gb("stub-advisor") == 400.0
    assert ModelMatrixRegistry.mmap_weights_gb("stub-main") is None


def test_adv_n1_advisor_node_advertises_advisor_and_not_main(stub_matrix):
    main = NodeAdvertiser.is_main_model("stub-advisor")
    advisor = NodeAdvertiser.is_advisor_model("stub-advisor")
    assert (main, advisor) == (False, True)
    text = NodeServiceFile.render(
        port=8000, node_id="n1", version="1", state="ready", main=main, advisor=advisor
    )
    records = _records(text)
    assert "advisor=1" in records
    assert "main=1" not in records
    assert "state=ready" in records


def test_adv_n1_main_node_advertises_main_and_not_advisor(stub_matrix):
    assert NodeAdvertiser.is_main_model("stub-main") is True
    assert NodeAdvertiser.is_advisor_model("stub-main") is False
    records = _records(
        NodeServiceFile.render(port=1, node_id="n", version="1", state="ready", main=True)
    )
    assert "main=1" in records and "advisor=1" not in records


def test_adv_n1_update_keeps_advisor_unless_told(tmp_path, monkeypatch):
    monkeypatch.setattr(NodeServiceFile, "service_path", tmp_path / "ragon-node.service")
    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(port=1, node_id="n", version="1", state="stopped", advisor=True)
    )
    assert NodeServiceFile.update(state="ready") is True
    records = _records(NodeServiceFile.service_path.read_text())
    assert "advisor=1" in records and "main=1" not in records
    assert NodeServiceFile.update(advisor=False) is True
    assert "advisor=1" not in _records(NodeServiceFile.service_path.read_text())


def test_adv_m2_preflight_refuses_files_that_do_not_fit_the_disk_rule():
    msg = model_disk_check.disk_fit_problem(mmap_weights_gb=400, free_gb=450)
    assert msg and "do not fit the disk rule" in msg and "100 GB must stay free" in msg
    assert model_disk_check.disk_fit_problem(400, 500) is None
    assert model_disk_check.disk_fit_problem(400, 450, already_on_disk_gb=400) is None
    assert model_disk_check.disk_fit_problem(None, 1) is None


def test_adv_m2_check_model_disk_exits_with_the_reason(stub_matrix, monkeypatch):
    usage = type("U", (), {"free": 450 * 1024**3})
    monkeypatch.setattr(model_disk_check.shutil, "disk_usage", lambda _p: usage)
    with pytest.raises(SystemExit, match="do not fit the disk rule"):
        model_disk_check.check_model_disk("stub-advisor", Path("/"))
    model_disk_check.check_model_disk("stub-main", Path("/"))


def test_exclusive_profile_stops_the_other_sidecars(stub_matrix):
    assert "diffusion" in model_disk_check.sidecars_to_stop("stub-advisor")
    assert model_disk_check.sidecars_to_stop("stub-main") == ()
