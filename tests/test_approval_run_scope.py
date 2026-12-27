from pathlib import Path

RUNS = Path(__file__).resolve().parents[1] / "runs"


def header_fields(name):
    fields = {}
    for line in (RUNS / name).read_text(encoding="utf-8-sig").splitlines():
        if line.strip() and not line.lstrip().startswith("#"):
            break
        for field in line.split():
            key, sep, value = field.partition("=")
            if sep and key in {"scope", "platform"}:
                assert fields.setdefault(key, value) == value, (name, field)
    return fields


def test_approval_run_scripts_require_each_platform():
    for name, platforms in (("3802.sh", {"linux", "mac"}), ("3802.ps1", {"windows"})):
        fields = header_fields(name)
        assert fields.get("scope", "platform-specific") == "platform-specific", name
        assert sorted(fields["platform"].split(",")) == sorted(platforms), name


if __name__ == "__main__":
    test_approval_run_scripts_require_each_platform()
