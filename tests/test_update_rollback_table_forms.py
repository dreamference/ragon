"""The list of table forms with which a rollback judges the accounts and the forge (tracker #6909).

Neither store has a number for its format, so `ragon-rescue` compares a fingerprint of its tables with the
list in ragon-rs/update-rollback/src/table_forms.json. A table of this version that is missing there would
refuse every rollback, and every update, of a node that has it.
"""

import ast
import hashlib
import json
import os
import re
import sqlite3
import subprocess
from contextlib import closing
from pathlib import Path

import pytest

from dreamference.accounts import (
    AccountsStore,
    accounts_enterprise_links,
    accounts_enterprise_store,
)
from dreamference.forge import forge_settings

ROOT = Path(__file__).resolve().parent.parent
LIST = ROOT / "ragon-rs/update-rollback/src/table_forms.json"
OLD_SCHEMA = ROOT / "tests/data/accounts-0.9.12-schema.sql"
MAKES = re.compile(r"CREATE\s+(?:UNIQUE\s+)?(?:TABLE|INDEX|TRIGGER|VIEW)\b")


def definitions(db):
    """What SQLite keeps of every table, index and trigger; its own are left out."""
    rows = db.execute("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL")
    return {name: " ".join(sql.split()) for name, sql in rows if not name.startswith("sqlite_")}


def fingerprint(named):
    """As `fingerprint` in ragon-rs/update-rollback/src/schema.rs."""
    text = "".join(f"{name}\0{sql}\0" for name, sql in sorted(named.items()))
    return hashlib.sha256(text.encode()).hexdigest()[:16]


def scripts():
    """Every text of the accounts package that makes a part of the store."""
    for path in sorted((ROOT / "dreamference/accounts").glob("*.py")):
        nodes = ast.walk(ast.parse(path.read_text(encoding="utf-8")))
        texts = (node.value for node in nodes if isinstance(node, ast.Constant))
        yield from (text for text in texts if isinstance(text, str) and MAKES.search(text))


def refused(db, text):
    """Whether this text needs a table that another one makes."""
    try:
        db.executescript(text)
    except sqlite3.OperationalError:
        return True
    return False


def made_by_this_version():
    """Each form that this version makes, whichever part of it comes first."""
    texts = list(scripts())
    forms = set()
    for first in texts:
        waiting = [first, *(text for text in texts if text is not first)]
        with closing(sqlite3.connect(":memory:")) as db:
            for _ in range(4):
                waiting = [text for text in waiting if refused(db, text)]
            assert not waiting
            forms.update(definitions(db).items())
    return forms


def unlisted(known, forms):
    return sorted(
        f"accounts/{name}: {form}"
        for name, sql in forms
        if (form := fingerprint({name: sql})) not in known.get(f"accounts/{name}", [])
    )


def test_every_table_of_the_accounts_is_in_the_list():
    forms = made_by_this_version()
    assert len({name for name, _ in forms}) >= 68
    known = json.loads(LIST.read_text(encoding="utf-8"))
    assert unlisted(known, forms) == [], f"add these to {LIST.name}, and keep the older ones"


def test_an_accounts_store_taken_over_from_0_9_12_is_in_the_list(tmp_path):
    """SQLite writes a renamed table, and what hangs on it, in words of its own (#6298)."""
    path = tmp_path / "accounts.db"
    with closing(sqlite3.connect(path)) as db:
        db.executescript(OLD_SCHEMA.read_text(encoding="utf-8"))
        # Company sign-in adds its own tables, in this order; one trigger of theirs is on the accounts.
        db.executescript(accounts_enterprise_store.SCHEMA)
        db.executescript(accounts_enterprise_links.SCHEMA.replace("ON people", "ON users"))
    AccountsStore(path, primary_name="box", audit_sink=lambda _line: None).db.close()
    with closing(sqlite3.connect(path)) as db:
        forms = definitions(db).items()
    assert "people" in dict(forms)
    known = json.loads(LIST.read_text(encoding="utf-8"))
    assert unlisted(known, forms) == [], f"add these to {LIST.name}, and keep the older ones"


def test_the_list_has_the_tables_of_the_pinned_forgejo():
    """Made by three new nodes with this image; its tables change only with its version."""
    assert ":15.0.11-rootless" in forge_settings.FORGE_IMAGE, (
        "start a node with the new image, and one that was updated to it, and add both fingerprints"
    )
    assert json.loads(LIST.read_text(encoding="utf-8"))["forge/tables"] == ["ee26764cb3e6e366"]


@pytest.mark.installed_binary
def test_the_built_program_reads_the_accounts_that_this_version_makes(tmp_path):
    """The list that an update writes into the manifest of a kept version, asked of `ragon-rescue` itself."""
    ragon = os.environ.get("RAGON_CANDIDATE_BIN", "")
    if not ragon and os.environ.get("RAGON_RELEASE_GATE") != "1":
        pytest.skip("RAGON_CANDIDATE_BIN names no built ragon")
    rescue = Path(ragon).with_name("ragon-rescue")
    said = subprocess.run(
        [rescue, "--stores"], capture_output=True, text=True, check=True, timeout=30
    )
    known = json.loads(said.stdout)
    path = tmp_path / "accounts.db"
    AccountsStore(path, primary_name="box", audit_sink=lambda _line: None).db.close()
    with closing(sqlite3.connect(path)) as db:
        forms = definitions(db).items()
        assert unlisted(known, forms) == []
        # A newer version's column, and a table of a newer version.
        db.execute("ALTER TABLE people ADD COLUMN later TEXT")
        db.execute("CREATE TABLE later (id TEXT)")
        named = [line.split(":")[0] for line in unlisted(known, definitions(db).items())]
    assert named == ["accounts/later", "accounts/people"]
    assert known["forge/tables"]
    # 0.9.12 reports these two without a form, and refuses an update to a version that lists one.
    assert not {"accounts", "forge"} & known.keys()
