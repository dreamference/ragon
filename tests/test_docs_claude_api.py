"""docs/reference/claude-api.md and its full list against the Claude case table (CA15, CA18)."""

import csv
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tests" / name) for name in ("claude_api",)]

import public_table  # noqa: E402

PAGE = public_table.PAGE.read_text(encoding="utf-8")
FIELDS = public_table.FIELDS.read_text(encoding="utf-8")
TABLE = public_table.statuses(public_table.load_rows(), public_table.load_rules())


def test_page_and_full_list_are_what_the_case_table_says():
    hint = "run tests/claude_api/public_table.py"
    proof = public_table.native_proof()
    assert public_table.fields_file(TABLE, proof) == FIELDS, hint
    assert public_table.rendered(PAGE, TABLE, proof) == PAGE, hint


def test_public_summary_requires_proof_for_every_nested_field():
    route = public_table.SERVED["messages"]
    child_a = (route, "body", "metadata.user_id")
    child_b = (route, "body", "metadata.other")
    table = {
        **{(name, "route", "-"): "Works" for name in public_table.SERVED.values()},
        child_a: "Works",
        child_b: "Partly",
    }
    proof = {child_a: ["linux-amd", "macos"], child_b: ["macos"]}
    page = public_table.rendered(PAGE, table, proof)
    assert "| `metadata` | Partly | macos |" in page
    assert "| `POST /v1/messages` | Works | - |" in page


def test_every_row_of_the_case_table_is_listed():
    """Read from the case table itself, so that the generator cannot drop a row unseen."""
    with (public_table.ROOT / "tests/fixtures/gate_ca0/cases.tsv").open(encoding="utf-8") as file:
        cases = {
            row["case"].replace("<Beta", "<")
            for row in csv.DictReader(file, delimiter="\t", quoting=csv.QUOTE_NONE)
            if row["vendor"] == "claude" and row["kind"] in ("body", "response", "event", "beta")
        }
    listed = {line.split("\t")[2] for line in FIELDS.splitlines()}
    routes = {line.split("\t")[0] for line in FIELDS.splitlines() if "\troute\t" in line}
    # A field of an endpoint the node does not serve is covered by that endpoint's one line.
    served = {row.plain for row in public_table.load_rows() if row.place != "route"}
    assert not (cases - listed) & served
    assert {
        row.scope.partition("?")[0] for row in public_table.load_rows() if row.place == "route"
    } <= routes


def test_a_gap_is_never_claimed():
    """A row the suite records as open is "Not yet", and nothing that holds one says "Works"."""
    rules = public_table.load_rules()
    gaps = 0
    for row in public_table.load_rows():
        rule = next(rule for rule in rules if rule.match(row))
        if not rule.today or row.target == "not supported":
            continue
        gaps += 1
        assert public_table.status(row, rule) == public_table.NOT_YET, row
        assert public_table.statuses([row], rules).popitem()[1] == public_table.NOT_YET, row
        assert TABLE[next(iter(public_table.statuses([row], rules)))] != public_table.WORKS, row
    assert gaps or public_table.NOT_YET not in TABLE.values()


def test_several_rows_get_the_careful_status():
    works, partly = public_table.WORKS, public_table.PARTLY
    not_yet, unsupported = public_table.NOT_YET, public_table.UNSUPPORTED
    assert public_table.combined({works}) == works
    assert public_table.combined({works, not_yet}) == partly
    assert public_table.combined({works, unsupported}) == partly
    assert public_table.combined({not_yet, unsupported}) == not_yet


def test_the_set_up_text_agrees_with_the_table():
    """The text names two headers for the key and the not-yet features; the table must bear it."""
    text = PAGE.split(public_table.BEGIN)[0]
    for header in ("x-api-key", "authorization"):
        assert f"`{header}" in text.lower()
        assert TABLE[("HTTP", "header", header)] == public_table.WORKS
    web = [
        value
        for (where, _, name), value in TABLE.items()
        if where == "POST /v1/messages" and name.startswith("tools.<WebSearchTool")
    ]
    assert web
    assert ("web search and web" in text) == (public_table.NOT_YET in web)


def test_the_statement_of_what_compatibility_means_is_word_for_word():
    spec = (ROOT / "specs/DREAMFERENCE_RAGON_CLAUDE_API.md").read_text(encoding="utf-8")
    paragraph = spec.split("### 0.1 ")[1].split("\n\n")[1]
    assert paragraph in PAGE


def test_every_requirement_of_the_api_spec_stands_on_its_own_line():
    """A script once wrote a piece of itself over a paragraph and joined the next one to it."""
    spec = public_table.ROOT / "specs" / "DREAMFERENCE_RAGON_CLAUDE_API.md"
    lines = spec.read_text(encoding="utf-8").splitlines()
    assert not [line[:80] for line in lines if line.count("- **CL-") > 1]
    assert any(line.startswith("- **CL-45 as built (row CA9):** ") for line in lines)
    assert any(line.startswith("- **CL-46.** ") for line in lines)


def test_public_introductions_link_the_api_limits_beside_the_product_claim():
    """Readers of each introduction can follow the claim to the endpoint and field table."""
    links = {
        "README.md": "https://ragon.dreamference.ai/docs/reference/claude-api/",
        "docs/index.md": "reference/claude-api.md",
    }
    links["docs/local-coding-agent.md"] = "reference/claude-api.md"
    for page in (ROOT / "docs/compare").glob("*.md"):
        links[str(page.relative_to(ROOT))] = "../reference/claude-api.md"
    for name, url in links.items():
        intro = (ROOT / name).read_text(encoding="utf-8").rsplit("Fully compatible", 1)[1][:600]
        assert "API support varies by endpoint and field" in intro, name
        assert f"[compatibility table]({url})" in intro, name
    pages = [ROOT / "website/index.html"]
    for locale in (ROOT / "website/i18n/next/hero").glob("*.json"):
        pages.append(ROOT / "website" / locale.stem / "index.html")
    for page in pages:
        hero = page.read_text(encoding="utf-8").split('class="hero-label"', 1)[1]
        assert 'href="/docs/reference/claude-api/"' in hero.split("</div>", 1)[0], page
