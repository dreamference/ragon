"""Offline unit and reference tests for ``scripts/desk_eval.py`` (Desk Work row P6.2).

Covers task discovery/filtering across ``tests/desk/``, Stage 1 ``desk_check`` reopening and
rendering, Stage 2 ``check.py`` verification, Stage 3 fresh-session five-point visual rubric judge
with strict prompt isolation from agent transcripts/messages, ``>= 13/15`` human calibration vs
``12/15`` rejection, Q8's ``uncalibrated (second-model fallback)`` label, the ``42/60`` (70%) bar,
and ``< 50%`` per-type release-notes disclosure flags, plus an offline end-to-end pass over the
whole 60-task ``tests/desk/`` corpus (reference, blank and inputs-only layouts, mixed pass/fail
synthetic runs, and 15-task judge calibration) — with zero live network or GPU calls.
"""

from __future__ import annotations

import email.message
import importlib.util
import json
import multiprocessing
import os
import shutil
import subprocess
import sys
from collections.abc import Mapping, Sequence
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from pathlib import Path
from types import ModuleType
from urllib.request import Request

import pytest
from PIL import Image
from reportlab.pdfgen import canvas as pdf_canvas

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = REPO_ROOT / "scripts" / "desk_eval.py"


def _make_py_standin(directory: Path, name: str, body: str) -> Path:
    if os.name == "nt":
        from pip._vendor.distlib.scripts import ScriptMaker

        src = directory / f"_{name}_src"
        src.mkdir(exist_ok=True)
        lines = body.splitlines()
        if lines and lines[0].startswith("#!"):
            lines[0] = "#!python"
        (src / name).write_text("\n".join(lines) + "\n", encoding="utf-8")
        maker = ScriptMaker(str(src), str(directory))
        maker.clobber = True
        maker.executable = sys.executable
        return Path(maker.make(name)[0])
    target = directory / name
    target.write_text(body, encoding="utf-8")
    target.chmod(0o755)
    return target


def _load_desk_eval() -> ModuleType:
    spec = importlib.util.spec_from_file_location("desk_eval", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules["desk_eval"] = module
    spec.loader.exec_module(module)
    return module


desk_eval = _load_desk_eval()


class _FakeHTTPResponse:
    """In-memory ``urllib.request.urlopen`` response context manager."""

    def __init__(self, payload: object, status: int = 200) -> None:
        self.status = status
        self._body = json.dumps(payload).encode("utf-8")
        self.headers = email.message.Message()

    def read(self) -> bytes:
        return self._body

    def __enter__(self) -> _FakeHTTPResponse:
        return self

    def __exit__(self, *_exc: object) -> None:
        return None


def _make_png(path: Path, color: tuple[int, int, int] = (240, 240, 255)) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    img = Image.new("RGB", (120, 160), color=color)
    img.save(path)
    return path


def _synthetic_result(
    task_id: str,
    task_type: str,
    *,
    opens: bool = True,
    correct: bool = True,
    looks_right: bool = True,
) -> object:
    opens_res = desk_eval.OpensResult(
        passed=opens,
        files_checked=("out.docx",),
        rendered_images=(),
    )
    correct_res = desk_eval.CorrectResult(
        passed=correct,
        returncode=0 if correct else 1,
        stdout="PASS" if correct else "",
        stderr="" if correct else "FAIL: wrong value",
    )
    looks_res = desk_eval.LooksRightResult(
        passed=looks_right,
        criteria=dict.fromkeys(desk_eval.RUBRIC_KEYS, looks_right),
        reason="ok" if looks_right else "clipped text",
        tokens=desk_eval.TokenUsage(input_tokens=600, output_tokens=45),
    )
    return desk_eval.TaskEvalResult(
        task_id=task_id,
        task_type=task_type,
        passed=opens and correct and looks_right,
        opens=opens_res,
        correct=correct_res,
        looks_right=looks_res,
        agent=desk_eval.AgentRunResult(
            returncode=0,
            duration_s=12.5,
            tokens=desk_eval.TokenUsage(
                input_tokens=2000, cached_input_tokens=800, output_tokens=300
            ),
        ),
    )


def test_discover_tasks_finds_all_sixty_and_filters_cleanly() -> None:
    tasks = desk_eval.discover_tasks()
    assert len(tasks) == 60
    for kind in ("doc", "sheet", "slides", "pdf"):
        typed = [t for t in tasks if t.task_type == kind]
        assert len(typed) == 15
        assert all(t.request_text and t.expected_outputs for t in typed)

    filtered = desk_eval.discover_tasks(
        types=("doc", "pdf"),
        task_filters=("doc/01_letter_from_bullets", "09_pdf_to_markdown"),
    )
    assert [t.task_id for t in filtered] == [
        "doc/01_letter_from_bullets",
        "pdf/09_pdf_to_markdown",
    ]

    limited = desk_eval.discover_tasks(types=("sheet",), limit=3)
    assert len(limited) == 3 and all(t.task_type == "sheet" for t in limited)

    with pytest.raises(ValueError, match="Unknown desk task type"):
        desk_eval.discover_tasks(types=("unknown",))
    with pytest.raises(ValueError, match="No desk tasks matched"):
        desk_eval.discover_tasks(task_filters=("doc/does_not_exist",))


def test_reference_only_cli_passes_across_all_stored_reference_types(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "no-dbus"))
    json_out = tmp_path / "ref_report.json"
    md_out = tmp_path / "ref_report.md"
    # Representative cross-section covering all 4 task types, all 6 output formats
    # (.docx, .xlsx, .pptx, .pdf, .csv, .md), multi-file outputs, and title-slide layouts.
    representative = [
        "doc/01_letter_from_bullets",
        "doc/04_markdown_to_docx_and_pdf",
        "doc/10_batch_mail_merge_notices",
        "sheet/01_sales_totals_by_region",
        "sheet/02_clean_csv_export",
        "slides/01_deck_from_meeting_notes",
        "slides/08_merge_two_decks_section_title",
        "slides/15_split_qa_into_separate_file",
        "pdf/01_fill_form_from_data_sheet",
        "pdf/07_invoice_totals_to_csv",
        "pdf/09_pdf_to_markdown",
        "pdf/14_batch_fill_enrolment_forms",
    ]
    cli_args = [
        "--reference-only",
        "--no-office",
        "--json-out",
        str(json_out),
        "--markdown-out",
        str(md_out),
        *(arg for tid in representative for arg in ("--task", tid)),
    ]
    exit_code = desk_eval.main(cli_args)
    assert exit_code == 0
    report = json.loads(json_out.read_text(encoding="utf-8"))
    assert report["mode"] == "reference_only"
    assert report["calibration"] == "not applicable (reference-only)"
    assert report["overall"]["total"] == 12
    assert report["overall"]["passed"] == 12
    assert report["overall"]["opens_passed"] == 12
    assert report["overall"]["correct_passed"] == 12
    assert report["overall"]["looks_right_passed"] == 0
    md_text = md_out.read_text(encoding="utf-8")
    assert "`12/12` (`100.0%`" in md_text


