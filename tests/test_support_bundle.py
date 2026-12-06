"""T37 support bundle tests: planted secrets scrubbed, fail-closed gates, and download-only delivery."""

from __future__ import annotations

import hashlib
import io
import json
import subprocess
import tarfile
from pathlib import Path
from typing import Final

import pytest

from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.config.log_redactor import LogRedactor
from dreamference.forge.forge_phone import ForgePhone
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.hardware.support_bundle import MAX_FILE_BYTES, SupportBundle
from dreamference.hardware.support_bundle_error import SupportBundleError
from dreamference.node.node_identity import NodeIdentity

NODE_A: Final[str] = "node-alpha"
NODE_B: Final[str] = "node-beta"
ADMIN_ANA: Final[dict[str, str]] = {"id": "u-ana", "username": "ana"}
ADMIN_BOB: Final[dict[str, str]] = {"id": "u-bob", "username": "bob"}
REQ_KEY_1: Final[str] = "a" * 64
REQ_KEY_2: Final[str] = "b" * 64

PLANTED_SECRETS: Final[tuple[str, ...]] = (
    "sk-ragon-SampleRagonKeyValue9876543210",
    "sk-proj-SampleOpenAiSecretKey1234567890",
    "ghp_SampleGitHubPatToken1234567890abcdef",
    "hf_SampleHuggingFaceToken1234567890abcdef",
    "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJzYW1wbGUtdXNlciJ9.c2FtcGxlLXNpZ25hdHVyZQ",
    "AGE-SECRET-KEY-1SAMPLESECRETKEYVALUE1234567890ABCDEF",
    "$argon2id$v=19$m=65536,t=3,p=4$c2FtcGxlc2FsdA$c2FtcGxlaGFzaHZhbHVl",
    "$2b$12$SampleBcryptHashValue12345678901234567890123456",
    "SampleBearerSecret9988776655",
    "SampleCookieSecret9988776655",
    "SampleHeaderApiKey9988776655",
    "SampleTomlApiKey9988776655",
    "SampleBotTokenLiteral99887766",
    "SamplePassphraseLiteral998877",
    "SampleTomlAuthTableValue998877",
    "SampleUrlPass998877",
    "SampleQueryToken998877",
    "SampleForgeMirrorSecret998877",
    "SamplePrivateRsaBodyLine9988776655",
    "SampleOpenSshBodyLine9988776655",
    "SampleAdminKeyHashVerifier99887766554433221100",
    "SampleCamelAccessToken99887766",
    "SampleCamelClientSecret99887766",
    "SampleCamelRefreshToken99887766",
    "SampleCamelKeyHash99887766",
    "SampleCamelSessionToken99887766",
    "SampleSessionPairSecret99887766",
    "SampleSidPairSecret99887766",
    "SamplePwPairSecret99887766",
    "SampleNestedJsonTokenVal99887766",
    "SampleNestedJsonListVal99887766",
    "SampleEscapedJsonKeyVal99887766",
    "SampleBackslashJsonKeyVal99887766",
    "SampleYamlSecretsListOne99887766",
    "SampleYamlSecretsListTwo99887766",
    "SampleTelegramBotPathTok99887766",
    "SampleMidCutSecretHead99887766",
    "SampleMidCutSecretTail99887766",
    "SampleMidCutPemFragment99887766",
    "SampleSecretCountStringTok99887766",
    "SampleApiKeyCountStringTok99887766",
    "SampleTokensInUseNestedTok99887766",
    "SampleSecretCountAssignTok99887766",
    "SampleInviteQueryRawTok99887766",
    "SampleInviteLoggedTok99887766",
    "SampleAccessQuerySecondTok99887766",
    "SampleSessionQueryTok99887766",
    "SampleJsessionMatrixTok99887766",
    "SampleEscapedEmbeddedJsonTok99887766",
    "SampleRustOptionSomeTok99887766",
    "SampleTomlMarkerSecretTableTok998877",
    "SampleTomlMarkerKeyTableTok998877",
    "SampleTomlPaddedAuthTableTok998877",
    "SampleTomlPaddedDottedSecretsTok998877",
    "SampleFourLevelEscapedJsonTok99887766",
)
OVERSIZED_TAIL_SENTINEL: Final[str] = "OVERSIZED_LOG_TAIL_SENTINEL_OK"


