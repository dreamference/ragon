"""The launcher's code uses a crate declared for one platform only where that platform is compiled.

`ragon-rs/Cargo.toml` declares some crates under `[target.'cfg(...)'.dependencies]`. A Linux build finds them
from every file, so a use outside a matching `#[cfg]` is seen only by the Windows build, hours later.
"""

import re
import tomllib
from pathlib import Path

LAUNCHER = Path(__file__).parent.parent / "ragon-rs"


def platform_crates() -> set[str]:
    """Ragon's own crates that not every platform's launcher has, by their names in code."""
    manifest = tomllib.loads((LAUNCHER / "Cargo.toml").read_text(encoding="utf-8"))
    names = {name for part in manifest["target"].values() for name in part.get("dependencies", {})}
    return {
        n.replace("-", "_") for n in names - set(manifest["dependencies"]) if n.startswith("ragon-")
    }


def ungated_modules(source: str) -> set[str]:
    """The modules `source` declares with no `#[cfg]` among the attributes above them."""
    found = re.finditer(r"^((?:#\[.*\]\n)*)(?:pub(?:\(crate\))? )?mod (\w+);", source, re.M)
    return {m[2] for m in found if "#[cfg" not in m[1]}


def without_gated_blocks(source: str) -> str:
    """`source` without the modules written out in it (`mod x { ... }`) that have a `#[cfg]` above them."""
    block = re.compile(
        r"^((?:#\[.*\]\n)+)(?:pub(?:\(crate\))? )?mod \w+ \{\n(?:(?!\}).*\n)*\}\n", re.M
    )
    return block.sub(lambda m: "" if "#[cfg" in m[1] else m[0], source)


def test_a_module_written_out_under_a_cfg_is_not_searched():
    gated = "#[cfg(windows)]\nmod platform {\n    use a::b;\n\n    fn f() {\n    }\n}\n"
    open_to_all = gated.replace("#[cfg(windows)]", "#[allow(dead_code)]")
    after = "fn g() {\n    a::c();\n}\n"
    assert without_gated_blocks(gated + after) == after
    assert without_gated_blocks(open_to_all + after) == open_to_all + after


def test_a_crate_of_one_platform_is_used_only_in_modules_with_a_cfg():
    crates = platform_crates()
    assert "ragon_sync" in crates
    root = (LAUNCHER / "src" / "lib.rs").read_text(encoding="utf-8")
    everywhere = ungated_modules(root)
    assert "exec_server" in everywhere and "sync" not in everywhere
    use = re.compile(rf"^(?!\s*//).*\b({'|'.join(sorted(crates))})::", re.M)
    wrong = []
    for name in sorted(everywhere):
        file = LAUNCHER / "src" / f"{name}.rs"
        if not file.exists():
            continue
        source = without_gated_blocks(file.read_text(encoding="utf-8"))
        for match in use.finditer(source):
            before = source[: match.start()].rstrip().rsplit("\n", 1)[-1]
            if "#[cfg" not in before:
                wrong.append(f"{file.name}: {match[0].strip()}")
    assert wrong == []


def test_no_file_opened_only_for_append_is_locked():
    """Windows refuses the lock ("Access is denied"); Linux and macOS grant it."""
    opened = re.compile(
        r"let (?:mut )?(\w+) =[^;]*?OpenOptions::new\(\)([^;]*);(?:(?!\n    \}|\n\}).)*?\b\1\.(?:try_)?lock\(\)",
        re.S,
    )
    seen, wrong = 0, []
    for file in sorted(p for p in LAUNCHER.rglob("*.rs") if p.is_file()):
        for match in opened.finditer(file.read_text(encoding="utf-8")):
            seen += 1
            if "append(true)" in match[2] and not re.search(r"\.(read|write)\(true\)", match[2]):
                wrong.append(f"{file.relative_to(LAUNCHER)}: {match[1]}")
    assert seen >= 3, "the scan finds the locks of the log crate"
    assert wrong == []
