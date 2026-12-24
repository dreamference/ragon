"""`ragon update` brings every program that a release ships for the system (#1904, #1905, #1768).

The list is `optional_commands` in ragon-rs/src/update.rs. install.sh and the packages have lists of their
own, because they run without it; a program that is only in one of those would stay old in every update.
"""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REQUIRED = {"ragon", "codex-code-mode-host"}


def _text(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def _listed(pattern: str, path: str) -> set[str]:
    found = re.search(pattern, _text(path), re.M)
    assert found, f"{path} no longer lists its programs this way"
    return set(re.findall(r"[a-z][a-z-]+", found.group(1)))


def _updated(constant: str) -> set[str]:
    """A list that a test beside the updater holds against `optional_on`."""
    return _listed(rf"const {constant}: \[&str; \d+\] = \[([^\]]+)\]", "ragon-rs/src/update.rs")


def _packed() -> set[str]:
    script = "scripts/package_ragon.sh"
    return _listed(r"^names=\(([^)]*)\)", script) | _listed(r"^for name in ([a-z][^;]*);", script)


def test_an_update_on_linux_brings_what_install_sh_puts_there():
    added = r'= {} \] && OPTIONAL="\$OPTIONAL ([^"]+)"'
    installed = _listed(r'^OPTIONAL="([^"$]+)"', "install.sh")
    only_linux = _listed(added.format("Linux"), "install.sh")
    only_mac = _listed(added.format("Darwin"), "install.sh")
    assert _updated("LINUX_ONLY") == only_linux
    assert _updated("MAC") == installed | only_mac


def test_an_update_brings_every_program_that_a_unix_client_is_packed_with():
    assert REQUIRED | _updated("MAC") | _updated("LINUX_ONLY") == _packed()


def test_every_program_of_a_mac_client_is_signed():
    signed = _listed(
        r"^for name in (ragon codex-code-mode-host ragon-search [^;]*);",
        "scripts/macos/sign_binaries.sh",
    )
    assert REQUIRED | _updated("MAC") <= signed


def test_an_update_brings_every_program_that_a_windows_client_is_packed_with():
    package = ".github/scripts/package_ragon.py"
    names = ("OPTIONAL", "WINDOWS_REQUIRED", "WINDOWS_ONLY", "WINDOWS_OPTIONAL")
    packed = set().union(*(_listed(rf"^{name} = \(([^)]+)\)", package) for name in names))
    assert packed == _updated("WINDOWS")


def test_the_update_of_a_mac_node_looks_for_the_engine_where_the_release_packs_it():
    packed = re.search(r'^SERVE = "([^"]+)"', _text("scripts/mac_engine_tarball.py"), re.M)
    looked_for = re.search(
        r'const ENGINE_BIN: &str = "([^"]+)"', _text("ragon-rs/src/mac_engine.rs")
    )
    assert packed and looked_for and packed.group(1) == looked_for.group(1)
