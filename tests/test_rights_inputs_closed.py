"""Ways in which the rights commands could call an untried right good, or show a secret."""

import json

import pytest
from test_rights_inputs import (  # noqa: F401 - fixtures of the command's first tests
    CALLERS,
    CANARY,
    COMMAND,
    MANIFEST,
    REFUSAL,
    SECRET,
    WORKFLOWS,
    check,
    cli,
    entered,
    fixture_repo,
    guard,
    inventory,
    result,
    write_manifest,
)

CALL = """    uses: ./.github/workflows/signed.yml
    secrets:
      signing: ${{ secrets.RELEASE_SIGNING_KEY }}
"""
MIDDLE = f"""
name: Fixture middle
on:
  workflow_call:
    secrets:
      signing:
        required: true
jobs:
  inner:
{CALL.replace("RELEASE_SIGNING_KEY", "signing")}"""
HEAD = "a" * 40
ENTRY, INSIDE = entered("alpha")
VERIFIED = {"alpha-sign": {"signature_verified": True}, **ENTRY}


def edit(root, old, new, name="release.yml"):
    path = root / WORKFLOWS / name
    text = path.read_text(encoding="utf-8")
    assert old in text
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def test_a_called_workflow_that_inherits_all_secrets_is_refused(cli, fixture_repo):  # noqa: F811
    root, _ = fixture_repo
    edit(root, CALL, "    uses: ./.github/workflows/signed.yml\n    secrets: inherit\n")
    inventory(cli, root, issue="inherited-secrets")


def test_a_right_behind_two_calls_keeps_its_own_row(cli, fixture_repo):  # noqa: F811
    root, rows = fixture_repo
    edit(root, "signed.yml", "middle.yml")
    (root / WORKFLOWS / "middle.yml").write_text(MIDDLE, encoding="utf-8")
    inventory(cli, root)
    second = "  second:\n" + CALL.replace("RELEASE_SIGNING_KEY", "signing")
    (root / WORKFLOWS / "middle.yml").write_text(MIDDLE + second, encoding="utf-8")
    for row in rows:
        if row["job"] == "alpha":
            row["job"] = "alpha/inner"
    write_manifest(root / MANIFEST, rows)
    inventory(cli, root, issue="undeclared-right")
    inner = [row for row in rows if row["job"] == "alpha/inner"]
    rows += [dict(row, id="second-" + row["id"], job="alpha/second") for row in inner]
    write_manifest(root / MANIFEST, rows)
    inventory(cli, root)


@pytest.mark.parametrize(
    ("condition", "given", "issue"),
    [
        ("inputs.armed", "false", "stale-right"),
        ("inputs.armed && always()", "false", "stale-right"),
        ("inputs.armed && success() || always()", "false", None),
        ("inputs.armed", "${{ github.ref == 'refs/heads/main' }}", None),
        ("inputs.armed", "true", None),
    ],
)
def test_only_a_fixed_input_of_the_caller_rules_a_job_out(
    cli,  # noqa: F811
    fixture_repo,  # noqa: F811
    condition,
    given,
    issue,
):
    root, _ = fixture_repo
    edit(root, CALL, CALL + f"    with:\n      armed: {given}\n")
    edit(root, "  beta:\n" + CALL, "  beta:\n" + CALL + "    with:\n      armed: true\n")
    inputs = "  workflow_call:\n    inputs:\n      armed:\n        type: boolean\n"
    edit(root, "  workflow_call:\n", inputs, name="signed.yml")
    edit(root, "  sign:\n", "  sign:\n    if: ${{ " + condition + " }}\n", name="signed.yml")
    inventory(cli, root, issue=issue)


def test_a_workflow_that_calls_itself_is_refused(cli, fixture_repo):  # noqa: F811
    root, _ = fixture_repo
    edit(root, "signed.yml", "middle.yml")
    (root / WORKFLOWS / "middle.yml").write_text(
        MIDDLE.replace("signed.yml", "middle.yml"), encoding="utf-8"
    )
    inventory(cli, root, issue="unresolved-workflow")


@pytest.mark.parametrize(
    ("old", "new", "issue"),
    [
        ("secrets.RELEASE_SIGNING_KEY", "secrets.NEW_KEY", "unclassified-use"),
        (
            "gh workflow run docs.yml --ref main",
            "gh api -f x=y repos/o/r/hooks",
            "unclassified-use",
        ),
        ("gh workflow run docs.yml --ref main", "./unknown-program", "unclassified-use"),
        ("printf '%s' \"$CHECK_MODE\" >/dev/null", "git -C x push origin y", "unclassified-use"),
        ("      actions: write", "      actions: write\n      packages: write", "unclassified-use"),
        ("${{ github.token }}", "${{ toJSON(secrets) }}", "unresolved-workflow"),
        ("${{ github.token }}", "${{ secrets['ANY'] }}", "unresolved-workflow"),
        ("./.github/workflows/signed.yml", "o/r/.github/workflows/a.yml@v1", "unresolved-workflow"),
        ("  beta:", "  alpha:", "unreadable-workflow"),
    ],
    ids=["secret", "call", "program", "push", "write", "all-secrets", "index", "remote", "twice"],
)
def test_a_use_that_nobody_placed_is_refused(
    cli,  # noqa: F811
    fixture_repo,  # noqa: F811
    old,
    new,
    issue,
):
    root, _ = fixture_repo
    edit(root, old, new)
    inventory(cli, root, issue=issue)