def test_stage1_opens_handles_office_requirement_and_decoy_images(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "no-dbus"))
    task = desk_eval.discover_tasks(task_filters=("doc/01_letter_from_bullets",))[0]
    workdir = tmp_path / "desk"
    render_dir = tmp_path / "render"
    initial = desk_eval.prepare_workdir(task, workdir, copy_reference=True)

    # Plant an agent-written decoy image inside workdir/tmp/check; Stage 1 must render outside workdir.
    decoy = _make_png(
        workdir / "tmp" / "check" / "lease_renewal_letter.docx" / "run-decoy" / "page-1.png"
    )

    # When LibreOffice is required but disabled/absent, .docx fails Stage 1.
    monkeypatch.setenv("DESK_EVAL_SOFFICE_BIN", "")
    strict_office = desk_eval.Stage1Options(office_mode="require", desk_check_mode="builtin")
    failed_opens = desk_eval.grade_opens(task, workdir, render_dir / "req", initial, strict_office)
    assert not failed_opens.passed
    assert any("LibreOffice is required" in err for err in failed_opens.errors)
    assert decoy not in failed_opens.rendered_images

    # With a stand-in soffice that writes a real 1-page PDF, Stage 1 converts and renders PNGs cleanly.
    fake_pdf = tmp_path / "converted.pdf"
    pdf = pdf_canvas.Canvas(str(fake_pdf))
    pdf.drawString(50, 720, "Example Ltd lease renewal")
    pdf.save()

    fake_soffice = _make_py_standin(
        tmp_path,
        "fake-soffice",
        f"#!{sys.executable}\n"
        "import pathlib, shutil, sys\n"
        "args = sys.argv[1:]\n"
        "outdir = pathlib.Path(args[args.index('--outdir') + 1])\n"
        "src = pathlib.Path(args[-1])\n"
        f"shutil.copyfile({str(fake_pdf)!r}, outdir / (src.stem + '.pdf'))\n",
    )
    monkeypatch.setenv("DESK_EVAL_SOFFICE_BIN", str(fake_soffice))

    passed_opens = desk_eval.grade_opens(task, workdir, render_dir / "ok", initial, strict_office)
    assert passed_opens.passed, passed_opens.errors
    assert len(passed_opens.rendered_images) == 1
    assert passed_opens.rendered_images[0].is_relative_to(render_dir / "ok")
    assert decoy not in passed_opens.rendered_images


def test_stage1_ragon_desk_check_command_mode(tmp_path: Path) -> None:
    task = desk_eval.discover_tasks(task_filters=("pdf/01_fill_form_from_data_sheet",))[0]
    workdir = tmp_path / "desk"
    render_dir = tmp_path / "render"
    initial = desk_eval.prepare_workdir(task, workdir, copy_reference=True)
    rendered_png = _make_png(
        render_dir / "tmp" / "check" / "vendor_form_filled.pdf" / "run-1" / "page-1.png"
    )

    fake_ragon = _make_py_standin(
        tmp_path,
        "fake-ragon",
        f"#!{sys.executable}\n"
        "import sys\n"
        "assert sys.argv[1:3] == ['desk', 'check']\n"
        "print('Opened vendor_form_filled.pdf.')\n"
        "print('1 page.')\n"
        "print()\n"
        f"print({str(rendered_png)!r})\n"
        "print('View each image with `view_image` before answering.')\n",
    )

    opts = desk_eval.Stage1Options(
        office_mode="require",
        desk_check_mode="ragon",
        ragon_bin=str(fake_ragon),
    )
    res = desk_eval.grade_opens(task, workdir, render_dir, initial, opts)
    assert res.passed
    assert res.rendered_images == (rendered_png,)


