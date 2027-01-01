"""Find certificate issuing and ordering sites without running product code."""

import ast
import re
from collections import Counter
from collections.abc import Iterator
from pathlib import Path
from typing import Final

PYTHON_CALLS: Final = {
    "CertificateBuilder": "x509.builder",
    "CertificateRevocationListBuilder": "x509.crl-builder",
    "self_signed": "self_signed",
    "signed_by": "signed_by",
    "new_order": "acme.order",
}
RUST_CALLS: Final = {
    "self_signed": "self_signed",
    "signed_by": "signed_by",
    "generate_simple_self_signed": "generate_simple_self_signed",
    "new_order": "acme.order",
}
SHELL_FUNCTION: Final = re.compile(r"^\s*([\w-]+)\s*\(\)\s*\{")
SHELL_COMMAND: Final = re.compile(r"(?:^|[;&|]\s*)\s*(?:openssl|ca_openssl|lego)\s+([^;&|\n]+)")
POWERSHELL: Final = re.compile(
    r"(?im)^\s*(?:function\s+([\w-]+)|(?:.*?=\s*)?New-SelfSignedCertificate\b)"
)
RUST_TOKEN: Final = re.compile(
    r'//[^\n]*|/\*[\s\S]*?\*/|r(?P<hashes>\#*)"(?s:.*?)"(?P=hashes)'
    r'|"(?:\\[\s\S]|[^"\\])*"|\'(?:(?:\\.)|[^\'\\])\'|[A-Za-z_]\w*|::|[^\s]'
)
RUST_TEST: Final = ("#", "[", "cfg", "(", "test", ")", "]")


def _openssl(words: list[str]) -> str | None:
    if words[:1] == ["ca"] and not {"-revoke", "-updatedb", "-status"}.intersection(words):
        return "openssl.crl" if "-gencrl" in words else "openssl.ca"
    if words[:1] == ["req"] and "-x509" in words:
        return "openssl.req"
    if words[:1] == ["x509"] and {"-CA", "-signkey"}.intersection(words):
        return "openssl.x509"
    return None


def _shell_sites(source: str) -> Iterator[tuple[str, str]]:
    function = "<module>"
    for line in source.replace("\\\n", " ").splitlines():
        if match := SHELL_FUNCTION.match(line):
            function = match[1]
        elif line == "}":
            function = "<module>"
        for command in SHELL_COMMAND.finditer(line):
            words = command[1].split()
            kind = "lego.run" if words[:1] == ["run"] else _openssl(words)
            if kind:
                yield function, kind


def _name(node: ast.expr) -> str:
    if isinstance(node, ast.Attribute):
        return node.attr
    return node.id if isinstance(node, ast.Name) else ""


def _literal(node: ast.AST) -> str:
    return node.value if isinstance(node, ast.Constant) and isinstance(node.value, str) else ""


def _command(node: ast.AST) -> str | None:
    if not isinstance(node, (ast.List, ast.Tuple)):
        return None
    words = [_literal(item) for item in node.elts]
    if words[:1] == ["openssl"]:
        return _openssl(words[1:])
    if words[:2] == ["lego", "run"]:
        return "lego.run"
    return None


def _python_sites(node: ast.AST, scope: tuple[str, ...] = ()) -> Iterator[tuple[str, str]]:
    if isinstance(node, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)):
        scope = (*scope, node.name)
    function = ".".join(scope) or "<module>"
    if kind := _command(node):
        yield function, kind
    if isinstance(node, ast.Call) and (kind := _python_call(node)):
        yield function, kind
    if (
        isinstance(node, ast.Constant)
        and isinstance(node.value, str)
        and node.value.startswith("#!")
    ):
        yield from _shell_sites(node.value)
    for child in ast.iter_child_nodes(node):
        yield from _python_sites(child, scope)


def _management_path(node: ast.AST) -> bool:
    return isinstance(node, ast.JoinedStr) and [
        _literal(part) for part in node.values if isinstance(part, ast.Constant)
    ] == ["/api/users/", "/tokens"]


