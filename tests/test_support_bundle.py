"""T37 support bundle tests: planted secrets scrubbed, fail-closed gates, and download-only delivery."""

from __future__ import annotations

import hashlib
import io
import json
import subprocess
import tarfile
import tomllib
from pathlib import Path
from typing import Final

import pytest

from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.config.log_field import LogField
from dreamference.config.log_line_formatter import LogLineFormatter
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
    "SampleS1ParenSuffixTok998877",
    "SampleS1IndexSuffixTok998877",
    "SampleS2TomlMultilineApiKey998877",
    "SampleS2TomlAdminTokens998877",
    "SampleO4TomlQuotedDotted998877",
    "SampleS2WholeJsonArrayTok998877",
    "SampleS2BrokenJsonFileTok998877",
    "SampleS2LogMultilineListTok998877",
    "SampleS2PrettyFragmentTok998877",
    "SampleO3RustOkTok998877",
    "SampleO3ApiKeyWrapTok998877",
    "SampleO3BoxNewTok998877",
    "SampleO3VecMacroTok998877",
    "SampleB1QuotedFieldLogTok998877",
    "SampleB1FormattedLogTok998877",
    "SampleB2RemotesMirrorTok998877",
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
        "\n[ credentials ]\n"
        'value = "SampleTomlPaddedAuthTableTok998877"\n'
        "\n[ server . secrets ]\n"
        'v = "SampleTomlPaddedDottedSecretsTok998877"\n'
        "\n[server]\n"
        'api_keys = [\n  "SampleS2TomlMultilineApiKey998877",\n]\n'
        'admin_tokens = [\n  "SampleS2TomlAdminTokens998877",\n]\n'
        '"auth".value = "SampleO4TomlQuotedDotted998877"\n'
        "\n[[remotes]]\n"
        'mirrors = [{ token = "SampleB2RemotesMirrorTok998877", url = "https://mirror.example" }]\n',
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
        + "clientSecret=SampleS1ParenSuffixTok998877(x)\n"
        + "sessionToken: SampleS1IndexSuffixTok998877[0]\n"
        + 'tokens = [\n  "SampleS2LogMultilineListTok998877",\n]\n'
        + 'token: Ok("SampleO3RustOkTok998877")\n'
        + 'api_key: ApiKey("SampleO3ApiKeyWrapTok998877")\n'
        + 'token: Box::new("SampleO3BoxNewTok998877")\n'
        + 'token = vec!["SampleO3VecMacroTok998877"]\n'
        + f"body={LogLineFormatter.quote(json.dumps({'accessToken': 'SampleB1QuotedFieldLogTok998877', 'n': 1}))}\n"
        + LogLineFormatter.format(
            1700000000.0,
            "web",
            2,
            "request",
            (
                LogField(
                    "quoted",
                    "body",
                    json.dumps({"accessToken": "SampleB1FormattedLogTok998877", "n": 1}),
                ),
            ),
            LogRedactor.for_machine(),
        )
        + "\n"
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
    (state_logs / "service-status.json").write_text(
        '{\n  "api_keys": [\n    "SampleS2WholeJsonArrayTok998877"\n  ],\n  "session_count": 6\n}\n',
        encoding="utf-8",
    )
    (state_logs / "broken-status.json").write_text(
        '{\n  "tokens": [\n    "SampleS2BrokenJsonFileTok998877"\n',
        encoding="utf-8",
    )
    (state_logs / "pretty-cut.log").write_text(
        '"tokens": [\n  "SampleS2PrettyFragmentTok998877"\n',
        encoding="utf-8",
    )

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
        assert "logs/state/logs/service-status.json" in names
        assert "logs/state/logs/broken-status.json" in names
        assert "logs/state/logs/pretty-cut.log" in names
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
    assert "Config { token: [secret]" in joined_archive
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
        "SampleE2ETomlS2AdminTokensTok5",
        "SampleE2ETomlO4QuotedDottedTok6",
    )
    (cfg_dir / "config.toml").write_text(
        f'[secret]\nvalue = "{planted_toml_tokens[0]}"\n\n'
        f'[key]\npath = "{planted_toml_tokens[1]}"\n\n'
        f'[ auth ]\nvalue = "{planted_toml_tokens[2]}"\n\n'
        f'[ server . secrets ]\nv = "{planted_toml_tokens[3]}"\n\n'
        f'[server]\nadmin_tokens = [\n  "{planted_toml_tokens[4]}",\n]\n'
        f'"auth".value = "{planted_toml_tokens[5]}"\n',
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

    parsed_scrubbed = tomllib.loads(scrubbed_toml)
    assert parsed_scrubbed["server"]["admin_tokens"] == ["[secret]"]
    for tok in planted_toml_tokens:
        assert tok not in scrubbed_toml

    # Unparseable config.toml ships as a single [secret] line and never leaks raw text.
    (cfg_dir / "config.toml").write_text(
        'broken = [\n  "SampleBrokenTomlSecretTok9988"\n', encoding="utf-8"
    )
    broken_out = tmp_path / "out" / "broken-bundle.tar.gz"
    SupportBundle.build_for_job(broken_out, expected_node=NODE_A, home=node_home)
    SupportBundle.verify_archive(broken_out)
    with tarfile.open(broken_out, mode="r:gz") as archive:
        broken_member = archive.extractfile("config/config.toml")
        assert broken_member is not None
        assert broken_member.read().decode("utf-8") == "[secret]\n"

    # Tampered archive with unredacted S2 TOML or broken JSON is rejected by verify_archive.
    tampered_toml = tmp_path / "tampered-toml.tar.gz"
    _build_single_member_archive(
        tampered_toml, "config/config.toml", '[server]\napi_keys = [\n  "UnredactedS2Toml",\n]\n'
    )
    with pytest.raises(SupportBundleError):
        SupportBundle.verify_archive(tampered_toml)

    tampered_json = tmp_path / "tampered-json.tar.gz"
    _build_single_member_archive(
        tampered_json, "logs/state/broken.json", '{\n  "tokens": [\n    "UnredactedBrokenJson"\n'
    )
    with pytest.raises(SupportBundleError):
        SupportBundle.verify_archive(tampered_json)


ROUND3_TABLE_CASES: Final[tuple[tuple[str, str, str, bool], ...]] = (
    (
        "B1_escaped_quote_level1_bare",
        r"msg={\"accessToken\":\"SampleTblB1Esc1\"} done",
        "SampleTblB1Esc1",
        False,
    ),
    (
        "B1_escaped_quote_level1_formatter",
        f"body={LogLineFormatter.quote(json.dumps({'token': 'SampleTblB1Quote1', 'n': 1}))}",
        "SampleTblB1Quote1",
        False,
    ),
    (
        "B1_escaped_quote_level2",
        r'msg="\"{\\\"accessToken\\\": \\\"SampleTblB1Esc2\\\"}\""',
        "SampleTblB1Esc2",
        False,
    ),
    (
        "B1_escaped_quote_unicode_level2",
        r'msg="\"{\\\"access\\\\u0054oken\\\": \\\"SampleTblB1Uni2\\\"}\""',
        "SampleTblB1Uni2",
        False,
    ),
    (
        "B2_nested_aot_inline_table",
        '[[remotes]]\nmirrors = [{ token = "SampleTblB2Mirror", url = "https://m" }]\n',
        "SampleTblB2Mirror",
        True,
    ),
    ("S1_paren_suffix", "clientSecret=SampleTblS1Paren(x)", "SampleTblS1Paren", False),
    ("S1_index_suffix", "sessionToken: SampleTblS1Index[0]", "SampleTblS1Index", False),
    (
        "S2_toml_nonsecret_table_array",
        '[server]\napi_keys = [\n  "SampleTblS2TomlArr",\n]\n',
        "SampleTblS2TomlArr",
        True,
    ),
    (
        "S2_inline_multiline_array",
        'api_keys = ["SampleTblS2Inline1",\n "SampleTblS2Inline2"]\n',
        "SampleTblS2Inline1",
        True,
    ),
    (
        "S2_toplevel_multiline_tokens",
        'tokens = [\n  "SampleTblS2TopArr"\n]\n',
        "SampleTblS2TopArr",
        True,
    ),
    ("S2_yaml_flow_array", 'tokens: [\n  "SampleTblS2YamlArr",\n]\n', "SampleTblS2YamlArr", False),
    (
        "S2_pyrepr_multiline_dict",
        "{'tokens': [\n  'SampleTblS2PyRepr',\n]}",
        "SampleTblS2PyRepr",
        False,
    ),
    (
        "S2_pretty_json_fragment",
        '"tokens": [\n  "SampleTblS2PrettyFrag"',
        "SampleTblS2PrettyFrag",
        False,
    ),
    ("O3_rust_ok", 'token: Ok("SampleTblO3Ok")', "SampleTblO3Ok", False),
    ("O3_apikey_wrapper", 'api_key: ApiKey("SampleTblO3Wrap")', "SampleTblO3Wrap", False),
    ("O3_standalone_ctor", 'logged ApiKey("SampleTblO3Ctor")', "SampleTblO3Ctor", False),
    ("O3_box_new", 'token: Box::new("SampleTblO3Box")', "SampleTblO3Box", False),
    ("O3_vec_macro", 'token = vec!["SampleTblO3Vec"]', "SampleTblO3Vec", False),
    ("O3_indexed_key", 'secrets["gh"] = "SampleTblO3Idx"', "SampleTblO3Idx", False),
    (
        "O4_toml_quoted_dotted",
        '[server]\n"auth".value = "SampleTblO4Dotted"\n',
        "SampleTblO4Dotted",
        True,
    ),
    ("O5_marker_prefix_colon", "token: [host]SampleTblO5Colon", "SampleTblO5Colon", False),
    ("O5_marker_prefix_query", "GET /x?sid=[host]SampleTblO5Query", "SampleTblO5Query", False),
    ("R1_count_string_json", '{"secret_count": "SampleTblR1JsonStr"}', "SampleTblR1JsonStr", False),
    (
        "R1_count_nested_json",
        '{"tokens_in_use": {"v": "SampleTblR1Nested"}}',
        "SampleTblR1Nested",
        False,
    ),
    ("R1_count_assign_str", "secret_count=SampleTblR1Assign", "SampleTblR1Assign", False),
    ("R2_query_first_param", "GET /invite?token=SampleTblR2Q1&a=1", "SampleTblR2Q1", False),
    ("R2_fragment_param", "open /invite#token=SampleTblR2Fragment", "SampleTblR2Fragment", False),
    ("R2_query_second_param", "GET /cb?a=1&access_token=SampleTblR2Q2", "SampleTblR2Q2", False),
    ("R2_matrix_param", "GET /app;jsessionid=SampleTblR2Matrix", "SampleTblR2Matrix", False),
    ("R3_marker_secret_hdr", '[secret]\nvalue = "SampleTblR3Secret"\n', "SampleTblR3Secret", True),
    ("R3_marker_key_hdr", '[key]\npath = "SampleTblR3Key"\n', "SampleTblR3Key", True),
    (
        "R3_chained_secret_hdr",
        '[auth]\n[secret]\nvalue = "SampleTblR3Chain"\n',
        "SampleTblR3Chain",
        True,
    ),
    ("R3_padded_auth_hdr", '[ auth ]\nvalue = "SampleTblR3PadAuth"\n', "SampleTblR3PadAuth", True),
    (
        "R3_padded_array_hdr",
        '[[ secret ]]\nv = "SampleTblR3PadArr"\n',
        "SampleTblR3PadArr",
        True,
    ),
    (
        "R3_padded_dotted_hdr",
        '[ server . secrets ]\nv = "SampleTblR3PadDot"\n',
        "SampleTblR3PadDot",
        True,
    ),
    ("R3_single_quoted_hdr", "['auth']\nv = \"SampleTblR3SQuote\"\n", "SampleTblR3SQuote", True),
    ("R3_double_quoted_hdr", '["auth"]\nv = "SampleTblR3DQuote"\n', "SampleTblR3DQuote", True),
    (
        "N1_five_level_escaped_json",
        json.dumps(
            {
                "msg": json.dumps(
                    {
                        "msg": json.dumps(
                            {"msg": json.dumps({"msg": json.dumps({"token": "SampleTblN1Deep5"})})}
                        )
                    }
                )
            }
        ),
        "SampleTblN1Deep5",
        False,
    ),
    (
        "N1_double_dumped_escaped_key",
        json.dumps(
            {
                "msg": json.dumps(
                    {
                        "msg": json.dumps(
                            {
                                "msg": json.dumps(
                                    '{"msg": "{\\"access\\\\u0054oken\\": \\"SampleTblN1EscKey\\"}"}'
                                )
                            }
                        )
                    }
                )
            }
        ),
        "SampleTblN1EscKey",
        False,
    ),
    ("N2_rust_option_some", 'token: Some("SampleTblN2Some")', "SampleTblN2Some", False),
)


@pytest.mark.parametrize(
    ("case_id", "raw_input", "secret_token", "is_valid_toml"),
    ROUND3_TABLE_CASES,
    ids=[row[0] for row in ROUND3_TABLE_CASES],
)
def test_t37_table_driven_s1_s2_o3_r1_r2_r3_n1_n2(
    case_id: str, raw_input: str, secret_token: str, is_valid_toml: bool
) -> None:
    """Table-driven verification across S1, S2, O3-O5, R1-R3, and N1-N2 shapes."""
    assert case_id
    with pytest.raises(SupportBundleError):
        SupportBundle.verify_clean(raw_input)

    first_pass, first_count = SupportBundle.redact_text(raw_input)
    assert first_count >= 1
    assert secret_token not in first_pass
    SupportBundle.verify_clean(first_pass)
    assert SupportBundle.redact_text(first_pass) == (first_pass, 0)

    if is_valid_toml:
        toml_first, toml_count = SupportBundle.scrub_toml_text(raw_input)
        assert toml_count >= 1
        assert secret_token not in toml_first
        tomllib.loads(toml_first)
        SupportBundle.verify_clean(toml_first)
        assert SupportBundle.scrub_toml_text(toml_first) == (toml_first, 0)


def test_t37_b1_b2_and_recommended_hardening_build_and_privacy(tmp_path: Path) -> None:
    """B1/B2 and A2/A3/A5: quoted log JSON, nested AOT/mixed TOML, deep inputs, and key privacy."""
    node_home = tmp_path / "node-home"
    cfg_dir = node_home / ".config" / "dreamference"
    state_logs = node_home / ".local" / "state" / "dreamference" / "logs"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    state_logs.mkdir(parents=True, exist_ok=True)
    (cfg_dir / "node-id").write_text(f"{NODE_A}\n", encoding="utf-8")
    (cfg_dir / "config.toml").write_text(
        "token_count = inf\nsession_count = nan\n\n"
        "[[remotes]]\n"
        'mirrors = [{ token = "SampleB2BuildMirrorTok", url = "https://m" }]\n'
        'mixed = [{ token = "SampleB2BuildMixedTok", z = 1 }, 2]\n',
        encoding="utf-8",
    )
    b1_line = f"body={LogLineFormatter.quote(json.dumps({'accessToken': 'SampleB1BuildLogTok', 'n': 1}))}\n"
    (state_logs / "w.log").write_text(
        b1_line + "session: opened (pid 5\n" + ("diag_after_unbalanced_ok=1\n" * 80),
        encoding="utf-8",
    )
    (state_logs / "deep.json").write_text(
        '{"a":' * 5000 + '{"token":"SampleA2DeepJsonTok"}' + "}" * 5000,
        encoding="utf-8",
    )

    bundle_out = tmp_path / "out" / "b1b2.tar.gz"
    SupportBundle.build_for_job(bundle_out, expected_node=NODE_A, home=node_home)
    SupportBundle.verify_archive(bundle_out)
    with tarfile.open(bundle_out, mode="r:gz") as archive:
        toml_body = archive.extractfile("config/config.toml")
        w_body = archive.extractfile("logs/state/logs/w.log")
        deep_body = archive.extractfile("logs/state/logs/deep.json")
        assert toml_body is not None and w_body is not None and deep_body is not None
        toml_txt = toml_body.read().decode("utf-8")
        w_txt = w_body.read().decode("utf-8")
        deep_txt = deep_body.read().decode("utf-8")

    assert "https://m" in toml_txt
    assert "diag_after_unbalanced_ok=1" not in w_txt
    assert deep_txt == "[secret]\n"
    for secret in (
        "SampleB2BuildMirrorTok",
        "SampleB2BuildMixedTok",
        "SampleB1BuildLogTok",
        "SampleA2DeepJsonTok",
    ):
        assert secret not in toml_txt and secret not in w_txt and secret not in deep_txt

    tampered_b1 = tmp_path / "tampered-b1.tar.gz"
    _build_single_member_archive(tampered_b1, "logs/state/logs/w.log", b1_line)
    with pytest.raises(SupportBundleError):
        SupportBundle.verify_archive(tampered_b1)

    assert SupportBundle.scrub_toml_text("x = " + "[" * 3000 + '"tok"' + "]" * 3000) == (
        "[secret]\n",
        1,
    )
    assert SupportBundle.scrub_json_text('{"n": ' + ("9" * 5000) + "}") == ("[secret]\n", 1)

    syn_red = LogRedactor(home="/home/user", host="spark-1", user="oper1")
    a3_toml, _ = SupportBundle.scrub_toml_text(
        '[node.spark-1]\n"192.0.2.9" = 1\n"/home/user/x" = "ok"\n', redactor=syn_red
    )
    a3_json, _ = SupportBundle.scrub_json_text(
        '{"spark-1": 1, "oper1": 2, "/home/user/x": 3}', redactor=syn_red
    )
    for ident in ("spark-1", "192.0.2.9", "/home/user", "oper1"):
        assert ident not in a3_toml and ident not in a3_json


def _make_70_token_block(prefix: str) -> tuple[str, tuple[str, ...]]:
    tokens = tuple(f"{prefix}_{idx:02d}" for idx in range(70))
    lines = "\n".join(f'  "{tok}",' for tok in tokens)
    return f"admin_tokens = [\n{lines}\n]\n", tokens


def test_t37_b3_long_secret_containers_scrubbed_in_log_toml_leaf_and_json_leaf(
    tmp_path: Path,
) -> None:
    """B3: 70-line secret containers scrub completely in `.log`, TOML multi-line leaves, and `.json`."""
    node_home = tmp_path / "node-home"
    cfg_dir = node_home / ".config" / "dreamference"
    state_logs = node_home / ".local" / "state" / "dreamference" / "logs"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    state_logs.mkdir(parents=True, exist_ok=True)
    (cfg_dir / "node-id").write_text(f"{NODE_A}\n", encoding="utf-8")

    log_block, log_tokens = _make_70_token_block("SampleB3LogArr70Tok")
    toml_leaf_block, toml_leaf_tokens = _make_70_token_block("SampleB3TomlLeaf70Tok")
    json_leaf_block, json_leaf_tokens = _make_70_token_block("SampleB3JsonLeaf70Tok")
    obj_tokens = tuple(f"SampleB3CredObj70Tok_{idx:02d}" for idx in range(70))
    triple_tokens = tuple(f"SampleB3Triple70Tok_{idx:02d}" for idx in range(70))
    paren_tokens = tuple(f"SampleB3Paren70Tok_{idx:02d}" for idx in range(70))
    sec_tbl_tokens = tuple(f"SampleB3TomlSec70Tok_{idx:02d}" for idx in range(70))

    (cfg_dir / "config.toml").write_text(
        f'note = """\n{toml_leaf_block}"""\n',
        encoding="utf-8",
    )
    (state_logs / "long-leaf.json").write_text(
        json.dumps({"msg": json_leaf_block}) + "\n",
        encoding="utf-8",
    )
    nonsecret_70_lines = (
        "{\n"
        + "".join(f'  "field_{idx:02d}": "safe_nonsecret_70_marker",\n' for idx in range(70))
        + '  "token":\n    "SampleB3NonSecretMapTok"\n'
        + "}\n"
    )
    (state_logs / "long.log").write_text(
        nonsecret_70_lines
        + log_block
        + '"credentials": {\n'
        + "".join(f'  "v_{i:02d}": "{tok}",\n' for i, tok in enumerate(obj_tokens))
        + "}\n"
        + 'private_key = """\n'
        + "".join(f"{tok}\n" for tok in triple_tokens)
        + '"""\n'
        + "password = (\n"
        + "".join(f'  "{tok}",\n' for tok in paren_tokens)
        + ")\n"
        + "[auth]\ntokens = [\n"
        + "".join(f'  "{tok}",\n' for tok in sec_tbl_tokens)
        + "]\n",
        encoding="utf-8",
    )

    bundle_out = tmp_path / "out" / "b3.tar.gz"
    SupportBundle.build_for_job(bundle_out, expected_node=NODE_A, home=node_home)
    SupportBundle.verify_archive(bundle_out)

    parts: list[str] = []
    with tarfile.open(bundle_out, mode="r:gz") as archive:
        for member in archive.getmembers():
            extracted = archive.extractfile(member)
            assert extracted is not None
            parts.append(extracted.read().decode("utf-8"))
    joined = "\n".join(parts)

    assert "safe_nonsecret_70_marker" in joined
    assert "SampleB3NonSecretMapTok" not in joined
    for token_group in (
        log_tokens,
        toml_leaf_tokens,
        json_leaf_tokens,
        obj_tokens,
        triple_tokens,
        paren_tokens,
        sec_tbl_tokens,
    ):
        for tok in token_group:
            assert tok not in joined


def test_binary_fd_readers_preserve_crlf_and_ctrl_z_bytes(tmp_path: Path) -> None:
    payload = b"header\r\n\x1a\x00\r\ntrailer"
    sample = tmp_path / "binary.tar.gz"
    sample.write_bytes(payload)
    assert SupportBundle._read_regular_bytes(sample, len(payload)) == payload
    assert SupportBundle._read_tail_bytes(sample, len(payload)) == (payload, False)


def _build_bundle_members(near: Path, **kwargs: object) -> tuple[list[str], str]:
    out = near.parent / "bundle-out"
    out.mkdir(exist_ok=True)
    destination = out / "bundle.tar.gz"
    SupportBundle.build_for_job(destination, expected_node=NODE_A, **kwargs)  # type: ignore[arg-type]
    names: list[str] = []
    text = ""
    with tarfile.open(destination, "r:gz") as archive:
        for member in archive.getmembers():
            names.append(member.name)
            extracted = archive.extractfile(member)
            assert extracted is not None
            text += extracted.read().decode("utf-8")
    return names, text


@pytest.mark.parametrize(
    ("linked", "planted", "member"),
    [
        (".config", "dreamference/config.toml", "config/config.toml"),
        (".config", "dreamference/node-advertise.json", "config/node-advertise.json"),
        (".config/dreamference/config.toml", "", "config/config.toml"),
        (".local", "state/dreamference/outside.log", "outside.log"),
        (".local/state", "dreamference/outside.log", "outside.log"),
        (".cache", "dreamference/logs/outside.log", "outside.log"),
        (".cache/dreamference", "logs/outside.log", "outside.log"),
    ],
)
def test_bundle_follows_no_link_below_home(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, linked: str, planted: str, member: str
) -> None:
    """A link at any step below home leaves what lies behind it out of the bundle (#2509)."""
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE_A))
    home = Path.home()
    link = home / linked
    outside = tmp_path / "outside"
    target = outside / planted if planted else outside
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text('note = "OUTSIDE_MARKER"\n', encoding="utf-8")
    link.parent.mkdir(parents=True, exist_ok=True)
    assert not link.exists()
    link.symlink_to(outside, target_is_directory=bool(planted))

    names, text = _build_bundle_members(home)

    assert "OUTSIDE_MARKER" not in text
    assert not any(name.endswith(member) for name in names)