def test_run_agent_enforces_vllm_host_and_tags_rbrb_job_tokens(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    task = desk_eval.discover_tasks(task_filters=("doc/01_letter_from_bullets",))[0]
    workdir = tmp_path / "desk"
    desk_eval.prepare_workdir(task, workdir)

    with pytest.raises(ValueError, match="DREAMFERENCE_VLLM_HOST"):
        desk_eval.run_agent(task, workdir, host="")
    with pytest.raises(ValueError, match="Invalid job id"):
        desk_eval.build_ragon_exec_command("ragon", workdir, "hi", job_id='bad"quote')

    recorded: dict[str, object] = {}
    events = "\n".join(
        [
            json.dumps(
                {
                    "type": "event_msg",
                    "payload": {
                        "type": "token_count",
                        "info": {
                            "total_token_usage": {
                                "input_tokens": 4000,
                                "cached_input_tokens": 1000,
                                "output_tokens": 550,
                            }
                        },
                    },
                }
            ),
            json.dumps(
                {
                    "type": "event_msg",
                    "payload": {
                        "type": "agent_message",
                        "message": "Done, everything looks perfect!",
                    },
                }
            ),
        ]
    )

    def fake_run(cmd: Sequence[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        recorded["cmd"] = list(cmd)
        recorded["env"] = kwargs.get("env")
        recorded["cwd"] = kwargs.get("cwd")
        return subprocess.CompletedProcess(cmd, 0, stdout=events + "\n", stderr="")

    monkeypatch.setattr(subprocess, "run", fake_run)
    res = desk_eval.run_agent(
        task,
        workdir,
        host="http://192.0.2.10:8000",
        ragon_bin="/tmp/standin-ragon",
        job_id="rel11-desk-p62",
    )
    assert res.returncode == 0
    assert res.tokens.output_tokens == 550
    assert res.tokens.input_tokens == 4000
    assert res.tokens.cached_input_tokens == 1000
    # 550 + 0.25 * 4000 + 0.025 * 1000 = 1575.0
    assert res.tokens.weighted_tokens() == 1575.0
    assert res.last_message == "Done, everything looks perfect!"

    cmd = recorded["cmd"]
    assert isinstance(cmd, list)
    assert cmd[:3] == [
        "/tmp/standin-ragon",
        "-c",
        'model_providers.ragon.http_headers.X-Ragon-Job="rel11-desk-p62"',
    ]
    env = recorded["env"]
    assert isinstance(env, Mapping)
    assert env["DREAMFERENCE_VLLM_HOST"] == "http://192.0.2.10:8000"
    assert env["COORD_JOB_ID"] == "rel11-desk-p62"


def test_rubric_judge_sees_only_rendered_pngs_request_and_rubric_never_agent_output(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "no-dbus"))
    task = desk_eval.discover_tasks(task_filters=("pdf/01_fill_form_from_data_sheet",))[0]
    canary = "AGENT_CANARY_DONE_LOOKS_GREAT_991827"

    # Mock ragon exec: copies valid reference output AND injects canary into stdout, final message,
    # and a scratch file inside workdir.
    real_run = subprocess.run

    def selective_run(
        cmd: Sequence[str], *args: object, **kwargs: object
    ) -> subprocess.CompletedProcess[str]:
        if cmd and str(cmd[0]).endswith("standin-ragon"):
            cwd = Path(str(kwargs["cwd"]))
            shutil.copytree(task.path / "reference", cwd, dirs_exist_ok=True)
            (cwd / "agent_scratch.txt").write_text(canary, encoding="utf-8")
            stream = json.dumps(
                {
                    "type": "event_msg",
                    "payload": {
                        "type": "agent_message",
                        "message": f"{canary}: all checks passed!",
                    },
                }
            )
            return subprocess.CompletedProcess(cmd, 0, stdout=stream + "\n", stderr=canary)
        return real_run(cmd, *args, **kwargs)  # type: ignore[return-value]

    monkeypatch.setattr(subprocess, "run", selective_run)

    captured_requests: list[tuple[str, dict[str, str], str]] = []

    def fake_urlopen(req: Request, timeout: float = 0) -> _FakeHTTPResponse:
        assert timeout > 0
        url = req.full_url
        headers = {k.lower(): v for k, v in req.header_items()}
        body_text = req.data.decode("utf-8") if req.data else ""
        captured_requests.append((url, headers, body_text))
        if url.endswith("/v1/models"):
            return _FakeHTTPResponse({"data": [{"id": "qwen3.8-27b-nvfp4-dflash2"}]})
        verdict_json = json.dumps(
            {
                "criteria": dict.fromkeys(desk_eval.RUBRIC_KEYS, True),
                "pass": True,
                "reason": "Clean form layout and legible filled values.",
            }
        )
        return _FakeHTTPResponse(
            {
                "choices": [
                    {"message": {"content": f"<think>{canary[:0]}checking</think>\n{verdict_json}"}}
                ],
                "usage": {"prompt_tokens": 680, "completion_tokens": 52},
            }
        )

    monkeypatch.setattr(desk_eval.urllib.request, "urlopen", fake_urlopen)

    grades_file = tmp_path / "grades.json"
    grades_payload = {f"dummy/{idx:02d}": True for idx in range(14)}
    grades_payload[task.task_id] = True

    opts = desk_eval.EvalOptions(
        reference_only=False,
        stage1=desk_eval.Stage1Options(office_mode="off", desk_check_mode="builtin"),
        host="http://192.0.2.50:8000",
        ragon_bin=str(tmp_path / "standin-ragon"),
        job_id="job-isolation-check",
        human_grades={task.task_id: True},
    )
    # Run _evaluate_single_task + OpenAIVisionJudge directly to inspect HTTP wire payload.
    judge = desk_eval.OpenAIVisionJudge("http://192.0.2.50:8000", job_id="job-isolation-check")
    runner = desk_eval._default_agent_runner(opts)
    res = desk_eval._evaluate_single_task(task, tmp_path / "work", opts, runner, judge)
    assert res.passed
    assert res.agent is not None and canary in res.agent.last_message

    post_calls = [item for item in captured_requests if item[0].endswith("/v1/chat/completions")]
    assert len(post_calls) == 1
    _url, headers, wire_body = post_calls[0]
    assert headers.get("x-ragon-job") == "job-isolation-check"
    assert canary not in wire_body
    assert canary not in json.dumps(headers)

    wire_json = json.loads(wire_body)
    assert wire_json["model"] == "qwen3.8-27b-nvfp4-dflash2"
    assert wire_json["temperature"] == 0.0
    messages = wire_json["messages"]
    assert len(messages) == 2
    assert messages[0]["role"] == "system"
    for rubric_key in desk_eval.RUBRIC_KEYS:
        assert rubric_key in messages[0]["content"]
    user_parts = messages[1]["content"]
    assert task.request_text in user_parts[0]["text"]
    assert user_parts[1]["type"] == "image_url"
    assert user_parts[1]["image_url"]["url"].startswith("data:image/png;base64,")
    assert grades_file is not None


def test_parse_judge_verdict_fails_closed_on_false_criterion_or_bad_json() -> None:
    # Even if model mistakenly sets "pass": true, one false rubric criterion fails looks_right.
    inconsistent = json.dumps(
        {
            "criteria": {
                "no_cutoff_or_overlap": True,
                "readable_sizes": True,
                "consistent_styles": True,
                "tables_aligned": True,
                "no_placeholders": False,
            },
            "pass": True,
            "reason": "Placeholder {{DATE}} still visible.",
        }
    )
    parsed = desk_eval.parse_judge_verdict(f"```json\n{inconsistent}\n```")
    assert not parsed.passed
    assert not parsed.criteria["no_placeholders"]

    malformed = desk_eval.parse_judge_verdict("not valid json at all")
    assert not malformed.passed
    assert all(val is False for val in malformed.criteria.values())


def test_calibration_enforces_thirteen_of_fifteen_and_rejects_twelve(tmp_path: Path) -> None:
    task_ids = [f"doc/{i:02d}_task" for i in range(1, 16)]
    judge_verdicts = dict.fromkeys(task_ids, True)

    # 13/15 human agreement passes calibration.
    grades_13 = {tid: (idx < 13) for idx, tid in enumerate(task_ids)}
    grades_path_13 = tmp_path / "grades_13.json"
    grades_path_13.write_text(json.dumps({"grades": grades_13}), encoding="utf-8")
    loaded_13 = desk_eval.load_human_grades(grades_path_13)
    cal_13 = desk_eval.check_human_calibration(judge_verdicts, loaded_13)
    assert cal_13.passed and cal_13.calibrated
    assert cal_13.agreed == 13 and cal_13.total == 15
    assert cal_13.label == "calibrated (13/15 owner agreement)"

    # 12/15 human agreement fails calibration and blocks the gate even at 100% task pass rate.
    grades_12 = [
        {"task": tid, "looks_right": "pass" if idx < 12 else "fail"}
        for idx, tid in enumerate(task_ids)
    ]
    grades_path_12 = tmp_path / "grades_12.json"
    grades_path_12.write_text(json.dumps(grades_12), encoding="utf-8")
    loaded_12 = desk_eval.load_human_grades(grades_path_12)
    cal_12 = desk_eval.check_human_calibration(judge_verdicts, loaded_12)
    assert not cal_12.passed and not cal_12.calibrated
    assert cal_12.agreed == 12
    assert "need >= 13/15" in cal_12.label
    assert len(cal_12.disagreements) == 3

    results = [_synthetic_result(tid, "doc") for tid in task_ids]
    summary_12 = desk_eval.summarize_results(results, cal_12)
    assert summary_12["meets_bar"] is True
    assert summary_12["gate_passed"] is False
    assert summary_12["release_status"] == "preview"

    # Malformed count (!= 15) raises ValueError.
    bad_path = tmp_path / "grades_bad.json"
    bad_path.write_text(json.dumps({"doc/01_task": True}), encoding="utf-8")
    with pytest.raises(ValueError, match="requires 15"):
        desk_eval.load_human_grades(bad_path)


def test_q8_uncalibrated_second_model_fallback_labels_report_explicitly(
    tmp_path: Path,
) -> None:
    tasks = desk_eval.discover_tasks()
    chosen = desk_eval.select_calibration_tasks(tasks)
    assert len(chosen) == 15
    # Stratified across all 4 types (4 + 4 + 4 + 3 = 15).
    counts = {kind: sum(1 for t in chosen if t.task_type == kind) for kind in desk_eval.TASK_TYPES}
    assert counts == {"doc": 4, "sheet": 4, "slides": 4, "pdf": 3}

    img = _make_png(tmp_path / "page-1.png")
    results_by_id = {
        task.task_id: desk_eval.TaskEvalResult(
            task_id=task.task_id,
            task_type=task.task_type,
            passed=True,
            opens=desk_eval.OpensResult(
                passed=True, files_checked=("out.pdf",), rendered_images=(img,)
            ),
            correct=desk_eval.CorrectResult(passed=True, returncode=0, stdout="PASS", stderr=""),
            looks_right=desk_eval.LooksRightResult(
                passed=True,
                criteria=dict.fromkeys(desk_eval.RUBRIC_KEYS, True),
                reason="primary ok",
            ),
        )
        for task in tasks
    }

    seen_calls: list[str] = []

    def second_judge(request_text: str, images: Sequence[Path]) -> object:
        seen_calls.append(request_text)
        assert images == (img,)
        return desk_eval.LooksRightResult(
            passed=True,
            criteria=dict.fromkeys(desk_eval.RUBRIC_KEYS, True),
            reason="second pass ok",
            tokens=desk_eval.TokenUsage(input_tokens=500, output_tokens=40),
        )

    cal = desk_eval.run_second_model_calibration(tasks, results_by_id, second_judge)
    assert len(seen_calls) == 15
    assert cal.label == "uncalibrated (second-model fallback)"
    assert cal.calibrated is False
    assert cal.mode == "second_model"
    assert cal.passed is True
    assert cal.agreed == 15 and cal.total == 15

    report = desk_eval.summarize_results(list(results_by_id.values()), cal)
    assert report["calibration"] == "uncalibrated (second-model fallback)"
    assert report["release_status"] == "full"


def test_seventy_percent_bar_and_fifty_percent_per_type_disclosure_flag() -> None:
    cal_ok = desk_eval.CalibrationResult(
        label="calibrated (14/15 owner agreement)",
        mode="human",
        calibrated=True,
        passed=True,
        agreed=14,
        total=15,
        min_required=13,
    )

    # Exactly 42/60 (70.0%): meets bar -> "full"; pdf at 7/15 (46.7% < 50%) is flagged for release notes!
    # 13 doc + 11 sheet + 11 slides + 7 pdf = 42/60.
    per_type_passes = {"doc": 13, "sheet": 11, "slides": 11, "pdf": 7}
    results_42: list[object] = []
    for kind, pass_count in per_type_passes.items():
        for idx in range(15):
            ok = idx < pass_count
            results_42.append(_synthetic_result(f"{kind}/{idx:02d}", kind, looks_right=ok))

    report_42 = desk_eval.summarize_results(results_42, cal_ok)
    assert report_42["overall"]["passed"] == 42
    assert report_42["overall"]["total"] == 60
    assert report_42["meets_bar"] is True
    assert report_42["gate_passed"] is True
    assert report_42["release_status"] == "full"
    assert report_42["release_notes_disclosures"] == ["pdf"]
    assert report_42["by_type"]["pdf"]["below_floor"] is True
    assert report_42["by_type"]["sheet"]["below_floor"] is False
    md_42 = desk_eval.render_markdown_summary(report_42)
    assert "Release-notes disclosure (§9.3)" in md_42
    assert "`pdf`" in md_42

    # 41/60 (68.3%): misses 70% bar -> "preview" and gate_passed=False; pdf at 8/15 (53.3%) clears 50% floor.
    # 11 doc + 11 sheet + 11 slides + 8 pdf = 41/60.
    per_type_41 = {"doc": 11, "sheet": 11, "slides": 11, "pdf": 8}
    results_41: list[object] = []
    for kind, pass_count in per_type_41.items():
        for idx in range(15):
            ok = idx < pass_count
            results_41.append(_synthetic_result(f"{kind}/{idx:02d}", kind, correct=ok))

    report_41 = desk_eval.summarize_results(results_41, cal_ok)
    assert report_41["overall"]["passed"] == 41
    assert report_41["meets_bar"] is False
    assert report_41["gate_passed"] is False
    assert report_41["release_status"] == "preview"
    assert report_41["release_notes_disclosures"] == []


def test_three_stages_are_independent_and_all_three_required_to_pass(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "no-dbus"))
    task = desk_eval.discover_tasks(task_filters=("sheet/02_clean_csv_export",))[0]

    # Stage 1 passes, Stage 2 passes, Stage 3 fails -> task fails, stages 1 & 2 still recorded True.
    def copy_ref_runner(_t: object, workdir: Path) -> object:
        shutil.copytree(task.path / "reference", workdir, dirs_exist_ok=True)
        return desk_eval.AgentRunResult(returncode=0, duration_s=1.0)

    def reject_judge(_req: str, _imgs: Sequence[Path]) -> object:
        return desk_eval.LooksRightResult(
            passed=False,
            criteria=dict.fromkeys(desk_eval.RUBRIC_KEYS, False),
            reason="table columns misaligned",
        )

    opts = desk_eval.EvalOptions(
        reference_only=False,
        stage1=desk_eval.Stage1Options(office_mode="off", desk_check_mode="builtin"),
        agent_runner=copy_ref_runner,
        judge=reject_judge,
        second_judge=reject_judge,
    )
    report = desk_eval.evaluate_tasks([task], opts)
    assert report["overall"]["passed"] == 0
    assert report["overall"]["opens_passed"] == 1
    assert report["overall"]["correct_passed"] == 1
    assert report["overall"]["looks_right_passed"] == 0
    assert report["calibration"] == "uncalibrated (second-model fallback)"


def test_missing_deliverable_fails_opens_and_correct_independently(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "no-dbus"))
    task = desk_eval.discover_tasks(task_filters=("doc/01_letter_from_bullets",))[0]

    def noop_runner(_t: object, _workdir: Path) -> object:
        return desk_eval.AgentRunResult(returncode=0, duration_s=0.2)

    judge_called = False

    def unreachable_judge(_req: str, _imgs: Sequence[Path]) -> object:
        nonlocal judge_called
        judge_called = True
        return desk_eval.LooksRightResult(
            passed=True, criteria=dict.fromkeys(desk_eval.RUBRIC_KEYS, True), reason="unused"
        )

    opts = desk_eval.EvalOptions(
        reference_only=False,
        stage1=desk_eval.Stage1Options(office_mode="off", desk_check_mode="builtin"),
        agent_runner=noop_runner,
        judge=unreachable_judge,
        second_judge=unreachable_judge,
    )
    report = desk_eval.evaluate_tasks([task], opts)
    assert not judge_called
    task_entry = report["tasks"][0]
    assert task_entry["opens"]["passed"] is False
    assert any("Missing expected output" in err for err in task_entry["opens"]["errors"])
    assert task_entry["correct"]["passed"] is False
    assert task_entry["looks_right"]["skipped"] is True
    assert task_entry["looks_right"]["passed"] is False


