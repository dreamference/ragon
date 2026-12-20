"""SQLite context storage: schema, FTS search, and the plain-row embedding round trip."""

import sqlite3
from pathlib import Path

import numpy as np

from dreamference.context_engine.sqlite_context_storage import SQLiteContextStorage


def test_init_db_creates_all_tables(tmp_path: Path) -> None:
    conn = SQLiteContextStorage(tmp_path / "context.db").init_db()
    try:
        names = {row[0] for row in conn.execute("SELECT name FROM sqlite_master")}
    finally:
        conn.close()
    assert {"files", "symbols", "embeddings"} <= names


def test_search_fts_maps_rank_into_zero_to_two(tmp_path: Path) -> None:
    storage = SQLiteContextStorage(tmp_path / "context.db")
    conn = storage.init_db()
    with conn:
        conn.executemany(
            "INSERT INTO fts_context (rel_path, content) VALUES (?, ?)",
            [("node-a/a.py", "alpha alpha"), ("node-a/b.py", "alpha")],
        )
    conn.close()
    scores = storage.search_fts(["alpha"], top_k=1)
    assert set(scores) == {"node-a/a.py", "node-a/b.py"}
    assert all(0.0 < score < 2.0 for score in scores.values())
    assert scores["node-a/a.py"] > scores["node-a/b.py"]


def test_search_fts_handles_missing_db_and_empty_query(tmp_path: Path) -> None:
    storage = SQLiteContextStorage(tmp_path / "absent.db")
    assert storage.search_fts(["alpha"], top_k=1) == {}
    conn = storage.init_db()
    conn.close()
    assert storage.search_fts(["", " ", "-"], top_k=1) == {}


def test_embeddings_round_trip_and_replacement(tmp_path: Path) -> None:
    storage = SQLiteContextStorage(tmp_path / "context.db")
    assert storage.load_embeddings() == {}
    first = {"node-a/a.py": np.array([1.0, 2.0], dtype=np.float32)}
    storage.store_embeddings(first)
    loaded = storage.load_embeddings()
    assert set(loaded) == {"node-a/a.py"}
    np.testing.assert_array_equal(loaded["node-a/a.py"], np.array([1.0, 2.0], dtype=np.float32))
    # Storing again replaces the whole table, keyed by path.
    storage.store_embeddings({"node-a/b.py": np.array([3.0], dtype=np.float32)})
    reloaded = storage.load_embeddings()
    assert set(reloaded) == {"node-a/b.py"}
    np.testing.assert_array_equal(reloaded["node-a/b.py"], np.array([3.0], dtype=np.float32))


def test_load_embeddings_without_table_and_missing_db(tmp_path: Path) -> None:
    assert SQLiteContextStorage(tmp_path / "absent.db").load_embeddings() == {}
    db = tmp_path / "old.db"
    conn = sqlite3.connect(db)
    with conn:
        conn.execute("CREATE TABLE files (rel_path TEXT PRIMARY KEY);")
    conn.close()
    assert SQLiteContextStorage(db).load_embeddings() == {}
