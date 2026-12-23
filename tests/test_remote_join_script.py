"""Unit tests for the remote join script builder."""

import base64
import re

from dreamference.remote.remote_join_script import ALIAS, SCRIPT, RemoteJoinScript
from dreamference.remote.remote_settings import CLIENT_ARCHIVES, NETBIRD_VERSION

BUNDLE = {
    "management_url": "https://mgmt.example.invalid:443",
    "setup_key": "KEY-1234",
    "overlay_name": "node-a.example.invalid",
}


def test_script_fills_every_placeholder() -> None:
    text = RemoteJoinScript.script(BUNDLE)
    assert not re.search(r"@[A-Z_0-9]+@", text.replace("@ARCH@", ""))
    assert "MGMT=https://mgmt.example.invalid:443" in text
    assert "KEY=KEY-1234" in text
    assert f"VERSION={NETBIRD_VERSION}" in text
    assert f"SSH_ALIAS={ALIAS}" in text
    assert CLIENT_ARCHIVES["amd64"] in text
    assert CLIENT_ARCHIVES["arm64"] in text


def test_without_ca_the_block_is_a_noop() -> None:
    text = RemoteJoinScript.script(BUNDLE)
    assert "\n:\n" in text
    assert "ca.crt" not in text


def test_with_ca_the_block_installs_it() -> None:
    text = RemoteJoinScript.script({**BUNDLE, "ca": "-----BEGIN CERT-----"})
    assert "ca.crt" in text
    assert "update-ca-certificates" in text
    assert "'-----BEGIN CERT-----'" in text


def test_bundle_netbird_version_overrides_default() -> None:
    text = RemoteJoinScript.script({**BUNDLE, "netbird_version": "9.9.9"})
    assert "VERSION=9.9.9" in text


def test_peer_and_ssh_user_are_quoted() -> None:
    text = RemoteJoinScript.script(BUNDLE, peer="a b", ssh_user="o'neil")
    assert "PEER='a b'" in text
    assert "SSH_USER='o'\"'\"'neil'" in text
    assert "PEER=''" in RemoteJoinScript.script(BUNDLE)


def test_value_holding_a_placeholder_is_not_substituted() -> None:
    text = RemoteJoinScript.script({**BUNDLE, "setup_key": "@PEER@"})
    assert "KEY=@PEER@\n" in text


def test_script_template_has_no_trace_and_uses_key_file() -> None:
    assert "set -x" not in SCRIPT
    assert "--setup-key-file" in SCRIPT


def test_one_line_decodes_to_wrapped_script() -> None:
    text = RemoteJoinScript.script(BUNDLE)
    line = RemoteJoinScript.one_line(text)
    assert line.startswith(" printf %s '")
    assert line.endswith("' | base64 -d | sudo bash -s")
    encoded = line.split("'")[1]
    decoded = base64.b64decode(encoded).decode()
    assert decoded.startswith("join_main() {\n")
    assert decoded.endswith("\n}\njoin_main\n")
    assert text.rstrip() in decoded


def test_one_line_hides_key_from_arguments() -> None:
    line = RemoteJoinScript.one_line(RemoteJoinScript.script(BUNDLE))
    assert "KEY-1234" not in line
    assert "\n" not in line


def test_script_fails_when_management_never_connects() -> None:
    """The join waits for management to show connected (spec §4.5) and does not claim success if it does not."""
    text = RemoteJoinScript.script(BUNDLE)
    wait = text.index("Management: Connected")
    failure = text.index("exit 1", wait)
    assert text.index("connected=1", wait - 200) < failure < text.index("Joined the overlay")