def test_bundle_refuses_a_record_behind_a_linked_ragon_home(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """A linked `.ragon` is refused like a linked record folder (#2509)."""
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE_A))
    home = Path.home()
    outside = tmp_path / "outside"
    (outside / "content-debug").mkdir(parents=True)
    name = "1766620800000-0123abcd"
    (outside / "content-debug" / f"{name}.jsonl").write_text('{"text": "OUTSIDE_MARKER"}\n')
    assert not (home / ".ragon").exists()
    (home / ".ragon").symlink_to(outside, target_is_directory=True)

    with pytest.raises(SupportBundleError, match="No content-debug record"):
        _build_bundle_members(home, home=None, content_records=[name])


def test_bundle_still_reads_a_home_that_lies_behind_a_link(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Only the steps below home count: the home folder itself may be a link (#2509)."""
    real = tmp_path / "real-home"
    cfg = real / ".config" / "dreamference"
    cfg.mkdir(parents=True)
    (cfg / "node-id").write_text(f"{NODE_A}\n", encoding="utf-8")
    (cfg / "config.toml").write_text('note = "INSIDE_MARKER"\n', encoding="utf-8")
    home = tmp_path / "linked-home"
    home.symlink_to(real, target_is_directory=True)

    _names, text = _build_bundle_members(home, home=home)

    assert "INSIDE_MARKER" in text


@pytest.mark.parametrize("prefix", ["", "event: "])
def test_redacted_json_log_with_lone_surrogate_is_encodable(
    monkeypatch: pytest.MonkeyPatch, prefix: str
) -> None:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE_A))
    home = Path.home()
    logs = home / ".local" / "state" / "dreamference" / "logs"
    logs.mkdir(parents=True)
    (logs / "server.log").write_text(
        prefix + r'{"message":"\ud800 café","api_key":"fixture-value"}' + "\n",
        encoding="utf-8",
    )

    names, text = _build_bundle_members(home)

    assert "logs/state/logs/server.log" in names
    assert r"\ud800 café" in text
    assert '"api_key": "[secret]"' in text
    assert "fixture-value" not in text


