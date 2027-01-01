"""Check the team bot script on the project's minimum Python version."""

import io
import sys
import tokenize
from pathlib import Path


def test_as_team_compiles():
    script = Path(__file__).resolve().parents[1] / "scripts" / "as_team.py"
    source = script.read_bytes()
    compile(source, str(script), "exec")
    if sys.version_info < (3, 12):
        return
    # 3.12 accepts a line break inside a one-quote f-string; 3.11 does not.
    starts = []
    for token in tokenize.tokenize(io.BytesIO(source).readline):
        if token.type == tokenize.FSTRING_START:
            starts.append(token)
        elif token.type == tokenize.FSTRING_END:
            start = starts.pop()
            if not start.string.endswith(('"""', "'''")):
                assert start.start[0] == token.end[0], f"line {start.start[0]}"
