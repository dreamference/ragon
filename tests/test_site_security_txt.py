"""The vulnerability-reporting route: ``/.well-known/security.txt`` and the footer's Security link."""

import datetime
import importlib.util
import json
import re
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WEBSITE = ROOT / "website"
BUILDER = WEBSITE / "src" / "website_builder.py"
WORKFLOW = ROOT / ".github" / "workflows" / "docs.yml"
SERVED = ".well-known/security.txt"


def _builder():
    spec = importlib.util.spec_from_file_location("website_builder_security", BUILDER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _fields(text: str) -> list[tuple[str, str]]:
    return [tuple(line.split(": ", 1)) for line in text.splitlines()]


def test_security_txt_names_both_contacts_and_the_policy() -> None:
    fields = _fields((WEBSITE / SERVED).read_text(encoding="utf-8"))
    contacts = [value for name, value in fields if name == "Contact"]
    assert contacts == [
        "https://github.com/dreamference/ragon/security/advisories/new",
        "mailto:security@dreamference.ai",
    ]
    others = dict(field for field in fields if field[0] != "Contact")
    assert others["Policy"] == "https://github.com/dreamference/ragon/blob/main/SECURITY.md"
    assert others["Canonical"] == f"https://ragon.dreamference.ai/{SERVED}"
    assert others["Preferred-Languages"] == "en"
    assert set(others) == {"Policy", "Canonical", "Preferred-Languages", "Expires"}


def test_security_txt_has_more_than_60_days_and_at_most_a_year_left() -> None:
    expires = dict(_fields((WEBSITE / SERVED).read_text(encoding="utf-8")))["Expires"]
    left = datetime.datetime.fromisoformat(expires.replace("Z", "+00:00")) - datetime.datetime.now(
        datetime.UTC
    )
    assert left > datetime.timedelta(days=60), (
        "set a new SECURITY_TXT_EXPIRES in website_builder.py and rebuild"
    )
    assert left <= datetime.timedelta(days=366)


def test_committed_security_txt_is_the_builders(tmp_path: Path) -> None:
    builder = _builder().WebsiteBuilder
    written = builder.build(tmp_path)
    assert tmp_path / SERVED in written
    assert (tmp_path / SERVED).read_bytes() == (WEBSITE / SERVED).read_bytes()


def test_the_assembled_site_serves_security_txt(tmp_path: Path) -> None:
    # The workflow's two assemble commands, then the pinned upload action, which leaves out only .git and .github.
    # From v4 on that action drops every dot folder unless include-hidden-files is set.
    workflow = WORKFLOW.read_text(encoding="utf-8")
    assert "cp -r website/. _site/\n" in workflow
    assert "rm -rf _site/src _site/i18n\n" in workflow
    pin = re.search(r"actions/upload-pages-artifact@\S+ # v(\d+)", workflow)
    assert int(pin.group(1)) <= 3 or "include-hidden-files: true" in workflow
    site = tmp_path / "_site"
    shutil.copytree(WEBSITE, site)
    shutil.rmtree(site / "src")
    shutil.rmtree(site / "i18n")
    assert (site / SERVED).is_file()


def test_every_language_links_the_policy_in_the_footer() -> None:
    codes = sorted(path.stem for path in (WEBSITE / "i18n" / "next" / "footer").glob("*.json"))
    assert len(codes) == 20
    for code in codes:
        strings = json.loads(
            (WEBSITE / "i18n" / "next" / "footer" / f"{code}.json").read_text(encoding="utf-8")
        )
        label = strings["footer.legal_security"]
        assert label and (code == "en" or label != "Security"), code
        page = (WEBSITE / code / "index.html").read_text(encoding="utf-8")
        link = f'<a href="https://github.com/dreamference/ragon/blob/main/SECURITY.md">{label}</a>'
        assert link in page[page.index('<footer id="footer">') :], code