def _python_call(node: ast.Call) -> str | None:
    name = _name(node.func)
    if (
        name == "_request"
        and any(_management_path(arg) for arg in node.args)
        and any(_literal(arg) == "POST" for arg in node.args)
    ):
        return "management.token"
    if name == "lego_argv" and any(
        _name(arg) == "command"
        or (isinstance(arg, ast.List) and bool(arg.elts) and _literal(arg.elts[0]) == "run")
        for arg in node.args
    ):
        return "lego.run"
    if name == "post" and any(
        isinstance(arg, ast.Subscript) and _literal(arg.slice) == "newOrder" for arg in node.args
    ):
        return "acme.order"
    return PYTHON_CALLS.get(name)


def _rust_tokens(source: str) -> tuple[str, ...]:
    return tuple(
        part.group()
        for part in RUST_TOKEN.finditer(source)
        if not part.group().startswith(("//", "/*"))
    )


def _rust_sites(source: str) -> Iterator[tuple[str, str]]:
    tokens = _rust_tokens(source)
    scopes: list[tuple[str, bool]] = [("<module>", False)]
    pending = scopes[-1]
    for index, token in enumerate(tokens):
        function, test_only = scopes[-1]
        if tokens[index : index + len(RUST_TEST)] == RUST_TEST:
            pending = (function, True)
        elif token == "fn" and tokens[index + 1 : index + 2] and tokens[index + 1].isidentifier():
            pending = (tokens[index + 1], pending[1])
        elif token == "{":
            scopes.append(pending)
        elif token == "}":
            if len(scopes) > 1:
                scopes.pop()
            pending = scopes[-1]
        elif token == ";":
            pending = scopes[-1]
        elif (
            not test_only
            and tokens[index + 1 : index + 2] == ("(",)
            and (kind := _rust_call(tokens, index))
        ):
            yield function, kind


def _rust_openssl(tokens: tuple[str, ...]) -> str | None:
    words = []
    for index, token in enumerate(tokens):
        if token in {";", "output", "status", "spawn"}:
            break
        if token.startswith('"') and tokens[index - 1] in {"(", "[", ","}:
            words.append(token[1:-1])
    return _openssl(words)


def _rust_call(tokens: tuple[str, ...], index: int) -> str | None:
    name = tokens[index]
    args = tokens[index + 2 : index + 14]
    if (
        name == "new"
        and tokens[index - 2 : index] == ("Command", "::")
        and args[:2] == ('"openssl"', ")")
    ):
        return _rust_openssl(tokens[index + 4 :])
    if name == "lego_argv" and ('"run"' in args or args[3:5] == ("&", "command")):
        return "lego.run"
    if name == "call" and '"POST"' in args and '"/api/users/{user_id}/tokens"' in args:
        return "management.token"
    if name in {"new", "builder"} and tokens[index - 2 : index] in {
        ("CertificateBuilder", "::"),
        ("X509", "::"),
    }:
        return "x509.builder"
    return RUST_CALLS.get(name)


def _powershell_sites(source: str) -> Iterator[tuple[str, str]]:
    function = "<module>"
    for match in POWERSHELL.finditer(source):
        if match[1]:
            function = match[1]
        else:
            yield function, "powershell.self_signed"


def issuing_sites(path: Path, source: str) -> set[tuple[str, str, int]]:
    """Return each discovered call as an enclosing function, primitive and occurrence."""
    if path.suffix == ".py":
        sites = _python_sites(ast.parse(source, filename=str(path)))
    elif path.suffix == ".rs":
        sites = _rust_sites(source)
    elif path.suffix == ".ps1":
        sites = _powershell_sites(source)
    else:
        sites = _shell_sites(source)
    counts: Counter[tuple[str, str]] = Counter()
    found = set()
    for function, primitive in sites:
        counts[function, primitive] += 1
        found.add((function, primitive, counts[function, primitive]))
    return found
