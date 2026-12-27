"""Conservative checks over the complete visible answer."""

import ast
import json
import re
import subprocess
import tempfile
import time
import tokenize
from decimal import Decimal
from io import StringIO
from pathlib import Path
from textwrap import dedent
from typing import Final

FENCE: Final = re.compile(r"^[ \t]*```([^\n]*)\n(.*?)^[ \t]*```[ \t]*(?=\n|$)", re.S | re.M)
CALL: Final = re.compile(r"<tool_call>([^<]+)((?:<arg_key>.*?</arg_value>)*)</tool_call>", re.S)
ARG: Final = re.compile(r"<arg_key>([^<]+)</arg_key><arg_value>([^<]*)</arg_value>")
SAME, DIFFERENT = "SAME", "DIFFERENT"

def plain(text):
    pieces = re.split(r"(```.*?```|`[^`\n]*`)", text, flags=re.S)
    for i in range(0, len(pieces), 2):
        part = re.sub(r"(\*{1,3}|_{1,3})(?=\S)(.+?)(?<=\S)\1", r"\2", pieces[i])
        pieces[i] = re.sub(r"\s+", " ", re.sub(r"(?m)^#{1,6} +", "", part))
    return "".join(pieces).strip()

def tools(text, free):
    if CALL.sub("", text).strip():
        return []
    calls = []
    for match in CALL.finditer(text):
        args = ARG.findall(match[2])
        if ARG.sub("", match[2]) or len(dict(args)) != len(args):
            return []
        calls.append((match[1].strip(), {k: argument(v.strip(), k in free) for k, v in args}))
    return calls

def argument(value, free):
    return Decimal(value) if not free and re.fullmatch(r"[+-]?\d+(?:\.\d+)?", value) else value

def tool_check(old, new, free):
    a, b = (tools(text, free) for text in (old, new))
    if not a or not b or a == b:
        return SAME if a and a == b else None
    names, other = ([name for name, _ in calls] for calls in (a, b))
    if sorted(names) != sorted(other):
        return DIFFERENT
    if names != other or all(call in b for call in a) and all(call in a for call in b):
        return None
    pairs = zip(a, b, strict=True)
    fixed_differs = any(x[k] != y[k] for (_, x), (_, y) in pairs for k in x.keys() & y.keys() if k not in free)
    return DIFFERENT if fixed_differs else None
CHILD: Final = """
import contextlib, io, json, re, resource as r, sqlite3, sys
for limit, cap in ((r.RLIMIT_AS, 128 << 20), (r.RLIMIT_NPROC, 1), (r.RLIMIT_FSIZE, 64 << 10), (r.RLIMIT_CORE, 0)):
    r.setrlimit(limit, (cap, cap))
language, code, name, cases = json.load(sys.stdin)
def run(case):
    if language == 'sql':
        with contextlib.closing(sqlite3.connect(':memory:')) as db:
            db.executescript(case)
            query = db.execute(code)
            return query.fetchall(), [column[0] for column in query.description]
    if language == 'regex':
        m = re.search(code.strip(), case)
        return (m.span(), m.groups()) if m else (None, None)
    scope = {}
    exec(code, scope)
    if name not in scope:
        raise SystemExit(1)
    try:
        return ['value', repr(eval(case, scope))], None
    except Exception as error:
        return ['error', type(error).__name__], str(error)

with contextlib.redirect_stdout(io.StringIO()):
    results = list(map(run, cases))
print(json.dumps(results))
"""
JAIL: Final = """bwrap --unshare-all --unshare-user --disable-userns --cap-drop ALL --die-with-parent
                 --clearenv --ro-bind /usr /usr""".split()
PYTHON: Final = "--size 1048576 --tmpfs /work --chdir /work /usr/bin/python3 -I -B -c".split()

def evaluate(language, code, spec, deadline):
    libs = [a for p in ("/lib", "/lib64") if Path(p).exists() for a in ("--ro-bind", p, p)]
    data = json.dumps([language, code, spec.get("name"), spec["cases"]]).encode()
    with tempfile.TemporaryFile() as output:
        try:
            subprocess.run([*JAIL, *libs, *PYTHON, CHILD], input=data, stdout=output,
                           stderr=subprocess.DEVNULL, timeout=max(0, deadline - time.monotonic()), check=True)
            output.seek(0)
            return list(zip(*json.load(output), strict=True))
        except (OSError, ValueError, subprocess.SubprocessError):
            return None

def python_structure(code):
    tree = ast.parse(code)
    for node in ast.walk(tree):
        if isinstance(node, (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)) and ast.get_docstring(node) is not None:
            del node.body[0]
    comments = [t.string for t in tokenize.generate_tokens(StringIO(code).readline) if t.type == tokenize.COMMENT]
    return ast.dump(tree), comments

def compare_block(language, before, after, spec, deadline):
    if before == after or language != spec["language"]:
        return SAME if before == after else None
    comments_match = True
    if language == "python":
        try:
            (a, ac), (b, bc) = map(python_structure, (before, after))
        except (SyntaxError, tokenize.TokenError, RecursionError, ValueError, MemoryError):
            return None
        comments_match = ac == bc
        if a == b:
            return SAME if comments_match else None
    old, new = (evaluate(language, code, spec, deadline) for code in (before, after))
    if not old or not new:
        return None
    if old[0] != new[0]:
        return DIFFERENT
    return SAME if comments_match and old[1] == new[1] else None

def code_check(old, new, spec):
    a, b = FENCE.findall(old), FENCE.findall(new)
    if [l for l, _ in a] != [l for l, _ in b]:
        return None
    deadline = time.monotonic() + 10
    results = {compare_block(l, dedent(x), dedent(y), spec, deadline) for (l, x), (_, y) in zip(a, b, strict=True)}
    prose = [list(map(plain, FENCE.split(text)[::3])) for text in (old, new)]
    if DIFFERENT in results:
        return DIFFERENT
    return SAME if results == {SAME} and prose[0] == prose[1] else None

def check(old, new, spec):
    kind = spec["kind"]
    if kind == "tool":
        return tool_check(old, new, spec["free"])
    text = plain(new)
    if plain(old) == text or text in spec.get("expect", ()):
        return SAME
    if kind == "value" and not any(re.search(rf"(?<![\w.+-]){re.escape(v)}(?!\w|[.,]\d)", text)
                                   for v in spec["expect"]):
        return DIFFERENT
    return code_check(old, new, spec) if kind == "code" else None
