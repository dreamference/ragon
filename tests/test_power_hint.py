"""The power-loss hint says one sentence in `ragon doctor` and in both node installers."""

from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SENTENCE = (
    'for the node to return after a power loss, set "Restore on AC power loss" / '
    '"Power on after power failure" in the PC\'s firmware; Ragon cannot set it'
)


def test_the_windows_node_summary_says_it_once() -> None:
    script = (ROOT / "install.ps1").read_text(encoding="utf-8")
    said = "Say 'Power: " + SENTENCE.replace("'", "''") + ".'"
    assert script.count(said) == 1
    # In the node's final summary, before the client's closing lines.
    assert (
        script.index('update   (elevated; it updates the client and the node)"')
        < script.index(said)
        < script.index('Say "Done. Ragon $Tag is in $InstallDir."')
    )


def test_doctor_and_the_linux_installer_say_the_same_sentence() -> None:
    rust = (ROOT / "ragon-rs/src/power_hint.rs").read_text(encoding="utf-8")
    literal = rust[rust.index('= "for the node') + 3 : rust.index('cannot set it";')]
    assert literal.replace("\\\n", "").replace('\\"', '"') + "cannot set it" == SENTENCE
    shell = (ROOT / "install.sh").read_text(encoding="utf-8")
    assert shell.replace('\\"', '"').count(SENTENCE) == 1