@pytest.mark.parametrize("name", ["new.yml", "cla.yml"])
def test_a_secret_in_a_workflow_outside_the_list_is_refused(cli, fixture_repo, name):  # noqa: F811
    root, _ = fixture_repo
    (root / WORKFLOWS / name).write_text(CALLERS, encoding="utf-8")
    inventory(cli, root, issue="unlisted-workflow")


@pytest.mark.parametrize(
    ("field", "variable", "issue"),
    [
        ("head", "GITHUB_SHA", "wrong-head"),
        ("run", "GITHUB_RUN_ID", "wrong-run"),
        ("attempt", "GITHUB_RUN_ATTEMPT", "wrong-attempt"),
    ],
)
def test_an_answer_of_another_commit_run_or_attempt_is_refused(check, field, variable, issue):  # noqa: F811
    for change, actual in (({field: "1"}, "2"), ({}, "2"), ({field: "1"}, "")):
        env = {SECRET: CANARY, variable: actual}
        rows = check("alpha", VERIFIED, status=REFUSAL, issue=issue, change=change, env=env)
        assert rows == {}
    env = {SECRET: CANARY, variable: "2"}
    rows = check("alpha", VERIFIED, change={field: "2"}, env=env)
    assert rows == {"alpha-sign": result("green", "verified"), **INSIDE}


@pytest.mark.parametrize("depth", ["document", "answers", "answer"])
def test_a_duplicate_key_in_the_evidence_is_refused(check, monkeypatch, depth):  # noqa: F811
    dump = json.dumps
    no, yes = '{"signature_verified": false}', '{"signature_verified": true}'
    texts = {
        "document": lambda text: text[:-1] + ', "answers": {"alpha-sign": ' + yes + "}}",
        "answers": lambda text: text.replace(no, no + ', "alpha-sign": ' + yes),
        "answer": lambda text: text.replace(no, no[:-1] + ', "signature_verified": true}'),
    }
    answers = {"alpha-sign": {"signature_verified": False}}
    with monkeypatch.context() as patch:
        patch.setattr(json, "dumps", lambda value: texts[depth](dump(value)))
        rows = check(
            "alpha", answers, status=REFUSAL, issue="invalid-evidence", env={SECRET: CANARY}
        )
    assert rows == {}


@pytest.mark.parametrize(
    "answer", [True, "green", {"outcome": "green"}, {"signature_verified": 1}, {}]
)
def test_an_answer_that_is_no_observation_is_missing(check, answer):  # noqa: F811
    rows = check("alpha", {"alpha-sign": answer, **ENTRY}, status=1, env={SECRET: CANARY})
    assert rows == {"alpha-sign": result("missing", "unreadable-answer"), **INSIDE}


def test_an_untried_right_stops_where_its_row_says_stop(check, fixture_repo):  # noqa: F811
    root, rows = fixture_repo
    rows[3]["not_tried"] = "stop"
    write_manifest(root / MANIFEST, rows)
    judged = check("dispatch", {"docs-dispatch": {"dispatchable": True}}, status=1)
    assert judged == {"docs-dispatch": result("not-tried", "not-accepted")}


def test_the_shape_of_an_approval_is_not_the_approval(check, fixture_repo):  # noqa: F811
    root, rows = fixture_repo
    rows[2]["choice"] = "approved-candidate-sha"
    write_manifest(root / MANIFEST, rows)
    mode = rows[2]["credential"]
    judged = check("settings", {}, status=1, env={mode: HEAD})
    assert judged == {"workflow-mode": result("missing", "no-answer")}
    answers = {"workflow-mode": {"effective_setting": True}}
    env = {mode: HEAD, "GITHUB_SHA": "b" * 40}
    judged = check("settings", answers, status=1, change={"head": "b" * 40}, env=env)
    assert judged == {"workflow-mode": result("red", "setting-differs")}


def test_no_answer_counts_while_the_list_disagrees(check, fixture_repo):  # noqa: F811
    root, rows = fixture_repo
    write_manifest(root / MANIFEST, rows[:1] + rows[2:])
    rows = check("alpha", VERIFIED, status=REFUSAL, issue="undeclared-right", env={SECRET: CANARY})
    assert rows == {}


@pytest.mark.parametrize(
    "arguments",
    [["inventory", "--" + CANARY], [CANARY], [], ["inventory", "--root", CANARY, "--root", "."]],
)
def test_wrong_arguments_are_refused_without_being_shown(cli, arguments):  # noqa: F811
    payload = cli(COMMAND, *arguments, status=REFUSAL)
    assert payload == {"rows": {}, "issues": ["invalid-arguments"]}


def test_a_second_row_for_one_right_is_refused(cli, fixture_repo):  # noqa: F811
    root, rows = fixture_repo
    write_manifest(root / MANIFEST, [*rows, dict(rows[0], id="again")])
    inventory(cli, root, issue="invalid-inventory")