class FakeSystemd:
    """In-memory systemd stand-in so `AdminJobs.start` never invokes a real unit manager."""

    def __init__(self) -> None:
        """Track started unit names in memory."""
        self.active: set[str] = set()

    def install(self, monkeypatch: pytest.MonkeyPatch) -> None:
        """Patch `AdminJobs.systemctl` onto this fake."""

        def fake_systemctl(_cls: object, arguments: list[str]) -> subprocess.CompletedProcess[str]:
            verb = arguments[0]
            unit = arguments[-1]
            if verb == "start":
                self.active.add(unit)
            elif verb == "stop":
                self.active.discard(unit)
            elif verb == "is-active":
                out = "active\n" if unit in self.active else "inactive\n"
                return subprocess.CompletedProcess(arguments, 0, out, "")
            return subprocess.CompletedProcess(arguments, 0, "", "")

        monkeypatch.setattr(AdminJobs, "systemctl", classmethod(fake_systemctl))


def _seed_node_with_planted_secrets(home: Path, monkeypatch: pytest.MonkeyPatch) -> str:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE_A))
    cfg_dir = home / ".config" / "dreamference"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    (cfg_dir / "node-id").write_text(f"{NODE_A}\n", encoding="utf-8")
    (cfg_dir / "node-advertise.json").write_text(
        json.dumps({"name": "Alpha", "auth": "primary", "primary": None}) + "\n",
        encoding="utf-8",
    )
    (cfg_dir / "config.toml").write_text(
        'model_alias = "qwen3.8-27b-nvfp4-dflash2"\n'
        "session_count = 4\n"
        "sessions_in_use = 2\n"
        'api_key = "SampleTomlApiKey9988776655"\n'
        'bot_token = "SampleBotTokenLiteral99887766"\n'
        'passphrase = "SamplePassphraseLiteral998877"\n'
        "\n[auth]\n"
        'provider_id = "SampleTomlAuthTableValue998877"\n'
        "\n[secret]\n"
        'value = "SampleTomlMarkerSecretTableTok998877"\n'
        "\n[key]\n"
        'path = "SampleTomlMarkerKeyTableTok998877"\n'
        "\n[ auth ]\n"
        'value = "SampleTomlPaddedAuthTableTok998877"\n'
        "\n[ server . secrets ]\n"
        'v = "SampleTomlPaddedDottedSecretsTok998877"\n',
        encoding="utf-8",
    )

    state_root = home / ".local" / "state" / "dreamference"
    state_logs = state_root / "logs"
    state_logs.mkdir(parents=True, exist_ok=True)
    sentinel_line = "DIAGNOSTIC_LOG_SENTINEL_MARKER_OK"
    (state_logs / "server.log").write_text(
        f"2026-12-06T01:00:00Z INFO {sentinel_line}\n"
        "auth=sk-ragon-SampleRagonKeyValue9876543210\n"
        "openai=sk-proj-SampleOpenAiSecretKey1234567890\n"
        "gh=ghp_SampleGitHubPatToken1234567890abcdef\n"
        "hf=hf_SampleHuggingFaceToken1234567890abcdef\n"
        "jwt=eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJzYW1wbGUtdXNlciJ9.c2FtcGxlLXNpZ25hdHVyZQ\n"
        "age=AGE-SECRET-KEY-1SAMPLESECRETKEYVALUE1234567890ABCDEF\n"
        "hash1=$argon2id$v=19$m=65536,t=3,p=4$c2FtcGxlc2FsdA$c2FtcGxlaGFzaHZhbHVl\n"
        "hash2=$2b$12$SampleBcryptHashValue12345678901234567890123456\n"
        "Authorization: Bearer SampleBearerSecret9988776655\n"
        "Cookie: session=SampleCookieSecret9988776655\n"
        "X-API-Key: SampleHeaderApiKey9988776655\n"
        "url=https://sample_user:SampleUrlPass998877@forge.example/repo?access_token=SampleQueryToken998877\n"
        "tg=https://api.telegram.org/bot123456789:SampleTelegramBotPathTok99887766/getUpdates\n"
        'camel_json={"accessToken":"SampleCamelAccessToken99887766",'
        '"keyHash":"SampleCamelKeyHash99887766",'
        '"sessionToken":"SampleCamelSessionToken99887766"}\n'
        "clientSecret=SampleCamelClientSecret99887766\n"
        "refreshToken: SampleCamelRefreshToken99887766\n"
        "session=SampleSessionPairSecret99887766\n"
        "sid=SampleSidPairSecret99887766\n"
        "pw=SamplePwPairSecret99887766\n"
        'nested={"token": {"value": "SampleNestedJsonTokenVal99887766", '
        '"items": ["SampleNestedJsonListVal99887766"]}}\n'
        'escaped={"access\\u0054oken": "SampleEscapedJsonKeyVal99887766", '
        '"api\\_key": "SampleBackslashJsonKeyVal99887766"}\n'
        "secrets:\n"
        "  - SampleYamlSecretsListOne99887766\n"
        '  - "SampleYamlSecretsListTwo99887766"\n'
        'count_secrets={"secret_count":"SampleSecretCountStringTok99887766",'
        '"apiKeyCount":"SampleApiKeyCountStringTok99887766",'
        '"tokens_in_use":{"v":"SampleTokensInUseNestedTok99887766"},'
        '"session_count":4}\n'
        "secret_count=SampleSecretCountAssignTok99887766\n"
        "GET /invite?token=SampleInviteQueryRawTok99887766&a=1\n"
        "GET /cb?a=1&access_token=SampleAccessQuerySecondTok99887766&session=SampleSessionQueryTok99887766\n"
        "GET /app;jsessionid=SampleJsessionMatrixTok99887766\n"
        + LogRedactor.for_machine().redact("GET /invite?token=SampleInviteLoggedTok99887766")
        + "\n"
        + '{"msg":"{\\"accessToken\\":\\"SampleEscapedEmbeddedJsonTok99887766\\"}"}\n'
        + json.dumps(
            {
                "msg": json.dumps(
                    {
                        "msg": json.dumps(
                            {
                                "msg": json.dumps(
                                    {
                                        "msg": json.dumps(
                                            {"token": "SampleFourLevelEscapedJsonTok99887766"}
                                        )
                                    }
                                )
                            }
                        )
                    }
                )
            }
        )
        + "\n"
        + 'Config { token: Some("SampleRustOptionSomeTok99887766"), session_count: Some(3) }\n'
        + "raw_forge=SampleForgeMirrorSecret998877\n"
        "-----BEGIN RSA PRIVATE KEY-----\n"
        "SamplePrivateRsaBodyLine9988776655\n"
        "-----END RSA PRIVATE KEY-----\n"
        "-----BEGIN OPENSSH PRIVATE KEY-----\n"
        "SampleOpenSshBodyLine9988776655\n"
        "-----END OPENSSH PRIVATE KEY-----\n",
        encoding="utf-8",
    )
    _write_oversized_mid_secret_log(state_logs / "oversized.log")

    # Prohibited files that must never enter the archive at all.
    (state_root / "admin-keys.json").write_text(
        json.dumps(
            [
                {
                    "id": "k-1",
                    "username": "ana",
                    "keyHash": "SampleAdminKeyHashVerifier99887766554433221100",
                }
            ]
        )
        + "\n",
        encoding="utf-8",
    )
    ssh_dir = home / ".ssh"
    ssh_dir.mkdir(parents=True, exist_ok=True)
    (ssh_dir / "id_ed25519").write_text("UNTOUCHED_SSH_KEY_FILE\n", encoding="utf-8")
    tls_dir = home / ".local" / "state" / "dreamference" / "tls"
    tls_dir.mkdir(parents=True, exist_ok=True)
    (tls_dir / "server.key").write_text("UNTOUCHED_TLS_KEY_FILE\n", encoding="utf-8")
    (home / ".local" / "state" / "dreamference" / "accounts.db").write_text(
        "UNTOUCHED_ACCOUNTS_DB\n", encoding="utf-8"
    )
    (cfg_dir / "auth.json").write_text('{"secret":"UNTOUCHED_AUTH_JSON"}\n', encoding="utf-8")

    monkeypatch.setattr(
        ForgeSettings,
        "read_secret",
        classmethod(
            lambda cls, name: "SampleForgeMirrorSecret998877" if name == "mirror-token" else ""
        ),
    )
    phone_token = home / ".local" / "state" / "dreamference" / "forge-phone-token"
    phone_token.write_text("", encoding="utf-8")
    monkeypatch.setattr(ForgePhone, "token_path", classmethod(lambda cls: phone_token))
    return sentinel_line