def test_diag_redacts_truncated_certificate_log(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE_A))
    home = Path.home()
    logs = home / ".local" / "state" / "dreamference" / "logs"
    logs.mkdir(parents=True)
    (logs / "server.log").write_text(
        "service online\n-----BEGIN CERTIFICATE-----\nfixture-certificate-fragment\n",
        encoding="utf-8",
    )

    names, text = _build_bundle_members(home)

    assert "logs/state/logs/server.log" in names
    assert "service online" in text
    assert "BEGIN CERTIFICATE" not in text
    assert "fixture-certificate-fragment" not in text


@pytest.mark.parametrize(
    ("limit", "cap"), [("MAX_TOTAL_RAW_BYTES", 16 * 1024), ("MAX_ARCHIVE_ENTRIES", 7)]
)
def test_job_history_cannot_displace_component_logs(
    monkeypatch: pytest.MonkeyPatch, limit: str, cap: int
) -> None:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE_A))
    monkeypatch.setattr(f"dreamference.hardware.support_bundle.{limit}", cap)
    home = Path.home()
    state = home / ".local" / "state" / "dreamference"
    for job in range(6):
        history = state / "admin-jobs" / str(job) / "log.txt"
        history.parent.mkdir(parents=True)
        history.write_text("completed old job\n" * 250, encoding="utf-8")
    # Use the cache root to exercise priority across the two discovery roots.
    cache = home / ".cache" / "dreamference" / "logs"
    cache.mkdir(parents=True)
    (cache / "web.log").write_text("current component diagnostic\n", encoding="utf-8")

    names, text = _build_bundle_members(home)

    assert "logs/cache/web.log" in names
    assert "current component diagnostic" in text
    assert "log-collection.json" in names
    assert '"limits_reached": true' in text