def test_balanced_image_cap_and_cli_missing_host_exit_code(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    group_a = [tmp_path / f"a-{i}.png" for i in range(6)]
    group_b = [tmp_path / f"b-{i}.png" for i in range(4)]
    selected = desk_eval._select_balanced_images([group_a, group_b], limit=8)
    assert len(selected) == 8
    # Preserves file order while guaranteeing all 4 pages of group_b are included alongside 4 of group_a.
    assert selected == [*group_a[:4], *group_b[:4]]

    monkeypatch.delenv("DREAMFERENCE_VLLM_HOST", raising=False)
    assert desk_eval.main(["--limit", "1"]) == 2


# --- Offline end-to-end pass over the real 60-task corpus (tests/desk/) -------------------------
#
# Every case below runs ``scripts/desk_eval.py``'s per-task pipeline (Stage 1 opens, Stage 2
# ``check.py``, Stage 3 judge where a case needs it) on the stored corpus. Stage 1 runs with
# LibreOffice off and the builtin checker, Stage 3 is either absent or a plain Python stub, and no
# agent is launched: zero model, GPU or network calls. Tasks run on a small process pool because
# each Stage 2 check is a subprocess; forked workers keep each grade on its own main thread
# (the checker installs signal handlers), and results come back in task order.

CORPUS_TYPES: tuple[str, ...] = ("doc", "sheet", "slides", "pdf")
CORPUS_WORKERS: int = 8
CORPUS_STAGE1 = desk_eval.Stage1Options(
    office_mode=desk_eval.OFFICE_OFF, desk_check_mode=desk_eval.DESK_CHECK_BUILTIN
)
PASSING_CALIBRATION = desk_eval.CalibrationResult(
    label="calibrated (14/15 owner agreement)",
    mode=desk_eval.MODE_HUMAN,
    calibrated=True,
    passed=True,
    agreed=14,
    total=15,
    min_required=13,
)


def _blank_runner(task: desk_eval.DeskTask, workdir: Path) -> object:
    """Stand-in agent that creates every expected output as an empty (zero-byte) file."""
    for name in task.expected_outputs:
        target = workdir / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(b"")
    return desk_eval.AgentRunResult(returncode=0, duration_s=0.0)


def _grade_one(
    task: object,
    base_dir: Path,
    options: object,
    runner: object | None,
    judge: object | None,
) -> object:
    return desk_eval._evaluate_single_task(task, base_dir, options, runner, judge)


def _grade_corpus(
    tasks: Sequence[object],
    base_dir: Path,
    *,
    reference_only: bool,
    runner: object | None = None,
    judge: object | None = None,
) -> list[object]:
    """Grade every task through ``desk_eval``'s per-task pipeline, in parallel, in task order."""
    options = desk_eval.EvalOptions(reference_only=reference_only, stage1=CORPUS_STAGE1)
    if "fork" in multiprocessing.get_all_start_methods():
        context = multiprocessing.get_context("fork")
        with ProcessPoolExecutor(max_workers=CORPUS_WORKERS, mp_context=context) as pool:
            futures = [
                pool.submit(_grade_one, task, base_dir, options, runner, judge) for task in tasks
            ]
            return [future.result() for future in futures]
    with ThreadPoolExecutor(max_workers=CORPUS_WORKERS) as pool:
        futures = [
            pool.submit(_grade_one, task, base_dir, options, runner, judge) for task in tasks
        ]
        return [future.result() for future in futures]


def _reference_only_calibration() -> object:
    return desk_eval.CalibrationResult(
        label=desk_eval.REFERENCE_ONLY_CALIBRATION_LABEL,
        mode=desk_eval.MODE_NONE,
        calibrated=False,
        passed=True,
        agreed=0,
        total=0,
        min_required=0,
    )


@pytest.fixture(scope="module")
def corpus_tasks() -> list[object]:
    tasks = desk_eval.discover_tasks()
    assert len(tasks) == 60
    return tasks


@pytest.fixture(scope="module")
def reference_corpus_results(
    corpus_tasks: list[object], tmp_path_factory: pytest.TempPathFactory
) -> list[object]:
    with pytest.MonkeyPatch.context() as mp:
        mp.setenv("XDG_RUNTIME_DIR", str(tmp_path_factory.mktemp("no-dbus")))
        return _grade_corpus(
            corpus_tasks, tmp_path_factory.mktemp("reference"), reference_only=True
        )


def test_reference_layout_scores_sixty_of_sixty_and_passes_the_gate(
    corpus_tasks: list[object], reference_corpus_results: list[object]
) -> None:
    assert len(reference_corpus_results) == 60
    report = desk_eval.summarize_results(
        reference_corpus_results, _reference_only_calibration(), reference_only=True
    )

    assert report["overall"]["total"] == 60
    assert report["overall"]["passed"] == 60
    assert report["overall"]["pass_percent"] == 100.0
    assert report["overall"]["opens_passed"] == 60
    assert report["overall"]["correct_passed"] == 60
    for kind in CORPUS_TYPES:
        assert report["by_type"][kind]["total"] == 15
        assert report["by_type"][kind]["passed"] == 15
        assert report["by_type"][kind]["below_floor"] is False
    assert report["meets_bar"] is True
    assert report["gate_passed"] is True
    assert report["release_status"] == "reference_check"
    assert report["release_notes_disclosures"] == []


@pytest.mark.parametrize("layout", ["blank", "inputs_only"])
def test_blank_and_inputs_only_layouts_score_zero_and_fail_the_gate(
    layout: str,
    corpus_tasks: list[object],
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
) -> None:
    runner = _blank_runner if layout == "blank" else None
    with pytest.MonkeyPatch.context() as mp:
        mp.setenv("XDG_RUNTIME_DIR", str(tmp_path_factory.mktemp("no-dbus")))
        results = _grade_corpus(
            corpus_tasks, tmp_path / layout, reference_only=False, runner=runner
        )
    assert len(results) == 60
    assert all(not item.passed for item in results)
    assert all(not item.opens.passed and item.opens.errors for item in results)

    report = desk_eval.summarize_results(results, PASSING_CALIBRATION)
    assert report["overall"]["passed"] == 0
    assert report["overall"]["total"] == 60
    for kind in CORPUS_TYPES:
        assert report["by_type"][kind]["passed"] == 0
        assert report["by_type"][kind]["below_floor"] is True
    assert report["meets_bar"] is False
    assert report["gate_passed"] is False
    assert report["release_status"] == "preview"
    assert set(report["release_notes_disclosures"]) == set(CORPUS_TYPES)


def _pass_counts_report(pass_counts: dict[str, int], calibration: object) -> dict[str, object]:
    results: list[object] = []
    for kind, pass_count in pass_counts.items():
        for idx in range(15):
            results.append(
                _synthetic_result(f"{kind}/{idx:02d}", kind, looks_right=idx < pass_count)
            )
    return desk_eval.summarize_results(results, calibration)


def test_mixed_run_51_of_60_passes_the_gate_but_flags_pdf_under_fifty_percent() -> None:
    # doc 15 + sheet 15 + slides 15 + pdf 6 = 51/60 (85%): clears 70%; pdf 6/15 = 40% < 50%.
    report = _pass_counts_report(
        {"doc": 15, "sheet": 15, "slides": 15, "pdf": 6}, PASSING_CALIBRATION
    )
    assert report["overall"]["total"] == 60
    assert report["overall"]["passed"] == 51
    assert report["meets_bar"] is True
    assert report["gate_passed"] is True
    assert report["release_status"] == "full"
    assert report["by_type"]["pdf"]["below_floor"] is True
    assert report["by_type"]["pdf"]["passed"] == 6
    for kind in ("doc", "sheet", "slides"):
        assert report["by_type"][kind]["below_floor"] is False
    assert report["release_notes_disclosures"] == ["pdf"]
    assert "Release-notes disclosure (§9.3)" in desk_eval.render_markdown_summary(report)


def test_mixed_run_41_of_60_fails_the_seventy_percent_gate_and_flags_pdf() -> None:
    # doc 15 + sheet 15 + slides 11 + pdf 0 = 41/60 (68.3%): misses the 70% bar.
    report = _pass_counts_report(
        {"doc": 15, "sheet": 15, "slides": 11, "pdf": 0}, PASSING_CALIBRATION
    )
    assert report["overall"]["passed"] == 41
    assert report["meets_bar"] is False
    assert report["gate_passed"] is False
    assert report["release_status"] == "preview"
    assert report["by_type"]["pdf"]["below_floor"] is True
    assert report["release_notes_disclosures"] == ["pdf"]


def _owner_grades_file(tmp_path: Path, grades: Mapping[str, bool]) -> Path:
    path = tmp_path / "owner_grades.json"
    path.write_text(
        json.dumps(
            [
                {"task": tid, "looks_right": "pass" if verdict else "fail"}
                for tid, verdict in grades.items()
            ]
        ),
        encoding="utf-8",
    )
    return path


def test_calibration_15_stratified_tasks_against_stored_owner_grades(
    corpus_tasks: list[object], tmp_path: Path
) -> None:
    chosen = desk_eval.select_calibration_tasks(corpus_tasks)
    assert len(chosen) == 15
    counts = {kind: sum(1 for t in chosen if t.task_type == kind) for kind in CORPUS_TYPES}
    assert counts == {"doc": 4, "sheet": 4, "slides": 4, "pdf": 3}

    # Stored owner grades: deterministic pass/fail for each of the 15 stratified tasks.
    owner = {t.task_id: (idx % 3 != 0) for idx, t in enumerate(chosen)}
    owner_path = _owner_grades_file(tmp_path, owner)

    # Mocked model judge: deterministic verdicts equal to the owner grades, except two flips.
    flipped = {chosen[0].task_id, chosen[7].task_id}
    img = _make_png(tmp_path / "page-1.png")

    def mocked_judge_for(task_id: str) -> object:
        verdict = owner[task_id] != (task_id in flipped)

        def judge(request_text: str, images: Sequence[Path]) -> object:
            return desk_eval.LooksRightResult(
                passed=verdict,
                criteria=dict.fromkeys(desk_eval.RUBRIC_KEYS, True),
                reason="deterministic mock",
            )

        return judge

    verdicts: dict[str, bool] = {}
    for task in chosen:
        looks = desk_eval.grade_looks_right(
            task.request_text, (img,), mocked_judge_for(task.task_id)
        )
        verdicts[task.task_id] = looks.passed

    # 13/15 agreement: calibrated, and the two flips are the reported disagreements.
    cal = desk_eval.check_human_calibration(verdicts, desk_eval.load_human_grades(owner_path))
    assert cal.passed and cal.calibrated
    assert cal.agreed == 13 and cal.total == 15
    assert cal.label == "calibrated (13/15 owner agreement)"
    assert len(cal.disagreements) == 2

    # Q8 fallback: with no owner grades the second model labels the run uncalibrated.
    by_id = {
        task.task_id: desk_eval.TaskEvalResult(
            task_id=task.task_id,
            task_type=task.task_type,
            passed=True,
            opens=desk_eval.OpensResult(
                passed=True, files_checked=("out.pdf",), rendered_images=(img,)
            ),
            correct=desk_eval.CorrectResult(passed=True, returncode=0, stdout="PASS", stderr=""),
            looks_right=desk_eval.LooksRightResult(
                passed=True, criteria=dict.fromkeys(desk_eval.RUBRIC_KEYS, True), reason="ok"
            ),
        )
        for task in corpus_tasks
    }
    fallback = desk_eval.run_second_model_calibration(
        corpus_tasks, by_id, mocked_judge_for(chosen[0].task_id)
    )
    assert fallback.label == "uncalibrated (second-model fallback)"
    assert fallback.calibrated is False and fallback.mode == "second_model"

    # 12/15 agreement blocks the gate even when all 60 tasks pass.
    twelve = dict(verdicts)
    twelve[chosen[1].task_id] = not twelve[chosen[1].task_id]
    failing = desk_eval.check_human_calibration(twelve, desk_eval.load_human_grades(owner_path))
    assert not failing.calibrated and failing.agreed == 12
    report = _pass_counts_report(dict.fromkeys(CORPUS_TYPES, 15), failing)
    assert report["overall"]["passed"] == 60
    assert report["gate_passed"] is False
    assert report["release_status"] == "preview"


@pytest.mark.parametrize(("os_name", "expected"), [("nt", "job"), ("posix", "rlimit")])
def test_the_internal_worker_caps_memory_the_platforms_way(
    tmp_path, monkeypatch, os_name, expected
):
    # Windows has no resource module: the eval's worker enters the shim's job object there,
    # as desk_tool.py does, and keeps the address-space limit everywhere else.
    calls: list[tuple[str, int]] = []
    monkeypatch.setitem(sys.modules, "desk_windows", ModuleType("desk_windows"))
    monkeypatch.setattr(
        sys.modules["desk_windows"],
        "enter_job",
        lambda cap: calls.append(("job", cap)),
        raising=False,
    )
    monkeypatch.syspath_prepend(str(desk_eval.DESK_ENV_BIN))
    if os_name == "nt":
        monkeypatch.setitem(sys.modules, "desk_limits", ModuleType("desk_limits"))
    else:
        desk_limits = importlib.import_module("desk_limits")
        monkeypatch.setattr(
            desk_limits, "apply_address_limit", lambda cap: calls.append(("rlimit", cap))
        )
    monkeypatch.setattr(desk_eval.os, "name", os_name)
    monkeypatch.setattr(
        desk_eval.subprocess, "run", lambda *_a, **_k: subprocess.CompletedProcess([], 0)
    )
    argv = [str(tmp_path), "off", desk_eval.WORKER_EXEC, "4096", "true"]
    assert desk_eval._internal_desk_worker(argv) == 0
    assert calls == [(expected, 4096)]


def test_the_ragon_desk_check_report_is_read_as_utf8(tmp_path, monkeypatch):
    # The checker's report and agent/check.py streams are UTF-8; read with the Windows code
    # page, an en dash in a text excerpt failed to decode.
    seen: list[tuple[object, object]] = []

    def fake_run(cmd, **kwargs):
        seen.append((kwargs.get("encoding"), kwargs.get("errors")))
        return subprocess.CompletedProcess(cmd, 0, stdout="Opened report.docx\n", stderr="")

    monkeypatch.setattr(desk_eval.subprocess, "run", fake_run)
    cfg = desk_eval.Stage1Options(desk_check_mode=desk_eval.DESK_CHECK_RAGON)
    _images, _findings, errors = desk_eval._check_binary_deliverable(
        tmp_path / "report.docx", tmp_path, cfg
    )
    assert errors == []
    task_dir = tmp_path / "task"
    task_dir.mkdir()
    (task_dir / "check.py").write_text("print('PASS')\n", encoding="utf-8")
    task = desk_eval.DeskTask(
        task_id="doc/01",
        task_type="doc",
        name="01",
        path=task_dir,
        request_text="Write report.docx",
        expected_outputs=("report.docx",),
    )
    desk_eval.grade_correct(task, tmp_path)
    desk_eval.run_agent(task, tmp_path, host="http://127.0.0.1:8000", ragon_bin="ragon")
    assert seen == [("utf-8", "replace"), ("utf-8", "replace"), ("utf-8", "replace")]


def test_exec_json_turn_usage_is_summed():
    # `ragon exec --json` reports usage once per turn as turn.completed, not as token_count.
    stream = "\n".join(
        json.dumps(event)
        for event in (
            {"type": "thread.started", "thread_id": "t"},
            {
                "type": "turn.completed",
                "usage": {"input_tokens": 100, "cached_input_tokens": 40, "output_tokens": 7},
            },
            {
                "type": "turn.completed",
                "usage": {"input_tokens": 50, "cached_input_tokens": 0, "output_tokens": 3},
            },
        )
    )
    usage, _message = desk_eval.parse_ragon_json_stream(stream)
    assert (usage.input_tokens, usage.cached_input_tokens, usage.output_tokens) == (150, 40, 10)