def _write_oversized_mid_secret_log(path: Path) -> None:
    """Create a >256 KiB log where the 256 KiB tail cut lands right inside a secret token."""
    cut_head = b"auth=sk-ragon-SampleMidCutSecretHead99887766_"
    cut_tail = b"SampleMidCutSecretTail99887766\n"
    orphan_pem = b"SampleMidCutPemFragment99887766\n-----END RSA PRIVATE KEY-----\n"
    filler_line = b"2026-12-06T01:00:01Z INFO routine_diagnostic_padding_line=ok\n"
    tail_sentinel = f"2026-12-06T01:00:02Z INFO {OVERSIZED_TAIL_SENTINEL}\n".encode()
    tail_body = cut_tail + orphan_pem + filler_line * 64 + tail_sentinel
    assert len(tail_body) < MAX_FILE_BYTES
    pad_needed = MAX_FILE_BYTES - len(tail_body)
    tail_bytes = (
        cut_tail + orphan_pem + (b"x" * (pad_needed - 1) + b"\n") + filler_line * 64 + tail_sentinel
    )
    assert len(tail_bytes) == MAX_FILE_BYTES
    prefix = b"2026-12-06T00:59:59Z INFO head_before_cut\n" + cut_head
    full_payload = prefix + tail_bytes
    assert len(full_payload) > MAX_FILE_BYTES
    path.write_bytes(full_payload)