@pytest.mark.parametrize("telemetry", [True, False], ids=["switch-on", "switch-off"])
def test_bundle_leaves_out_retained_telemetry(
    monkeypatch: pytest.MonkeyPatch, telemetry: bool
) -> None:
    """Stored trace records stay on the node, also those kept from before the switch went off."""
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE_A))
    home = Path.home()
    codex_home = home / ".ragon"
    codex_home.mkdir(parents=True, exist_ok=True)
    (codex_home / "config.toml").write_text(
        f"[features]\ntelemetry = {str(telemetry).lower()}\n", encoding="utf-8"
    )
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    logs = home / ".local" / "state" / "dreamference" / "logs"
    segments = (
        "otlp/traces-1767139200000-1.jsonl",
        "otlp/logs-1767139200000-2.jsonl",
        "traces/traces-1767139200000-3.jsonl",
        "traces/web.log",
        "web.log",
    )
    cache = home / ".cache" / "dreamference" / "logs"
    for root in (logs, cache):
        for segment in segments:
            record = root / "telemetry" / segment
            record.parent.mkdir(parents=True, exist_ok=True)
            record.write_text('{"name":"retained-telemetry-span"}\n', encoding="utf-8")
        # A second name of a stored record, outside the telemetry folder.
        (root / "kept.log").hardlink_to(root / "telemetry" / segments[0])
        (root / "kept.jsonl").hardlink_to(root / "telemetry" / segments[2])
    (logs / "web.log").write_text("2026-12-31T05:00:00Z INFO web started\n", encoding="utf-8")

    names, text = _build_bundle_members(home)

    assert any(name.endswith("web.log") for name in names), names
    assert not [name for name in names if "telemetry" in name.split("/")]
    assert "retained-telemetry-span" not in text