def _assert_archive_scrubbed_and_anonymous(
    archive_path: Path, bundle_meta: dict[str, object], sentinel_line: str
) -> None:
    assert archive_path.is_file()
    raw_bytes = archive_path.read_bytes()
    assert hashlib.sha256(raw_bytes).hexdigest() == bundle_meta["sha256"]
    assert len(raw_bytes) == bundle_meta["byteSize"]

    with tarfile.open(fileobj=io.BytesIO(raw_bytes), mode="r:gz") as archive:
        names = archive.getnames()
        assert "versions.json" in names
        assert "host-checks.json" in names
        assert "config/config.toml" in names
        assert "logs/state/logs/server.log" in names
        assert "logs/state/logs/oversized.log" in names
        for forbidden_file in (
            "id_ed25519",
            "server.key",
            "accounts.db",
            "auth.json",
            "admin-keys.json",
        ):
            assert not any(forbidden_file in name for name in names)

        combined_members: list[str] = []
        for member in archive.getmembers():
            assert member.uid == 0
            assert member.gid == 0
            assert member.uname == ""
            assert member.gname == ""
            extracted = archive.extractfile(member)
            assert extracted is not None
            content = extracted.read().decode("utf-8")
            combined_members.append(content)
            for secret in PLANTED_SECRETS:
                assert secret not in content

    joined_archive = "\n".join(combined_members)
    assert sentinel_line in joined_archive
    assert OVERSIZED_TAIL_SENTINEL in joined_archive
    assert "session_count = 4" in joined_archive
    assert "sessions_in_use = 2" in joined_archive
    assert 'Config { token: Some("[secret]"), session_count: Some(3) }' in joined_archive
    SupportBundle.verify_archive(archive_path)
    for forbidden_marker in (
        "UNTOUCHED_SSH_KEY_FILE",
        "UNTOUCHED_TLS_KEY_FILE",
        "UNTOUCHED_ACCOUNTS_DB",
        "UNTOUCHED_AUTH_JSON",
    ):
        assert forbidden_marker not in joined_archive


def test_t37_planted_secrets_absent_and_bundle_offered_as_download_only(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """T37: planted secrets are scrubbed everywhere and bundle contents never enter JSON/logs."""
    home = Path.home()
    systemd = FakeSystemd()
    systemd.install(monkeypatch)
    sentinel_line = _seed_node_with_planted_secrets(home, monkeypatch)

    inline = AdminRunner.run(
        {"action": "diag.bundle", "inputs": {"node": NODE_A}},
        platform="linux",
        airgapped=False,
    )
    assert inline["ok"] is False
    assert inline.get("refused") == "not_long"

    started = AdminRunner.run(
        {
            "op": "job.start",
            "node": NODE_A,
            "action": "diag.bundle",
            "inputs": {"node": NODE_A},
            "admin": ADMIN_ANA,
            "requestKey": REQ_KEY_1,
        },
        platform="linux",
        airgapped=False,
    )
    assert started["ok"] is True
    job_id = str(started["job"])

    assert AdminRunner.execute_job(job_id) == 0
    systemd.active.discard(AdminJobs.unit_name(job_id))

    record = AdminJobs.read(job_id)
    assert record is not None
    assert record["state"] == "done"
    status_reply = AdminRunner.run({"op": "job.status", "job": job_id})
    list_reply = AdminRunner.run({"op": "job.list", "node": NODE_A})
    log_reply = AdminRunner.run({"op": "job.log", "job": job_id, "from": 0})
    bundle_meta = AdminRunner.run(
        {"op": "job.bundle", "job": job_id, "node": NODE_A, "admin": ADMIN_ANA}
    )
    assert bundle_meta["ok"] is True
    assert "bytes" not in bundle_meta
    assert "data" not in bundle_meta
    assert "dataBase64" not in bundle_meta
    assert status_reply["record"]["result"]["fields"]["downloadOnly"] is True
    assert status_reply["record"]["result"]["fields"]["redactedCount"] > 0

    serialized_surfaces = [
        json.dumps(started),
        json.dumps(record),
        json.dumps(status_reply),
        json.dumps(list_reply),
        json.dumps(log_reply),
        json.dumps(bundle_meta),
        AdminJobs.read_log(job_id)[0],
    ]
    for surface in serialized_surfaces:
        assert sentinel_line not in surface
        for secret in PLANTED_SECRETS:
            assert secret not in surface

    _assert_archive_scrubbed_and_anonymous(
        AdminJobs.bundle_path(job_id), bundle_meta, sentinel_line
    )


def test_t37_fail_closed_on_wrong_node_unowned_job_and_redaction_failure(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """T37 fail-closed: wrong node, unowned job, redaction failure, and tampered archive refuse."""
    home = Path.home()
    systemd = FakeSystemd()
    systemd.install(monkeypatch)
    _seed_node_with_planted_secrets(home, monkeypatch)

    # Wrong node at job start refuses without creating a job.
    wrong_start = AdminRunner.run(
        {
            "op": "job.start",
            "node": NODE_A,
            "action": "diag.bundle",
            "inputs": {"node": NODE_B},
            "admin": ADMIN_ANA,
            "requestKey": "c" * 64,
        },
        platform="linux",
        airgapped=False,
    )
    assert wrong_start["ok"] is False
    assert wrong_start.get("refused") in ("inputs", "wrong_node")

    # Start a valid job owned by Ana.
    started = AdminRunner.run(
        {
            "op": "job.start",
            "node": NODE_A,
            "action": "diag.bundle",
            "inputs": {"node": NODE_A},
            "admin": ADMIN_ANA,
            "requestKey": REQ_KEY_1,
        },
        platform="linux",
        airgapped=False,
    )
    assert started["ok"] is True
    job_id = str(started["job"])

    # Before execution finishes, download verification refuses with not_ready.
    premature = AdminRunner.run(
        {"op": "job.bundle", "job": job_id, "node": NODE_A, "admin": ADMIN_ANA}
    )
    assert premature["ok"] is False
    assert premature.get("refused") == "not_ready"

    assert AdminRunner.execute_job(job_id) == 0
    systemd.active.discard(AdminJobs.unit_name(job_id))

    # Wrong node at download verification refuses.
    wrong_node_dl = AdminRunner.run(
        {"op": "job.bundle", "job": job_id, "node": NODE_B, "admin": ADMIN_ANA}
    )
    assert wrong_node_dl["ok"] is False
    assert wrong_node_dl.get("refused") == "wrong_node"

    # Another admin (Bob) requesting Ana's bundle is refused as unowned_job.
    unowned_dl = AdminRunner.run(
        {"op": "job.bundle", "job": job_id, "node": NODE_A, "admin": ADMIN_BOB}
    )
    assert unowned_dl["ok"] is False
    assert unowned_dl.get("refused") == "unowned_job"

    # Tampering with the on-disk archive causes digest check to fail closed.
    bundle_file = AdminJobs.bundle_path(job_id)
    original = bundle_file.read_bytes()
    bundle_file.write_bytes(original + b"tampered")
    tampered_dl = AdminRunner.run(
        {"op": "job.bundle", "job": job_id, "node": NODE_A, "admin": ADMIN_ANA}
    )
    assert tampered_dl["ok"] is False
    assert tampered_dl.get("refused") == "failed"
    bundle_file.write_bytes(original)
    assert (
        AdminRunner.run({"op": "job.bundle", "job": job_id, "node": NODE_A, "admin": ADMIN_ANA})[
            "ok"
        ]
        is True
    )

    # Redaction failure fails closed, deletes any partial archive, and marks the job failed.
    monkeypatch.setattr(
        SupportBundle,
        "redactor_hook",
        staticmethod(lambda _text: "leaked sk-ragon-UnredactedSurvivorSecret123456"),
    )
    failed_start = AdminRunner.run(
        {
            "op": "job.start",
            "node": NODE_A,
            "action": "diag.bundle",
            "inputs": {"node": NODE_A},
            "admin": ADMIN_ANA,
            "requestKey": REQ_KEY_2,
        },
        platform="linux",
        airgapped=False,
    )
    failed_job = str(failed_start["job"])
    assert AdminRunner.execute_job(failed_job) == 1
    systemd.active.discard(AdminJobs.unit_name(failed_job))
    assert not AdminJobs.bundle_path(failed_job).exists()
    failed_record = AdminJobs.read(failed_job)
    assert failed_record is not None and failed_record["state"] == "failed"
    assert "UnredactedSurvivorSecret123456" not in json.dumps(failed_record)
    assert "UnredactedSurvivorSecret123456" not in AdminJobs.read_log(failed_job)[0]

    failed_dl = AdminRunner.run(
        {"op": "job.bundle", "job": failed_job, "node": NODE_A, "admin": ADMIN_ANA}
    )
    assert failed_dl["ok"] is False
    assert failed_dl.get("refused") == "failed"


def _build_single_member_archive(path: Path, member_name: str, content: str) -> None:
    encoded = content.encode("utf-8")
    with tarfile.open(path, mode="w:gz", format=tarfile.PAX_FORMAT) as archive:
        info = tarfile.TarInfo(name=member_name)
        info.size = len(encoded)
        info.mode = 0o600
        info.uid = 0
        info.gid = 0
        info.uname = ""
        info.gname = ""
        info.mtime = 0
        archive.addfile(info, io.BytesIO(encoded))


def test_t37_verify_clean_rejects_surviving_secret_shapes(tmp_path: Path) -> None:
    """Direct unit checks on `SupportBundle.verify_clean`, `verify_archive`, and `redact_text`."""
    unredacted_cases = (
        "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
        "orphanFragment\n-----END RSA PRIVATE KEY-----",
        "Bearer survivor: sk-ragon-SurvivorToken987654321",
        '{"accessToken": "UnredactedCamelAccessToken"}',
        '{"keyHash": "UnredactedAdminKeyHashVerifier"}',
        "clientSecret=UnredactedCamelClientSecret",
        "refreshToken: UnredactedCamelRefreshToken",
        "session=UnredactedSessionCookieVal",
        "pw=UnredactedShortPwVal",
        '{"token": {"value": "UnredactedNestedTokenVal"}}',
        '{"access\\u0054oken": "UnredactedEscapedKeyVal"}',
        "secrets:\n  - UnredactedYamlListItem\n",
        '[auth]\nprovider_val = "UnredactedTomlAuthVal"\n',
        "https://api.telegram.org/bot123456789:UnredactedTelegramBotTok/getUpdates",
        '{"secret_count": "UnredactedSecretCountStr"}',
        '{"apiKeyCount": "UnredactedApiKeyCountStr"}',
        '{"tokens_in_use": {"v": "UnredactedTokensInUseNested"}}',
        "secret_count=UnredactedSecretCountAssign",
        '{"msg": "{\\"accessToken\\": \\"UnredactedEmbeddedJsonTok\\"}"}',
        'token: Some("UnredactedRustSomeTok")',
        '[secret]\nvalue = "UnredactedTomlSecretMarkerVal"\n',
        '[key]\npath = "UnredactedTomlKeyMarkerVal"\n',
        '[auth]\n[secret]\nvalue = "UnredactedTomlAfterAuthVal"\n',
        '[ auth ]\nvalue = "UnredactedTomlPaddedAuthVal"\n',
        '[[ secret ]]\nvalue = "UnredactedTomlArraySecretVal"\n',
        '[ server . secrets ]\nv = "UnredactedTomlPaddedDottedVal"\n',
        "['auth']\nvalue = \"UnredactedTomlSingleQuotedAuthVal\"\n",
        '["auth"]\nvalue = "UnredactedTomlDoubleQuotedAuthVal"\n',
        json.dumps(
            {
                "msg": json.dumps(
                    {
                        "msg": json.dumps(
                            {"msg": json.dumps({"msg": json.dumps({"token": "Unredacted4LvlTok"})})}
                        )
                    }
                )
            }
        ),
    )
    for idx, unredacted in enumerate(unredacted_cases):
        with pytest.raises(SupportBundleError):
            SupportBundle.verify_clean(unredacted)
        bad_archive = tmp_path / f"unredacted-{idx}.tar.gz"
        _build_single_member_archive(bad_archive, "logs/state/sample.log", unredacted)
        with pytest.raises(SupportBundleError):
            SupportBundle.verify_archive(bad_archive)

    denied_member_archive = tmp_path / "admin-keys-member.tar.gz"
    _build_single_member_archive(
        denied_member_archive, "logs/state/admin-keys.json", '{"username": "ana"}\n'
    )
    with pytest.raises(SupportBundleError):
        SupportBundle.verify_archive(denied_member_archive)

    oversized_member_archive = tmp_path / "oversized-member.tar.gz"
    _build_single_member_archive(
        oversized_member_archive,
        "logs/state/oversized.log",
        "safe_line\n" * ((MAX_FILE_BYTES // 10) + 16),
    )
    with pytest.raises(SupportBundleError):
        SupportBundle.verify_archive(oversized_member_archive)

    raw_sample = (
        'password_hash = "$argon2id$v=19$m=65536$abc$def"\n'
        'client_secret: "SampleClientSecret12345"\n'
        'camel = {"accessToken": "SampleDirectAccessTok", "session_count": 7}\n'
        "clientSecret=SampleDirectClientSecret\n"
        "refreshToken: SampleDirectRefreshTok\n"
        "session=SampleDirectSessionVal\n"
        "pw=SampleDirectPwVal\n"
        'nested = {"token": {"value": "SampleDirectNestedVal"}}\n'
        'escaped = {"access\\u0054oken": "SampleDirectEscapedVal"}\n'
        "secrets:\n  - SampleDirectYamlItem\n"
        "tg = https://api.telegram.org/bot987654:SampleDirectTgTok/getUpdates\n"
        "\n[auth]\n"
        'issuer_id = "SampleDirectTomlAuthVal"\n'
    )
    scrubbed, count = SupportBundle.redact_text(raw_sample)
    assert count >= 11
    for secret in (
        "SampleClientSecret12345",
        "$argon2id$",
        "SampleDirectAccessTok",
        "SampleDirectClientSecret",
        "SampleDirectRefreshTok",
        "SampleDirectSessionVal",
        "SampleDirectPwVal",
        "SampleDirectNestedVal",
        "SampleDirectEscapedVal",
        "SampleDirectYamlItem",
        "SampleDirectTgTok",
        "SampleDirectTomlAuthVal",
    ):
        assert secret not in scrubbed
    assert '"session_count": 7' in scrubbed
    SupportBundle.verify_clean(scrubbed)


def test_t37_secret_key_name_camel_escaped_and_safe_counts() -> None:
    """`secret_key_name` matches secret words; numeric counts are spared only by value type."""
    for secret_name in (
        "keyHash",
        "accessToken",
        "clientSecret",
        "refreshToken",
        "sessionToken",
        "APIKey",
        "session",
        "sid",
        "pw",
        "secret_count",
        "apiKeyCount",
        "tokens_in_use",
        "session_count",
        "sessions_in_use",
        r"access\u0054oken",
        r"client\_secret",
        "--access-token",
    ):
        assert SupportBundle.secret_key_name(secret_name) is True
    for safe_name in (
        "redactedCount",
        "entryCount",
        "nodeId",
        "username",
        "model_alias",
    ):
        assert SupportBundle.secret_key_name(safe_name) is False

    # R1: numeric count values stay untouched; string or nested values under count/in_use redact.
    SupportBundle.verify_clean(
        '{"session_count": 4, "apiKeyCount": 2.5, "tokens_in_use": 0}\n'
        "session_count = 4\nsessions_in_use = 2\n"
    )
    r1_scrubbed, r1_count = SupportBundle.redact_text(
        '{"secret_count":"SampleR1TokA","apiKeyCount":"SampleR1TokB",'
        '"tokens_in_use":{"v":"SampleR1TokC"},"session_count":9}\n'
        'secret_count=SampleR1TokD\napiKeyCount="42"\n'
    )
    assert r1_count >= 5
    for tok in ("SampleR1TokA", "SampleR1TokB", "SampleR1TokC", "SampleR1TokD", '"42"'):
        assert tok not in r1_scrubbed
    assert '"session_count": 9' in r1_scrubbed

    # R2: idempotent on own markers and on LogRedactor-produced `?token=[secret]`.
    already_clean = "GET /invite?token=[secret]"
    assert SupportBundle.redact_text(already_clean) == (already_clean, 0)
    SupportBundle.verify_clean(already_clean)
    SupportBundle.verify_clean('GET /invite?token=["[secret]"]')
    assert SupportBundle._redact_structured_pairs('GET /invite?token=["[secret]"]') == (
        'GET /invite?token=["[secret]"]',
        0,
    )
    bracketed_clean, _ = SupportBundle.redact_text('GET /invite?token=["[secret]"]')
    assert SupportBundle.redact_text(bracketed_clean) == (bracketed_clean, 0)

    for query_line in (
        "GET /invite?token=SampleQ1Tok9988&a=1",
        "GET /x?a=1&access_token=SampleQ2Tok9988",
        "GET /x?api_key=SampleQ3Tok9988&key=SampleQ4Tok9988&session=SampleQ5Tok9988",
        "GET /x;jsessionid=SampleQ6Tok9988",
        LogRedactor.for_machine().redact("GET /invite?token=SampleQ7Tok9988"),
        '{"msg":"{\\"accessToken\\":\\"SampleEmbeddedTok9988\\"}"}',
        'State { token: Some("SampleRustSome9988"), auth: Auth { value: "SampleRustStruct9988" } }',
        '{"token": {"value": "SampleTruncatedNested9988"',
        "{'token': {'value': 'SamplePyReprNested9988'}}",
    ):
        first_pass, _ = SupportBundle.redact_text(query_line)
        second_pass, second_count = SupportBundle.redact_text(first_pass)
        assert second_pass == first_pass
        assert second_count == 0
        for marker in (
            "SampleQ1Tok9988",
            "SampleQ2Tok9988",
            "SampleQ3Tok9988",
            "SampleQ4Tok9988",
            "SampleQ5Tok9988",
            "SampleQ6Tok9988",
            "SampleQ7Tok9988",
            "SampleEmbeddedTok9988",
            "SampleRustSome9988",
            "SampleRustStruct9988",
            "SampleTruncatedNested9988",
            "SamplePyReprNested9988",
        ):
            assert marker not in first_pass


def test_t37_build_for_job_scrubs_marker_and_padded_toml_secret_tables(
    tmp_path: Path,
) -> None:
    """R3 end-to-end: marker-named and padded TOML secret tables scrub cleanly in `build_for_job`."""
    node_home = tmp_path / "node-home"
    cfg_dir = node_home / ".config" / "dreamference"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    (cfg_dir / "node-id").write_text(f"{NODE_A}\n", encoding="utf-8")
    (cfg_dir / "node-advertise.json").write_text(
        json.dumps({"name": "Alpha", "auth": "primary", "primary": None}) + "\n",
        encoding="utf-8",
    )
    planted_toml_tokens = (
        "SampleE2ETomlSecretTableTok1",
        "SampleE2ETomlKeyTableTok2",
        "SampleE2ETomlPaddedAuthTok3",
        "SampleE2ETomlPaddedServerSecretsTok4",
    )
    (cfg_dir / "config.toml").write_text(
        f'[secret]\nvalue = "{planted_toml_tokens[0]}"\n\n'
        f'[key]\npath = "{planted_toml_tokens[1]}"\n\n'
        f'[ auth ]\nvalue = "{planted_toml_tokens[2]}"\n\n'
        f'[ server . secrets ]\nv = "{planted_toml_tokens[3]}"\n',
        encoding="utf-8",
    )

    bundle_out = tmp_path / "out" / "bundle.tar.gz"
    meta = SupportBundle.build_for_job(bundle_out, expected_node=NODE_A, home=node_home)
    verified = SupportBundle.verify_archive(bundle_out)
    assert verified["sha256"] == meta["sha256"]

    with tarfile.open(bundle_out, mode="r:gz") as archive:
        extracted = archive.extractfile("config/config.toml")
        assert extracted is not None
        scrubbed_toml = extracted.read().decode("utf-8")

    for tok in planted_toml_tokens:
        assert tok not in scrubbed_toml


def test_t37_r3_n1_n2_redact_text_idempotence_and_unmangled_some() -> None:
    """R3/N1/N2: TOML marker/padded headers, 4+-level escaped JSON, and `Some(...)` converge."""
    deep_four = json.dumps(
        {
            "msg": json.dumps(
                {"msg": json.dumps({"msg": json.dumps({"token": "SampleDeep4JsonTok9988"})})}
            )
        }
    )
    deep_five = json.dumps(
        {
            "msg": json.dumps(
                {
                    "msg": json.dumps(
                        {
                            "msg": json.dumps(
                                {"msg": json.dumps({"token": "SampleDeep5JsonTok9988"})}
                            )
                        }
                    )
                }
            )
        }
    )
    deep_escaped_key = json.dumps(
        {
            "msg": json.dumps(
                {
                    "msg": json.dumps(
                        {
                            "msg": json.dumps(
                                '{"msg": "{\\"access\\\\u0054oken\\": \\"SampleDeepEscKeyTok9988\\"}"}'
                            )
                        }
                    )
                }
            )
        }
    )
    cases: tuple[tuple[str, str], ...] = (
        ('[secret]\nvalue = "SampleIdempSecretHdrTok"\n', "SampleIdempSecretHdrTok"),
        (
            '[auth]\n[secret]\nvalue = "SampleIdempChainedSecretTok"\n',
            "SampleIdempChainedSecretTok",
        ),
        ('[ auth ]\nvalue = "SampleIdempPaddedAuthTok"\n', "SampleIdempPaddedAuthTok"),
        ('[ server . secrets ]\nv = "SampleIdempPaddedDottedTok"\n', "SampleIdempPaddedDottedTok"),
        ('[[ secret ]]\nv = "SampleIdempPaddedArrayTok"\n', "SampleIdempPaddedArrayTok"),
        ("['auth']\nv = \"SampleIdempSingleQuotedTok\"\n", "SampleIdempSingleQuotedTok"),
        ('["auth"]\nv = "SampleIdempDoubleQuotedTok"\n', "SampleIdempDoubleQuotedTok"),
        (deep_four, "SampleDeep4JsonTok9988"),
        (deep_five, "SampleDeep5JsonTok9988"),
        (deep_escaped_key, "SampleDeepEscKeyTok9988"),
        ('token: Some("SampleIdempSomeTok")', "SampleIdempSomeTok"),
    )
    for raw_input, secret_token in cases:
        first_pass, first_count = SupportBundle.redact_text(raw_input)
        assert first_count >= 1
        assert secret_token not in first_pass
        assert SupportBundle.redact_text(first_pass) == (first_pass, 0)
        SupportBundle.verify_clean(first_pass)

    some_scrubbed, some_count = SupportBundle.redact_text('token: Some("SampleCleanSomeTok")')
    assert some_count == 1
    assert some_scrubbed == 'token: Some("[secret]")'
    assert SupportBundle.redact_text(some_scrubbed) == (some_scrubbed, 0)
