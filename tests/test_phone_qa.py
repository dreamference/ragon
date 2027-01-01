"""Unit tests for the automated phone-emulator and Matrix QA scripts."""

from __future__ import annotations

import base64
import contextlib
import copy
import datetime
import hashlib
import importlib.util
import json
import os
import re
import shlex
import shutil
import socket
import ssl
import subprocess
import sys
import threading
import types
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_QA = REPO_ROOT / "scripts" / "qa"


def _load_module(name: str, path: Path) -> Any:
    """Import a script module from `scripts/qa` without touching global sys.path permanently."""
    inserted = False
    if str(SCRIPTS_QA) not in sys.path:
        sys.path.insert(0, str(SCRIPTS_QA))
        inserted = True
    try:
        spec = importlib.util.spec_from_file_location(name, path)
        assert spec is not None and spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module
    finally:
        if inserted:
            sys.path.remove(str(SCRIPTS_QA))


def test_pairing_and_discovery_path_matching() -> None:
    """Commits touching pairing or discovery paths trigger the real-phone rule."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")

    must_match = (
        "ragon-rs/web/src/qr.rs",
        "ragon-rs/web/src/devices.rs",
        "ragon-rs/web/src/auth.rs",
        "ragon-rs/web/src/cli.rs",
        "ragon-rs/web/src/server.rs",
        "ragon-rs/web/static/pair.html",
        "ragon-rs/web/static/pair.js",
        "ragon-rs/web/static/devices.js",
        "ragon-rs/node-locator/src/lib.rs",
        "ragon-web-rs/src/node_locator.rs",
        "ragon-rs/src/auth/commands.rs",
        "ragon-rs/chat/src/bindings.rs",
        "dreamference/node/node_advertiser.py",
        "dreamference/node/node_browser.py",
        "dreamference/node/node_service_file.py",
        "dreamference/node/node_pairing.py",
        "dreamference/node/pairing_requests.py",
        "dreamference/accounts/accounts_bindings.py",
    )
    for path in must_match:
        assert phone_qa.matches_pairing_or_discovery(path), f"expected match for {path}"

    must_ignore = (
        "dreamference/vllm_server/vllm_server.py",
        "ragon-rs/web/src/ask.rs",
        "docs/messengers.md",
        "scripts/qa/run_phone_qa.py",
    )
    for path in must_ignore:
        assert not phone_qa.matches_pairing_or_discovery(path), f"unexpected match for {path}"


def test_detect_changes_and_result_line_flags_real_phone(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """When git diff reports a pairing/discovery file, result line states 'real phone needed'."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")

    def fake_run(argv: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        assert argv[:3] == ["git", "-C", str(tmp_path)]
        return subprocess.CompletedProcess(
            argv,
            0,
            "docs/index.md\nragon-rs/web/src/qr.rs\nragon-rs/node-locator/src/lib.rs\n",
            "",
        )

    monkeypatch.setattr(phone_qa.subprocess, "run", fake_run)
    touched = phone_qa.detect_pairing_or_discovery_changes(tmp_path, "abc1234")
    assert touched == ["ragon-rs/node-locator/src/lib.rs", "ragon-rs/web/src/qr.rs"]

    results = [
        {
            "node": "mac",
            "engine": "android",
            "ok": True,
            "byName": {"ok": False, "detail": "http-421"},
        },
        {
            "node": "spark",
            "engine": "webkit",
            "ok": True,
            "byName": {"ok": True, "detail": "http-200"},
        },
    ]
    line = phone_qa.format_result_line(results, touched)
    assert line.startswith("PHONE-QA PASS:")
    assert "mac/android:by-addr=pass,by-name=fail(http-421)" in line
    assert "spark/webkit:by-addr=pass,by-name=pass(200)" in line
    assert "real phone needed (ragon-rs/node-locator/src/lib.rs, ragon-rs/web/src/qr.rs)" in line

    clean_line = phone_qa.format_result_line(results, [])
    assert "emulator sufficient" in clean_line
    assert "real phone needed" not in clean_line


def test_secret_masking_hides_codes_tokens_and_passwords() -> None:
    """Credentials, JWTs, API keys, and 8-digit pairing codes are masked."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    sample = (
        "Authorization: Bearer secret-tok "
        "key=sk-ragon-abcdef123456 "
        "jwt=eyJhbGciOi.eyJzdWIiOi.SflKxwRJ "
        "url=http://10.0.0.2:3140/pair?code=87654321 "
        "login=http://10.0.0.2:3140/login?code=a1b2c3d4e5f60718293a4b5c6d7e8f90 "
        '{"password": "my-secret-value", "ownerLoginUrl": "http://10.0.0.2:3140/login?code=deadbeef01234567"}'
    )
    masked = phone_qa.mask(sample)
    assert "secret-tok" not in masked
    assert "sk-ragon-abcdef123456" not in masked
    assert "eyJhbGciOi" not in masked
    assert "87654321" not in masked
    assert "a1b2c3d4e5f60718293a4b5c6d7e8f90" not in masked
    assert "deadbeef01234567" not in masked
    assert "my-secret-value" not in masked


def test_dry_run_and_units_touch_no_machine(
    capsys: pytest.CaptureFixture[str],
    tmp_path: Path,
) -> None:
    """`--dry-run`, `--mark-real-phone`, and `units` run offline without SSH."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    matrix_qa = _load_module("matrix_live_check", SCRIPTS_QA / "matrix_live_check.py")

    stamp = tmp_path / "stamp"
    assert phone_qa.main(["--mark-real-phone", "deadbeef", "--real-phone-stamp", str(stamp)]) == 0
    assert stamp.read_text(encoding="utf-8").strip() == "deadbeef"
    capsys.readouterr()

    rc = phone_qa.main(
        [
            "--dry-run",
            "--node",
            "mac=mac-alias",
            "--node",
            "spark=spark-alias",
            "--repo",
            str(tmp_path),
        ]
    )
    assert rc == 0
    out = capsys.readouterr().out
    assert "DRY-RUN PHONE-QA PASS:" in out

    assert phone_qa.main(["units", "--desktop", "desk", "--node", "mac=mac-alias"]) == 0
    units_out = capsys.readouterr().out
    assert "ragon-phone-qa.service" in units_out
    assert "ragon-phone-qa.timer" in units_out

    assert matrix_qa.main(["--node", "spark-alias", "--dry-run"]) == 0
    mx_out = capsys.readouterr().out
    assert "DRY-RUN MATRIX-QA PASS:" in mx_out


@pytest.mark.parametrize(
    ("body", "verdict"),
    [
        ("MATRIXOK", "MATRIXOK"),
        ("* MATRIXOK", "* MATRIXOK"),
        ("Working on it…", None),
        ("MATR", None),
        ("The answer failed: MATRIXOK was not reached", "The answer failed:"),
        (
            "* \N{BIRD} Ragon is not reachable right now: refused",
            "Ragon is not reachable right now:",
        ),
        ("(Ragon finished without writing an answer.)", "(Ragon finished without writing"),
    ],
)
def test_matrix_live_check_names_the_bridges_error_at_once(body: str, verdict: str | None) -> None:
    """Tracker #6867: an error sentence was waited out for 180 s, or passed when it held the word."""
    matrix_qa = _load_module("matrix_live_check", SCRIPTS_QA / "matrix_live_check.py")
    remote: dict[str, Any] = {"__name__": "remote"}
    exec(matrix_qa.REMOTE_MATRIX_E2E_PY, remote)
    notices = list(matrix_qa.NOTICE_STARTS)
    if verdict is None or "MATRIXOK" in verdict:
        assert remote["answer_in"](body, "matrixok", notices) == verdict
        return
    with pytest.raises(RuntimeError, match="in place of an answer") as said:
        remote["answer_in"](body, "matrixok", notices)
    assert verdict in str(said.value) and "refused" not in str(said.value)


def test_phone_browser_driver_submits_real_pair_form_without_injected_fetch_bypass() -> None:
    """The phone browser driver must click the real /pair form and never fall back to page.evaluate fetch."""
    driver = (SCRIPTS_QA / "phone_browser_drive.mjs").read_text(encoding="utf-8")
    assert 'form[action="/pair"] button[type="submit"]' in driver
    assert "real-form-submit(/pair.js)" in driver
    assert "same-origin-fetch-fallback" not in driver
    assert "page.evaluate" not in driver


def test_phone_browser_driver_waits_for_the_request_the_sign_in_page_really_sends() -> None:
    """The sign-in step waits on the endpoint login.js posts to, not on a path the page never uses."""
    driver = (SCRIPTS_QA / "phone_browser_drive.mjs").read_text(encoding="utf-8")
    login = (REPO_ROOT / "ragon-rs/web/static/login.js").read_text(encoding="utf-8")
    base = re.search(r'var BASE = "([^"]+)"', login)
    assert base and 'post(BASE + "/logins", request)' in login
    assert f'endsWith("{base.group(1)}/logins")' in driver
    assert "/api/auth/session" not in driver


def test_a_windows_node_serves_on_the_port_asked_for() -> None:
    """The node's own firewall rule opens one port; the run can be made to use it."""
    run_phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    template = run_phone_qa.WIN_SERVE_PS
    assert "$port = (__PORTS__ |" in template
    script = run_phone_qa.win_script(template, "rpe-1", "", OPEN_PORT="$false", PORTS="3100")
    assert "$port = (3100 |" in script and "__" not in script
    args = run_phone_qa.build_parser().parse_args(["--windows-port", "3100"])
    assert args.windows_port == 3100


def test_phone_browser_driver_submits_real_pair_and_devices_forms_without_injected_fetch_bypass() -> (
    None
):
    """The phone browser driver must click the real /pair and all 4 /devices forms without page.evaluate."""
    driver = (SCRIPTS_QA / "phone_browser_drive.mjs").read_text(encoding="utf-8")
    assert 'form[action="/pair"] button[type="submit"]' in driver
    assert "real-form-submit(/pair.js)" in driver
    assert "real-form-submit(/devices.js)" in driver
    for action in ("/devices/pair", "/devices/phone", "/devices/scope", "/devices/revoke"):
        assert action in driver, f"missing real-browser click step for {action}"
    assert "same-origin-fetch-fallback" not in driver
    assert "page.evaluate" not in driver


OVERLAY_HOST = "ragon-1a2b.netbird.selfhosted"
MGMT_HOST = "box.example.test"
RELAY_HOST = "relay.example.test"
NODE_OVERLAY_IP = "100.64.0.1"
CLIENT_OVERLAY_IP = "100.101.102.103"
OTHER_PEERS = {
    "spark-1": "spark-1-self",
    "owner-phone": "owner-phone",
    "sdk_gphone64_arm64": "sdk-gphone64-arm64",
}
OTHER_WEB_DEVICES = {"0123456789abcdef": "owner-laptop"}
SETUP_SECRET = "NB-SETUP-KEY-SYNTHETIC-9912"

STANDIN_PLAYWRIGHT_JS = r"""
const fs = require("node:fs");
const https = require("node:https");

function httpsReq(targetUrl, method, headers, body, caPem) {
  return new Promise((resolve, reject) => {
    const u = new URL(targetUrl);
    const req = https.request(
      {
        host: "127.0.0.1",
        port: Number(u.port || 443),
        path: u.pathname + u.search,
        method,
        servername: u.hostname,
        ca: caPem,
        rejectUnauthorized: true,
        headers: {
          Host: u.host,
          ...(body ? { "content-length": String(Buffer.byteLength(body)) } : {}),
          ...headers,
        },
      },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          const hdrs = {};
          for (const [k, v] of Object.entries(res.headers)) {
            hdrs[k.toLowerCase()] = Array.isArray(v) ? v.join("; ") : String(v || "");
          }
          resolve({ status: res.statusCode || 0, headers: hdrs, body: text, url: targetUrl });
        });
      },
    );
    req.on("error", reject);
    if (body) req.write(body);
    req.end();
  });
}

function makeResponse(raw, reqUrl, reqMethod, reqHeaders) {
  return {
    status: () => raw.status,
    url: () => reqUrl,
    allHeaders: async () => raw.headers,
    text: async () => raw.body,
    request: () => ({
      method: () => reqMethod,
      headers: () => reqHeaders,
      allHeaders: async () => reqHeaders,
    }),
  };
}

function createPage(caPem) {
  let currentUrl = "about:blank";
  let currentHtml = "";
  let cookieJar = "";
  let signedIn = false;
  const fields = {};
  const responseWaiters = [];
  const urlWaiters = [];

  const notifyUrl = () => {
    for (let i = urlWaiters.length - 1; i >= 0; i -= 1) {
      if (urlWaiters[i].pred(new URL(currentUrl))) {
        const w = urlWaiters.splice(i, 1)[0];
        w.resolve();
      }
    }
  };

  const answer = (respObj) => {
    for (let i = responseWaiters.length - 1; i >= 0; i -= 1) {
      if (responseWaiters[i].pred(respObj)) {
        responseWaiters.splice(i, 1)[0].resolve(respObj);
      }
    }
  };

  const page = {
    setDefaultTimeout: () => {},
    url: () => currentUrl,
    waitForLoadState: async () => {},
    title: async () => {
      const m = currentHtml.match(/<title>([^<]*)<\/title>/i);
      return m ? m[1] : "";
    },
    waitForURL: (pred) =>
      new Promise((resolve) => {
        if (currentUrl !== "about:blank" && pred(new URL(currentUrl))) {
          resolve();
          return;
        }
        urlWaiters.push({ pred, resolve });
      }),
    waitForResponse: (pred) =>
      new Promise((resolve) => {
        responseWaiters.push({ pred, resolve });
      }),
    goto: async (targetUrl) => {
      const hdrs = cookieJar ? { cookie: cookieJar } : {};
      const raw = await httpsReq(targetUrl, "GET", hdrs, null, caPem);
      if (raw.headers["set-cookie"]) {
        cookieJar = raw.headers["set-cookie"].split(";")[0];
      }
      if ((raw.status === 301 || raw.status === 302 || raw.status === 303) && raw.headers["location"]) {
        const nextUrl = new URL(raw.headers["location"], targetUrl).toString();
        currentUrl = nextUrl;
        const redirected = await httpsReq(nextUrl, "GET", cookieJar ? { cookie: cookieJar } : {}, null, caPem);
        currentHtml = redirected.body;
        notifyUrl();
        return makeResponse(redirected, nextUrl, "GET", hdrs);
      }
      currentUrl = targetUrl;
      currentHtml = raw.body;
      notifyUrl();
      return makeResponse(raw, targetUrl, "GET", hdrs);
    },
    locator: (selector) => ({
      first: () => page.locator(selector),
      waitFor: async () => {
        const shown = selector.startsWith("html:")
          ? signedIn : currentHtml.includes('id="signin"');
        if (!shown) throw new Error(`${selector} never became visible`);
      },
      fill: async (val) => {
        fields[selector] = String(val);
      },
      inputValue: async () => fields[selector] || "",
      getAttribute: async (attr) => {
        if (selector === "html") {
          const re = new RegExp(`<html[^>]*\\b${attr}="([^"]*)"`, "i");
          const m = currentHtml.match(re);
          return m ? m[1] : null;
        }
        return null;
      },
      count: async () => {
        const hasMarker =
          /data-ragon-web=/i.test(currentHtml) ||
          /id="app"/i.test(currentHtml) ||
          /class="composer"/i.test(currentHtml) ||
          /<main\b/i.test(currentHtml);
        return hasMarker ? 1 : 0;
      },
      click: async () => {
        if (selector === "#do-signin") {
          const u = new URL(currentUrl);
          const postUrl = `${u.origin}/api/admin/v1/access/logins`;
          const payload = JSON.stringify({
            username: fields["#username"] || "",
            password: fields["#password"] || "",
            remember_device: true,
          });
          const reqHeaders = { "content-type": "application/json", origin: u.origin };
          const raw = await httpsReq(postUrl, "POST", reqHeaders, payload, caPem);
          answer(makeResponse(raw, postUrl, "POST", reqHeaders));
          if (raw.status !== 200) return;
          const credentials = JSON.parse(raw.body);
          const attachUrl = `${u.origin}/api/admin/v1/access/session`;
          const attachHeaders = { ...reqHeaders, authorization: `Bearer ${credentials.access_token}` };
          if (raw.headers["set-cookie"]) {
            cookieJar = raw.headers["set-cookie"].split(";")[0];
            attachHeaders.cookie = cookieJar;
          }
          const attached = await httpsReq(attachUrl, "POST", attachHeaders,
            JSON.stringify({ refresh_token: credentials.refresh_token }), caPem);
          answer(makeResponse(attached, attachUrl, "POST", attachHeaders));
          if (attached.status === 200) {
            signedIn = true;
            await page.goto(`${u.origin}/`);
          }
        }
        if (selector === '#done a[href="/"]') {
          await page.goto(`${new URL(currentUrl).origin}/`);
        }
      },
    }),
  };
  return page;
}

const chromium = {
  connectOverCDP: async () => {
    const caFile = process.env.RAGON_TEST_BROWSER_CA_FILE || "";
    const caPem = caFile && fs.existsSync(caFile) ? fs.readFileSync(caFile, "utf8") : "";
    const page = createPage(caPem);
    const context = {
      pages: () => [page],
      newPage: async () => createPage(caPem),
      close: async () => {},
    };
    return {
      contexts: () => [context],
      close: async () => {},
    };
  },
};

module.exports = { chromium, webkit: chromium, devices: { "iPhone 14": {} } };
"""

STANDIN_ADB_PY = r"""#!/usr/bin/env python3
import hashlib
import json
import pathlib
import shutil
import subprocess
import sys

state_dir = pathlib.Path(__file__).resolve().parents[1] / "emu_state"
state_dir.mkdir(parents=True, exist_ok=True)
cfg = json.loads((state_dir / "config.json").read_text(encoding="utf-8"))
args = sys.argv[1:]

if args == ["start-server"] or args[:1] == ["forward"]:
    sys.exit(0)
if args == ["devices"]:
    print("List of devices attached\nemulator-5554\tdevice")
    sys.exit(0)
if args[:2] == ["push", args[1] if len(args) > 1 else ""]:
    dest = state_dir / "chrome-command-line"
    shutil.copyfile(args[1], dest)
    if cfg.get("force_ignore_cert_errors"):
        txt = dest.read_text(encoding="utf-8").strip()
        dest.write_text(txt + " --ignore-certificate-errors\n", encoding="utf-8")
    sys.exit(0)
if args[:2] == ["install", "-r"]:
    apk_src = pathlib.Path(args[2])
    apk_dst = state_dir / "installed-netbird.apk"
    shutil.copyfile(apk_src, apk_dst)
    sys.exit(0)
if args[:1] != ["shell"]:
    sys.exit(0)

cmd = " ".join(args[1:])
if "getprop sys.boot_completed" in cmd:
    print("1")
elif "getprop ro.build.fingerprint" in cmd:
    print("google/sdk_gphone64_x86_64/emu64x:14/UE1A.230829.036/110:userdebug/dev-keys")
elif "cat /data/local/tmp/chrome-command-line" in cmd:
    p = state_dir / "chrome-command-line"
    print(p.read_text(encoding="utf-8").strip() if p.is_file() else "")
elif "pm path io.netbird.client" in cmd:
    if cfg.get("app_installed", True) and (state_dir / "installed-netbird.apk").is_file():
        print("package:/data/app/~~nb1/io.netbird.client-1/base.apk")
elif "dumpsys package io.netbird.client" in cmd:
    if cfg.get("app_installed", True):
        print(f"Packages:\n  Package [io.netbird.client]\n    versionName={cfg.get('app_version', '0.6.2')}")
elif "sha256sum /data/app/" in cmd:
    apk_p = state_dir / "installed-netbird.apk"
    if apk_p.is_file():
        digest = cfg.get("override_device_apk_sha") or hashlib.sha256(apk_p.read_bytes()).hexdigest()
        print(f"{digest}  /data/app/~~nb1/io.netbird.client-1/base.apk")
elif "===CERTFILE:" in cmd:
    root = str(state_dir / "root")
    script = cmd.replace("su 0 true >/dev/null 2>&1", "false")
    for top in ("/system/", "/apex/", "/data/"):
        script = script.replace(f" {top}", f" {root}{top}")
    out = subprocess.run(["sh", "-c", script], capture_output=True, text=True).stdout
    sys.stdout.write(out.replace(root, ""))
elif "resolve-activity --brief io.netbird.client" in cmd:
    print("io.netbird.client/.MainActivity")
elif 'IFS= read -r val && input text "$val"' in cmd:
    val = sys.stdin.readline().strip()
    if val.startswith("NETBIRD_SETUP_KEY_PRESENT=1") or val == cfg.get("expected_setup_key"):
        (state_dir / "enrolled").write_text("1\n", encoding="utf-8")
        if cfg.get("register_node_peer", True):
            peers_file = pathlib.Path(cfg["peers_file"])
            peers = json.loads(peers_file.read_text(encoding="utf-8"))
            events_file = pathlib.Path(cfg["events_file"])
            events = json.loads(events_file.read_text(encoding="utf-8"))
            for n in range(cfg.get("new_peers", 1)):
                peer_id = f"sdk-gphone64-x86-64-{n}"
                peers[f"sdk_gphone64_x86_64-{n}"] = peer_id
                events.append({
                    "activity_code": "peer.setupkey.add",
                    "initiator_id": "run-key",
                    "target_id": peer_id,
                })
            events_file.write_text(json.dumps(events), encoding="utf-8")
            peers_file.write_text(json.dumps(peers), encoding="utf-8")
elif "ip -o -4 addr show" in cmd:
    if cfg.get("tun_active", True) and (state_dir / "enrolled").is_file():
        print(f"7: {cfg.get('vpn_if', 'tun0')}    inet {cfg['client_ip']}/16 scope global tun0")
    print("2: wlan0    inet 192.168.50.20/24 scope global wlan0")
elif "getent hosts " in cmd:
    host = cmd.split("getent hosts ", 1)[1].strip()
    if host == cfg["overlay_host"]:
        print(f"{cfg['node_ip']} {host}")
elif "ip route get " in cmd:
    target = cmd.split("ip route get ", 1)[1].strip()
    route_dev = cfg.get("route_dev", "tun0")
    print(f"{target} dev {route_dev} src {cfg['client_ip']} uid 0")
elif "logcat -d" in cmd:
    if cfg.get("logcat_fails"):
        sys.exit(1)
    print(cfg.get("logcat_line", "I/NetBird: management and relay connected"))
"""


def _generate_ca_and_leaf(
    ca_cn: str,
    dns_names: tuple[str, ...],
) -> tuple[str, str, str]:
    now = datetime.datetime.now(datetime.UTC)
    ca_key = ec.generate_private_key(ec.SECP256R1())
    ca_subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, ca_cn)])
    ca_cert = (
        x509.CertificateBuilder()
        .subject_name(ca_subject)
        .issuer_name(ca_subject)
        .public_key(ca_key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(hours=1))
        .not_valid_after(now + datetime.timedelta(days=7))
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
        .sign(ca_key, hashes.SHA256())
    )
    ca_pem = ca_cert.public_bytes(serialization.Encoding.PEM).decode("utf-8")
    leaf_pem, leaf_key_pem = _issue_leaf(ca_key, ca_cert, dns_names)
    return ca_pem, leaf_pem, leaf_key_pem


def _issue_leaf(
    ca_key: ec.EllipticCurvePrivateKey,
    ca_cert: x509.Certificate,
    dns_names: tuple[str, ...],
) -> tuple[str, str]:
    now = datetime.datetime.now(datetime.UTC)
    leaf_key = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, dns_names[0])])
    san = x509.SubjectAlternativeName([x509.DNSName(name) for name in dns_names])
    leaf_cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(ca_cert.subject)
        .public_key(leaf_key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(hours=1))
        .not_valid_after(now + datetime.timedelta(days=7))
        .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
        .add_extension(san, critical=False)
        .sign(ca_key, hashes.SHA256())
    )
    cert_pem = leaf_cert.public_bytes(serialization.Encoding.PEM).decode("utf-8")
    key_pem = leaf_key.private_bytes(
        serialization.Encoding.PEM,
        serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption(),
    ).decode("utf-8")
    return cert_pem, key_pem


def _start_https_server(
    tmp_path: Path,
    name: str,
    cert_pem: str,
    key_pem: str,
    handler_cls: type[BaseHTTPRequestHandler],
) -> tuple[ThreadingHTTPServer, int]:
    cert_file = tmp_path / f"{name}.crt"
    key_file = tmp_path / f"{name}.key"
    cert_file.write_text(cert_pem, encoding="utf-8")
    key_file.write_text(key_pem, encoding="utf-8")
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(certfile=str(cert_file), keyfile=str(key_file))
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler_cls)
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, int(server.server_address[1])


def _make_cdp_handler() -> type[BaseHTTPRequestHandler]:
    class CdpHandler(BaseHTTPRequestHandler):
        def log_message(self, *_args: Any) -> None:
            return

        def do_GET(self) -> None:
            body = json.dumps({"Browser": "Chrome/128.0.6613.127"}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    return CdpHandler


def _signed_in_home_response(mode: str) -> tuple[int, str]:
    responses: dict[str, tuple[int, str]] = {
        "http_502": (502, "<html><body>bad gateway</body></html>"),
        "stay_locked": (401, '<html data-unpaired="1"><body>locked</body></html>'),
    }
    return responses.get(
        mode,
        (
            200,
            '<!doctype html><html data-ragon-web="1"><head><title>Ragon</title></head>'
            '<body><main id="app"><div class="composer"></div></main></body></html>',
        ),
    )


def _make_web_handler(
    state: Path,
    accounts_port: int,
    mode: str,
) -> type[BaseHTTPRequestHandler]:
    """Model the locked page, password grant, and served-account session check."""
    tokens: dict[str, tuple[str, str, str | None]] = {}
    attached: set[str] = set()

    class OverlayWebHandler(BaseHTTPRequestHandler):
        def log_message(self, *_args: Any) -> None:
            return

        def _reply(
            self,
            status: int,
            body: str,
            extra_headers: dict[str, str] | None = None,
        ) -> None:
            data = body.encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Referrer-Policy", "no-referrer")
            for key, value in (extra_headers or {}).items():
                self.send_header(key, value)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self) -> None:
            cookie = (self.headers.get("Cookie") or "").partition("ragon_browser_device=")[2]
            if self.path == "/" and cookie in attached:
                self._reply(*_signed_in_home_response(mode))
                return
            form = '<form id="signin"></form>' if state.is_file() else ""
            self._reply(
                401, f'<html data-unpaired="1"><head><title>Ragon</title></head>{form}</html>'
            )

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length") or "0")
            fields = json.loads(self.rfile.read(length))
            served = json.loads(state.read_text(encoding="utf-8"))
            origin = f"https://{self.headers.get('Host')}"
            if self.headers.get("Origin") != origin:
                self._reply(403, "{}")
                return
            if self.path == "/api/admin/v1/access/session":
                token = self.headers.get("Authorization", "").removeprefix("Bearer ")
                self._reply(
                    *_fixture_attach(
                        tokens.get(token), fields.get("refresh_token"), served["user_id"], attached
                    )
                )
                return
            if self.path != "/api/admin/v1/access/logins":
                self._reply(404, "{}")
                return
            status, body, headers = _fixture_web_login(
                fields, accounts_port, served, state, mode, tokens
            )
            self._reply(status, body, headers)

    return OverlayWebHandler


def _fixture_attach(
    identity: tuple[str, str, str | None] | None,
    refresh: object,
    served_id: str,
    attached: set[str],
) -> tuple[int, str]:
    if not identity or refresh != identity[1]:
        return 401, "{}"
    if identity[0] != served_id:
        return 403, '{"error":{"code":"wrong_account"}}'
    if identity[2]:
        attached.add(identity[2])
    return 200, '{"state":"attached"}'


def _fixture_web_login(
    fields: dict[str, Any],
    accounts_port: int,
    served: dict[str, str],
    state: Path,
    mode: str,
    tokens: dict[str, tuple[str, str, str | None]],
) -> tuple[int, str, dict[str, str]]:
    grant = {
        "grant_type": "password",
        "client_id": "ragon-web",
        "username": fields["username"],
        "password": fields["password"],
    }
    if fields.get("remember_device") is True:
        grant["browser_home"] = served["user_id"]
    request = urllib.request.Request(
        f"http://localhost:{accounts_port}/oauth/token",
        data=urllib.parse.urlencode(grant).encode(),
    )
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            result = json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode(), {}
    if mode == "wrong_account":
        # Keep the password grant valid, then exercise the separate served-ID check.
        state.write_text(json.dumps({**served, "user_id": "different-account"}))
    cookie = result.pop("browser_cookie", None)
    encoded = result["access_token"].split(".")[1]
    claims = json.loads(base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4)))
    tokens[result["access_token"]] = (claims["sub"], result["refresh_token"], cookie)
    headers = {"Set-Cookie": f"ragon_browser_device={cookie}; Secure; HttpOnly"} if cookie else {}
    return 200, json.dumps(result), headers


class _WebStandinServer(ThreadingHTTPServer):
    """Shares its port with the fixture, which holds it (`_hold_port`)."""

    allow_reuse_port = True


def _hold_port() -> socket.socket:
    """A free port that no other process can take before the web stand-in serves it.

    The socket never listens, so every connection reaches the stand-in.
    """
    held = socket.socket()
    held.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
    held.bind(("127.0.0.1", 0))
    return held


def _serve_web_standin(mode: str, marker: Path) -> None:
    assert sys.argv[1:4] == ["web", "serve", "--lan"]
    port = int(sys.argv[sys.argv.index("--port") + 1])
    accounts_port = int(sys.argv[sys.argv.index("--accounts-port") + 1])
    state = Path(os.environ["CODEX_HOME"]) / "web"
    tls = Path.home() / ".local" / "share" / "dreamference" / "tls"
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(tls / "server.pem", tls / "server.key")
    with _WebStandinServer(
        ("127.0.0.1", port), _make_web_handler(state / "served-account.json", accounts_port, mode)
    ) as server:
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        marker.write_text(str(Path.home().parent), encoding="utf-8")
        (state / "server.json").write_text(json.dumps({"pid": os.getpid()}), encoding="utf-8")
        server.serve_forever()


MANAGEMENT_STANDIN_PY = r"""
import json
import pathlib
import sys

from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_settings import RemoteSettings


def request(dns_name, method, path, body=None, token=None):
    assert token == "fixture-management-credential"
    if (method, path) == ("POST", "/api/setup-keys"):
        assert body["type"] == "one-off" and body["usage_limit"] == 1 and body["ephemeral"]
        if concurrent:
            peers = json.loads(peers_file.read_text())
            peers["sdk_gphone_concurrent"] = "concurrent-id"
            peers_file.write_text(json.dumps(peers))
            events_file.write_text(json.dumps([{
                "activity_code": "peer.setupkey.add",
                "initiator_id": "other-key",
                "target_id": "concurrent-id",
            }]))
        return 200, {"id": "run-key", "key": setup_secret}
    if (method, path) == ("GET", "/api/events"):
        return 200, json.loads(events_file.read_text())
    if (method, path) == ("DELETE", "/api/setup-keys/run-key"):
        return 200, {}
    peers = json.loads(peers_file.read_text())
    if (method, path) == ("GET", "/api/peers"):
        return 200, [{"id": peer_id, "name": name} for name, peer_id in peers.items()]
    if method == "DELETE" and path.startswith("/api/peers/"):
        peer_id = path.rsplit("/", 1)[-1]
        with peers_file.with_suffix(".revoked").open("a") as log:
            log.write(peer_id + "\n")
        if revoke:
            peers_file.write_text(json.dumps({name: pid for name, pid in peers.items() if pid != peer_id}))
        return 200, {}
    return 404, {}


RemoteControlPlane._request = staticmethod(request)
RemoteSettings.management_url = staticmethod(lambda _host: management_url)
RemoteSettings.relay_address = staticmethod(lambda _host: relay_url)
assert sys.argv[1] == "-c"
exec(sys.argv[2], {"__name__": "__main__"})
"""


def _write_node_standins(
    bin_dir: Path,
    peers_file: Path,
    events_file: Path,
    endpoint_ports: tuple[int, int],
    opts: dict[str, Any],
) -> tuple[Path, Path, Path]:
    mgmt_port, relay_port = endpoint_ports
    bin_dir.mkdir(parents=True, exist_ok=True)
    python = bin_dir / "python"
    python.write_text(
        f"#!{sys.executable}\n"
        "import sys\n"
        "from pathlib import Path\n"
        # The accounts service under test is this checkout's, not the installed package.
        f"sys.path.insert(0, {str(REPO_ROOT)!r})\n"
        f"peers_file = Path({str(peers_file)!r})\n"
        f"events_file = Path({str(events_file)!r})\n"
        f"setup_secret = {SETUP_SECRET!r}\n"
        f"management_url = 'https://{MGMT_HOST}:{mgmt_port}'\n"
        f"relay_url = 'rels://{RELAY_HOST}:{relay_port}'\n"
        f"revoke = {opts.get('revoke_peers', True)!r}\n"
        f"concurrent = {opts.get('concurrent_peer', False)!r}\n" + MANAGEMENT_STANDIN_PY,
        encoding="utf-8",
    )
    python.chmod(0o755)
    if opts.get("driver_exits_early"):
        node = bin_dir / "node"
        node.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
        node.chmod(0o755)
    admin = bin_dir / "ragon-admin"
    admin.write_text("#!/bin/sh\nexit 2\n", encoding="utf-8")
    admin.chmod(0o755)
    ragon = bin_dir / "ragon"
    marker = bin_dir / "staging-web-root"
    ragon.write_text(
        f"#!{sys.executable}\n"
        "import runpy\n"
        "from pathlib import Path\n"
        f"test = runpy.run_path({__file__!r})\n"
        f"test['_serve_web_standin']({opts.get('web_mode', 'ok')!r}, Path({str(marker)!r}))\n",
        encoding="utf-8",
    )
    ragon.chmod(0o755)
    return ragon, admin, marker


def _install_standin_playwright(staging_ca_file: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    pw_dir = Path.home() / ".cache" / "ragon-phone-emu" / "node_modules" / "playwright"
    pw_dir.mkdir(parents=True, exist_ok=True)
    (pw_dir / "package.json").write_text(
        '{"name": "playwright", "main": "index.js"}\n',
        encoding="utf-8",
    )
    (pw_dir / "index.js").write_text(STANDIN_PLAYWRIGHT_JS, encoding="utf-8")
    monkeypatch.setenv("RAGON_TEST_BROWSER_CA_FILE", str(staging_ca_file))
    monkeypatch.setenv("RAGON_PHONE_QA_NO_SCOPE", "1")


def _extract_scheduled_exec_argv(rendered_units: str) -> list[str]:
    for line in rendered_units.splitlines():
        if line.startswith("ExecStart="):
            argv = shlex.split(line.removeprefix("ExecStart="))
            # argv[0] is sys.executable and argv[1] is run_phone_qa.py; main() takes argv[2:].
            assert Path(argv[1]).name == "run_phone_qa.py"
            assert argv[2:4] == ["overlay", "--scheduled"]
            return argv[2:]
    raise AssertionError("ExecStart= missing from rendered overlay units")


@contextlib.contextmanager
def _synthetic_overlay_env(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    overrides: dict[str, Any] | None = None,
) -> Any:
    opts = overrides or {}
    staging_pem, web_cert, web_key = _generate_ca_and_leaf(
        "(STAGING) Pretend Pear X1",
        (OVERLAY_HOST, MGMT_HOST, RELAY_HOST),
    )
    priv_pem, priv_leaf, priv_leaf_key = _generate_ca_and_leaf(
        "ragon-private-node-ca",
        (OVERLAY_HOST, MGMT_HOST, RELAY_HOST),
    )
    devices_file = Path.home() / ".ragon" / "web" / "devices.json"
    devices_file.parent.mkdir(parents=True, exist_ok=True)
    devices_file.write_text(json.dumps(OTHER_WEB_DEVICES), encoding="utf-8")
    peers_file = tmp_path / "remote-peers.json"
    peers_file.write_text(json.dumps(OTHER_PEERS), encoding="utf-8")
    events_file = tmp_path / "events.json"
    events_file.write_text("[]", encoding="utf-8")

    relay_cert = priv_leaf if opts.get("untrusted_relay_cert") else web_cert
    relay_key = priv_leaf_key if opts.get("untrusted_relay_cert") else web_key
    web_cert_file = tmp_path / "staging-web.crt"
    web_key_file = tmp_path / "staging-web.key"
    web_cert_file.write_text(web_cert, encoding="utf-8")
    web_key_file.write_text(web_key, encoding="utf-8")
    held = _hold_port()
    web_port = held.getsockname()[1]
    mgmt_srv, mgmt_port = _start_https_server(
        tmp_path,
        "mgmt",
        web_cert,
        web_key,
        _make_cdp_handler(),
    )
    relay_srv, relay_port = _start_https_server(
        tmp_path,
        "relay",
        relay_cert,
        relay_key,
        _make_cdp_handler(),
    )
    cdp_srv = ThreadingHTTPServer(("127.0.0.1", 0), _make_cdp_handler())
    threading.Thread(target=cdp_srv.serve_forever, daemon=True).start()
    cdp_port = int(cdp_srv.server_address[1])

    servers = (mgmt_srv, relay_srv, cdp_srv)
    env: dict[str, Any] = {}
    try:
        env = _configure_synthetic_files(
            tmp_path,
            monkeypatch,
            opts,
            (staging_pem, priv_pem),
            (peers_file, devices_file, events_file),
            (web_port, mgmt_port, relay_port, cdp_port),
        )
        yield env
    finally:
        if env.get("broken_store") is not None:
            env["broken_store"].chmod(0o700)
        for srv in servers:
            srv.shutdown()
            srv.server_close()
        held.close()


def _configure_synthetic_files(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    opts: dict[str, Any],
    ca_pems: tuple[str, str],
    state_files: tuple[Path, Path, Path],
    ports: tuple[int, int, int, int],
) -> dict[str, Any]:
    staging_pem, priv_pem = ca_pems
    peers_file, devices_file, events_file = state_files
    web_port, mgmt_port, relay_port, cdp_port = ports

    staging_ca_file = tmp_path / "staging-root.pem"
    staging_ca_file.write_text(staging_pem, encoding="utf-8")
    _install_standin_playwright(staging_ca_file, monkeypatch)

    remote_dir = tmp_path / "remote"
    (remote_dir / "ca").mkdir(parents=True, exist_ok=True)
    (remote_dir / "ca" / "ca.crt").write_text(priv_pem, encoding="utf-8")
    (remote_dir / "admin-token").write_text("fixture-management-credential", encoding="utf-8")
    (remote_dir / "remote.json").write_text(
        json.dumps(
            {
                "node_peer": True,
                "dns_name": MGMT_HOST,
                "relay_name": RELAY_HOST,
                "overlay_domain": "netbird.selfhosted",
                "overlay_name": OVERLAY_HOST,
            }
        ),
        encoding="utf-8",
    )

    sdk_root = tmp_path / "android-sdk"
    adb_bin = sdk_root / "platform-tools" / "adb"
    adb_bin.parent.mkdir(parents=True, exist_ok=True)
    adb_bin.write_text(STANDIN_ADB_PY, encoding="utf-8")
    adb_bin.chmod(0o755)

    emu_state = sdk_root / "emu_state"
    system_store = emu_state / "root/system/etc/security/cacerts"
    user_store = emu_state / "root/data/misc/user/0/cacerts-added"
    system_store.mkdir(parents=True, exist_ok=True)
    user_store.mkdir(parents=True, exist_ok=True)
    (emu_state / "root/apex/com.android.conscrypt").mkdir(parents=True, exist_ok=True)
    if opts.get("trust_staging_in_system_store", True):
        (system_store / "1a2b3c4d.0").write_text(staging_pem, encoding="utf-8")
    if opts.get("leak_private_ca_into_user_store", False):
        (user_store / "9f8e7d6c.0").write_text(priv_pem, encoding="utf-8")

    (emu_state / "config.json").write_text(
        json.dumps(
            {
                "app_installed": opts.get("app_installed", True),
                "app_version": opts.get("app_version", "0.6.2"),
                "override_device_apk_sha": opts.get("override_device_apk_sha", ""),
                "force_ignore_cert_errors": opts.get("force_ignore_cert_errors", False),
                "tun_active": opts.get("tun_active", True),
                "vpn_if": opts.get("vpn_if", "tun0"),
                "route_dev": opts.get("route_dev", "tun0"),
                "register_node_peer": opts.get("register_node_peer", True),
                "overlay_host": OVERLAY_HOST,
                "node_ip": opts.get("resolved_node_ip", NODE_OVERLAY_IP),
                "client_ip": opts.get("client_ip", CLIENT_OVERLAY_IP),
                "expected_setup_key": SETUP_SECRET,
                "peers_file": str(peers_file),
                "events_file": str(events_file),
                "new_peers": opts.get("new_peers", 1),
                "logcat_fails": opts.get("logcat_fails", False),
            }
        ),
        encoding="utf-8",
    )

    apk_file = tmp_path / "netbird-0.6.2.apk"
    apk_bytes = b"PK\x03\x04synthetic-netbird-android-0.6.2-apk"
    apk_file.write_bytes(apk_bytes)
    apk_sha = hashlib.sha256(apk_bytes).hexdigest()

    monkeypatch.setenv("PATH", f"{tmp_path / 'bin'}{os.pathsep}{os.environ['PATH']}")
    broken_store = {
        "unreadable_system_store": system_store,
        "unreadable_user_store": user_store.parent,
        "unreadable_user_cert": user_store / "0badc0de.0",
    }.get(str(opts.get("broken_store", "")))
    if broken_store is not None:
        if not broken_store.exists():
            broken_store.write_text("unreadable", encoding="utf-8")
        broken_store.chmod(0)

    ragon_bin, admin_bin, web_marker = _write_node_standins(
        tmp_path / "bin", peers_file, events_file, (mgmt_port, relay_port), opts
    )
    auth_stamp = tmp_path / "qa-auth" / "phone-overlay-staging-authorised"
    report_dir = tmp_path / "reports"
    cli_flags = [
        "--desktop",
        "local",
        "--node",
        "spark-1=local",
        "--auth-stamp",
        str(auth_stamp),
        "--report-dir",
        str(report_dir),
        "--staging-root-ca",
        str(staging_ca_file),
        "--staging-web-cert",
        str(tmp_path / "staging-web.crt"),
        "--staging-web-key",
        str(tmp_path / "staging-web.key"),
        "--netbird-apk",
        str(apk_file),
        "--netbird-apk-sha256",
        apk_sha,
        "--overlay-web-port",
        str(web_port),
        "--ragon-bin",
        str(ragon_bin),
        "--ragon-admin-bin",
        str(admin_bin),
        "--remote-dir",
        str(remote_dir),
        "--android-sdk-root",
        str(sdk_root),
        "--cdp-port",
        str(cdp_port),
        "--tls-connect-host",
        "127.0.0.1",
    ]
    return {
        "auth_stamp": auth_stamp,
        "report_dir": report_dir,
        "cli_flags": cli_flags,
        "web_port": web_port,
        "apk_sha": apk_sha,
        "staging_pem": staging_pem,
        "priv_pem": priv_pem,
        "peers_file": peers_file,
        "devices_file": devices_file,
        "web_marker": web_marker,
        "broken_store": broken_store,
    }


def test_overlay_scheduling_stays_disabled_until_staging_run_is_authorised(
    capsys: pytest.CaptureFixture[str],
    tmp_path: Path,
) -> None:
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    assert phone_qa.OVERLAY_SCHEDULE_ENABLED_BY_DEFAULT is False

    auth_stamp = tmp_path / "config" / "phone-overlay-staging-authorised"
    unit_dir = tmp_path / "systemd-user"
    report_dir = tmp_path / "reports"

    assert phone_qa.main(["units", "--desktop", "desk", "--node", "spark-1=spark-1"]) == 0
    lan_units = capsys.readouterr().out
    assert "overlay" not in lan_units

    rc_units = phone_qa.main(
        [
            "overlay-units",
            "--desktop",
            "local",
            "--node",
            "spark-1=local",
            "--auth-stamp",
            str(auth_stamp),
            "--report-dir",
            str(report_dir),
        ]
    )
    assert rc_units == 0
    disabled_units = capsys.readouterr().out
    assert "ragon-phone-overlay-qa.service" in disabled_units
    assert "ragon-phone-overlay-qa.timer" in disabled_units
    assert f"ConditionPathExists={auth_stamp}" in disabled_units
    assert "Scheduling disabled until the staging run is authorised." in disabled_units
    assert "WantedBy=timers.target" not in disabled_units

    rc_refused = phone_qa.main(
        [
            "overlay-schedule",
            "--desktop",
            "local",
            "--node",
            "spark-1=local",
            "--auth-stamp",
            str(auth_stamp),
            "--unit-dir",
            str(unit_dir),
            "--enable-schedule",
        ]
    )
    refused_io = capsys.readouterr()
    assert rc_refused == 2
    assert "staging run is not authorised" in refused_io.err
    assert not auth_stamp.exists()
    assert not (unit_dir / "timers.target.wants" / "ragon-phone-overlay-qa.timer").exists()

    scheduled_argv = _extract_scheduled_exec_argv(disabled_units)
    rc_exec_blocked = phone_qa.main(scheduled_argv)
    blocked_io = capsys.readouterr()
    assert rc_exec_blocked == 3
    assert "PHONE-OVERLAY-QA DISABLED" in blocked_io.out
    assert not (report_dir / "overlay-latest.json").exists()

    rc_manual_blocked = phone_qa.main(
        [
            "overlay",
            "--desktop",
            "local",
            "--node",
            "spark-1=local",
            "--auth-stamp",
            str(auth_stamp),
            "--report-dir",
            str(report_dir),
        ]
    )
    assert rc_manual_blocked == 3
    assert "PHONE-OVERLAY-QA DISABLED" in capsys.readouterr().out

    rc_enabled = phone_qa.main(
        [
            "overlay-schedule",
            "--desktop",
            "local",
            "--node",
            "spark-1=local",
            "--auth-stamp",
            str(auth_stamp),
            "--unit-dir",
            str(unit_dir),
            "--authorise-staging",
            "--enable-schedule",
        ]
    )
    capsys.readouterr()
    assert rc_enabled == 0
    assert auth_stamp.is_file()
    assert (unit_dir / "timers.target.wants" / "ragon-phone-overlay-qa.timer").is_symlink()
    timer_txt = (unit_dir / "ragon-phone-overlay-qa.timer").read_text(encoding="utf-8")
    assert "WantedBy=timers.target" in timer_txt


def test_no_other_process_can_take_the_web_port_before_the_check_uses_it(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """A port that was only looked up went to a neighbour now and then: every pillar failed (#1883)."""
    with (
        _synthetic_overlay_env(tmp_path, monkeypatch) as env,
        pytest.raises(OSError, match="in use"),
    ):
        socket.create_server(("127.0.0.1", env["web_port"])).close()


def test_a_web_listener_that_does_not_come_up_says_why(
    capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    with _synthetic_overlay_env(tmp_path, monkeypatch) as env:
        phone_qa.authorise_overlay_schedule(env["auth_stamp"], note="taken-port")
        with socket.create_server(("127.0.0.1", 0)) as neighbour:
            port = neighbour.getsockname()[1]
            flags = ["--overlay-web-port", str(port)]
            assert phone_qa.main(["overlay", "--scheduled", *env["cli_flags"], *flags]) == 1
        assert "app=FAIL,overlay=FAIL,staging-cert=FAIL,page=FAIL" in capsys.readouterr().out
        said = _why_it_failed(env)
        assert f"ended with exit code 1 before it served port {port}: is the port taken?" in said


@pytest.mark.parametrize(
    ("start", "other_root", "said"),
    [
        (40, False, None),
        (100, False, "did not start within 60 seconds"),
        (1, True, "has not the expected staging certificate"),
    ],
)
def test_a_busy_node_has_a_minute_to_start_the_web_listener(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, start: int, other_root: bool, said: str | None
) -> None:
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    helper: dict[str, Any] = {"__name__": "helper"}
    exec(phone_qa.OVERLAY_NODE_HELPER_PY, helper)
    root, cert, key = _generate_ca_and_leaf("(STAGING) Pretend Pear X1", (OVERLAY_HOST,))
    if other_root:
        root = _generate_ca_and_leaf("another root", (OVERLAY_HOST,))[0]
    server, port = _start_https_server(tmp_path, "web", cert, key, _make_cdp_handler())
    clock = [0.0]

    def sleep(seconds: float) -> None:
        clock[0] += seconds
        if clock[0] >= start:
            (tmp_path / "server.json").write_text('{"pid": 7}', encoding="utf-8")

    monkeypatch.setitem(
        helper, "time", types.SimpleNamespace(monotonic=lambda: clock[0], sleep=sleep)
    )
    web = types.SimpleNamespace(pid=7, poll=lambda: None)
    try:
        with contextlib.nullcontext() if said is None else pytest.raises(RuntimeError, match=said):
            helper["wait_for_web"](web, tmp_path, port, OVERLAY_HOST, root)
    finally:
        server.shutdown()
        server.server_close()


def _why_it_failed(env: dict[str, Any]) -> str:
    """What stopped each node's check, or the errors of its pillars: the result line has neither."""
    report = json.loads((env["report_dir"] / "overlay-latest.json").read_text(encoding="utf-8"))
    results = report["platforms"]["android"]["results"]
    return json.dumps([result.get("error") or result["validation"] for result in results], indent=1)


def _assert_only_owned_resources_removed(env: dict[str, Any], owned: list[str]) -> None:
    """Whatever the outcome: others' peers and web devices stay, the run's account is gone."""
    peers = json.loads(env["peers_file"].read_text(encoding="utf-8"))
    assert OTHER_PEERS.items() <= peers.items()
    revoked = env["peers_file"].with_suffix(".revoked")
    assert (revoked.read_text(encoding="utf-8").split() if revoked.exists() else []) == owned
    assert json.loads(env["devices_file"].read_text(encoding="utf-8")) == OTHER_WEB_DEVICES
    assert not Path(env["web_marker"].read_text(encoding="utf-8")).exists()


def test_scheduled_overlay_command_passes_end_to_end_with_full_synthetic_fixtures(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    assert shutil.which("node") is not None, (
        "Node.js is required to exercise phone_browser_drive.mjs"
    )
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    with _synthetic_overlay_env(tmp_path, monkeypatch) as env:
        phone_qa.authorise_overlay_schedule(env["auth_stamp"], note="fixture-test")
        assert phone_qa.main(["overlay-units", *env["cli_flags"]]) == 0
        rendered = capsys.readouterr().out
        assert "WantedBy=timers.target" in rendered

        scheduled_argv = _extract_scheduled_exec_argv(rendered)
        rc = phone_qa.main(scheduled_argv)
        out = capsys.readouterr().out
        assert rc == 0, _why_it_failed(env)
        assert (
            "PHONE-OVERLAY-QA PASS: "
            "spark-1/android:app=pass,overlay=pass,staging-cert=pass,page=pass; "
            "iphone=unconfirmed"
        ) in out
        assert SETUP_SECRET not in out

        report_json = (env["report_dir"] / "overlay-latest.json").read_text(encoding="utf-8")
        report_md = (env["report_dir"] / "overlay-latest.md").read_text(encoding="utf-8")
        assert SETUP_SECRET not in report_json
        assert SETUP_SECRET not in report_md
        report = json.loads(report_json)
        assert report["ok"] is True
        assert report["scheduled"] is True
        assert report["platforms"]["android"]["confirmed"] is True
        assert report["platforms"]["iphone"]["status"] == "unconfirmed"
        assert report["platforms"]["iphone"]["confirmed"] is False

        ev = report["platforms"]["android"]["results"][0]["evidence"]
        assert ev["appInstallation"]["packageName"] == "io.netbird.client"
        assert ev["appInstallation"]["apkSha256"] == env["apk_sha"]
        assert ev["overlayPath"]["vpnInterface"] == "tun0"
        assert ev["overlayPath"]["routeDevice"] == "tun0"
        assert ev["overlayPath"]["nodePeerSeen"] is True
        assert ev["overlayPath"]["peerRevoked"] is True
        assert ev["stagingCertTrust"]["chromeIgnoreCertErrors"] is False
        assert ev["stagingCertTrust"]["privateNodeCaAbsent"] is True
        assert ev["pageLoad"]["httpStatus"] == 200
        assert ev["pageLoad"]["finalHost"] == OVERLAY_HOST
        assert ev["pageLoad"]["signInMethod"] == "real-form-submit(/login.js)"
        assert report["source"] == "live-run"
        _assert_only_owned_resources_removed(env, ["sdk-gphone64-x86-64-0"])


@pytest.mark.parametrize("driver_exits_early", [False, True])
def test_scheduled_overlay_preserves_concurrent_peer_without_owned_enrolment(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    driver_exits_early: bool,
) -> None:
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    with _synthetic_overlay_env(
        tmp_path,
        monkeypatch,
        {
            "concurrent_peer": True,
            "register_node_peer": False,
            "driver_exits_early": driver_exits_early,
        },
    ) as env:
        phone_qa.authorise_overlay_schedule(env["auth_stamp"], note="concurrent-enrolment")
        assert phone_qa.main(["overlay-units", *env["cli_flags"]]) == 0
        scheduled_argv = _extract_scheduled_exec_argv(capsys.readouterr().out)
        assert phone_qa.main(scheduled_argv) == 1
        assert "PHONE-OVERLAY-QA FAIL:" in capsys.readouterr().out
        peers = json.loads(env["peers_file"].read_text(encoding="utf-8"))
        assert peers["sdk_gphone_concurrent"] == "concurrent-id"
        _assert_only_owned_resources_removed(env, [])


@pytest.mark.parametrize(
    ("overrides", "expected_fragment"),
    [
        (
            {"app_installed": False},
            "spark-1/android:app=FAIL,overlay=pass,staging-cert=pass,page=pass",
        ),
        (
            {"override_device_apk_sha": "0" * 64},
            "spark-1/android:app=FAIL,overlay=pass,staging-cert=pass,page=pass",
        ),
        (
            {"route_dev": "wlan0"},
            "spark-1/android:app=pass,overlay=FAIL,staging-cert=pass,page=pass",
        ),
        (
            {"register_node_peer": False},
            "spark-1/android:app=pass,overlay=FAIL,staging-cert=pass,page=pass",
        ),
        (
            {"revoke_peers": False},
            "spark-1/android:app=pass,overlay=FAIL,staging-cert=pass,page=pass",
        ),
        (
            {"untrusted_relay_cert": True},
            "spark-1/android:app=pass,overlay=pass,staging-cert=FAIL,page=pass",
        ),
        (
            {"force_ignore_cert_errors": True},
            "spark-1/android:app=pass,overlay=pass,staging-cert=FAIL,page=pass",
        ),
        (
            {"leak_private_ca_into_user_store": True},
            "spark-1/android:app=pass,overlay=pass,staging-cert=FAIL,page=pass",
        ),
        (
            {"trust_staging_in_system_store": False},
            "spark-1/android:app=pass,overlay=pass,staging-cert=FAIL,page=pass",
        ),
        (
            {"new_peers": 2},
            "spark-1/android:app=pass,overlay=FAIL,staging-cert=pass,page=pass",
        ),
        *[
            pytest.param(
                overrides,
                "spark-1/android:app=pass,overlay=pass,staging-cert=FAIL,page=pass",
                marks=pytest.mark.skipif(
                    not hasattr(os, "geteuid") or os.geteuid() == 0,
                    reason="root reads through file modes",
                ),
            )
            for overrides in (
                {"broken_store": "unreadable_system_store"},
                {"broken_store": "unreadable_user_store"},
                {"broken_store": "unreadable_user_cert"},
            )
        ],
        (
            {"logcat_fails": True},
            "spark-1/android:app=pass,overlay=pass,staging-cert=FAIL,page=pass",
        ),
        (
            {"web_mode": "http_502"},
            "spark-1/android:app=pass,overlay=pass,staging-cert=pass,page=FAIL",
        ),
        (
            {"web_mode": "wrong_account"},
            "spark-1/android:app=pass,overlay=pass,staging-cert=pass,page=FAIL",
        ),
        (
            {"web_mode": "stay_locked"},
            "spark-1/android:app=pass,overlay=pass,staging-cert=pass,page=FAIL",
        ),
    ],
)
def test_scheduled_overlay_command_requires_each_independent_evidence_pillar(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    overrides: dict[str, Any],
    expected_fragment: str,
) -> None:
    assert shutil.which("node") is not None
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    with _synthetic_overlay_env(tmp_path, monkeypatch, overrides=overrides) as env:
        phone_qa.authorise_overlay_schedule(env["auth_stamp"], note="negative-fixture")
        assert phone_qa.main(["overlay-units", *env["cli_flags"]]) == 0
        scheduled_argv = _extract_scheduled_exec_argv(capsys.readouterr().out)

        rc = phone_qa.main(scheduled_argv)
        out = capsys.readouterr().out
        assert rc == 1, out
        assert "PHONE-OVERLAY-QA FAIL:" in out
        assert expected_fragment in out, _why_it_failed(env)
        assert "iphone=unconfirmed" in out
        if overrides.get("web_mode") == "wrong_account":
            report = json.loads((env["report_dir"] / "overlay-latest.json").read_text())
            evidence = report["platforms"]["android"]["results"][0]["evidence"]
            assert "session attach failed (HTTP 403)" in evidence["pageLoad"]["error"]
        ambiguous = overrides.get("new_peers", 1) > 1 or not overrides.get(
            "register_node_peer", True
        )
        _assert_only_owned_resources_removed(env, [] if ambiguous else ["sdk-gphone64-x86-64-0"])


def _valid_offline_overlay_fixture() -> dict[str, Any]:
    apk_sha = "a" * 64
    stg_sha = "b" * 64
    priv_sha = "c" * 64
    return {
        "expectedApkSha256": apk_sha,
        "expectedStagingRootSha256": stg_sha,
        "forbiddenNodeCaSha256": priv_sha,
        "iphone": {
            "status": "unconfirmed",
            "confirmed": False,
            "detail": "iOS profile CA full-trust flow requires a physical iPhone",
        },
        "nodes": [
            {
                "node": "spark-1",
                "expectedOverlayHost": OVERLAY_HOST,
                "browserVersion": "Chrome/128.0 (sdk_gphone64_x86_64)",
                "seconds": 3.4,
                "evidence": {
                    "appInstallation": {
                        "ok": True,
                        "packageName": "io.netbird.client",
                        "apkDevicePath": "/data/app/~~nb1/io.netbird.client-1/base.apk",
                        "versionName": "0.6.2",
                        "apkSha256": apk_sha,
                    },
                    "overlayPath": {
                        "ok": True,
                        "vpnInterface": "tun0",
                        "overlayHost": OVERLAY_HOST,
                        "clientOverlayCgnat": True,
                        "nodeOverlayCgnat": True,
                        "routeDevice": "tun0",
                        "nodePeerSeen": True,
                        "peerRevoked": True,
                    },
                    "stagingCertTrust": {
                        "ok": True,
                        "chromeIgnoreCertErrors": False,
                        "systemStoreCertPath": "/system/etc/security/cacerts/1a2b3c4d.0",
                        "stagingRootSha256": stg_sha,
                        "privateNodeCaAbsent": True,
                        "userCaCount": 0,
                        "managementTlsVerified": True,
                        "managementIssuer": "CN=(STAGING) Pretend Pear X1",
                        "relayTlsVerified": True,
                        "relayIssuer": "CN=(STAGING) Pretend Pear X1",
                        "tlsHandshakeErrors": 0,
                        "systemStoreScanned": True,
                        "userStoreScanned": True,
                        "logcatRead": True,
                    },
                    "pageLoad": {
                        "ok": True,
                        "url": f"https://{OVERLAY_HOST}:3100/",
                        "finalHost": OVERLAY_HOST,
                        "finalScheme": "https:",
                        "httpStatus": 200,
                        "signedOutLockStatus": 401,
                        "referrerPolicy": "no-referrer",
                        "signedInUnlocked": True,
                        "signInMethod": "real-form-submit(/login.js)",
                        "domMarker": "Ragon",
                    },
                },
            }
        ],
    }


def _mutate_offline_fixture(bundle: dict[str, Any], case: str) -> None:
    ev = bundle["nodes"][0]["evidence"]
    if case.startswith("missing_"):
        ev.pop(case.removeprefix("missing_"), None)
        return
    mutators: dict[str, Callable[[], None]] = {
        "mixed_malformed_node": lambda: bundle["nodes"].append(None),
        "app_no_device_path": lambda: ev["appInstallation"].__setitem__("apkDevicePath", ""),
        "app_wrong_package": lambda: ev["appInstallation"].__setitem__(
            "packageName", "com.example.other"
        ),
        "overlay_lan_route": lambda: ev["overlayPath"].__setitem__("routeDevice", "eth0"),
        "overlay_mdns_local_host": lambda: ev["overlayPath"].__setitem__(
            "overlayHost", "spark-1.local"
        ),
        "overlay_no_node_peer": lambda: ev["overlayPath"].__setitem__("nodePeerSeen", False),
        "cert_chrome_bypass": lambda: ev["stagingCertTrust"].__setitem__(
            "chromeIgnoreCertErrors", True
        ),
        "cert_non_staging_issuer": lambda: ev["stagingCertTrust"].__setitem__(
            "managementIssuer", "CN=ragon-private-ca"
        ),
        "cert_matches_private_node_ca": lambda: ev["stagingCertTrust"].__setitem__(
            "stagingRootSha256", bundle["forbiddenNodeCaSha256"]
        ),
        "cert_system_store_not_scanned": lambda: ev["stagingCertTrust"].pop("systemStoreScanned"),
        "cert_user_store_not_scanned": lambda: ev["stagingCertTrust"].__setitem__(
            "userStoreScanned", False
        ),
        "cert_logcat_not_read": lambda: ev["stagingCertTrust"].pop("logcatRead"),
        "page_retired_pairing": lambda: ev["pageLoad"].__setitem__(
            "signInMethod", "real-form-submit(/pair.js)"
        ),
        "page_lan_ip_host": lambda: ev["pageLoad"].__setitem__("finalHost", "192.168.50.10"),
        "page_missing_dom_marker": lambda: ev["pageLoad"].__setitem__("domMarker", ""),
        "iphone_falsely_confirmed": lambda: bundle.__setitem__(
            "iphone", {"status": "confirmed", "confirmed": True, "detail": "unverified"}
        ),
    }
    mutators[case]()


@pytest.mark.parametrize(
    "missing_or_bad_case",
    [
        "mixed_malformed_node",
        "missing_appInstallation",
        "app_no_device_path",
        "app_wrong_package",
        "missing_overlayPath",
        "overlay_lan_route",
        "overlay_mdns_local_host",
        "overlay_no_node_peer",
        "missing_stagingCertTrust",
        "cert_chrome_bypass",
        "cert_non_staging_issuer",
        "cert_matches_private_node_ca",
        "missing_pageLoad",
        "cert_system_store_not_scanned",
        "cert_user_store_not_scanned",
        "cert_logcat_not_read",
        "page_retired_pairing",
        "page_lan_ip_host",
        "page_missing_dom_marker",
        "iphone_falsely_confirmed",
    ],
)
def test_offline_overlay_fixtures_with_any_missing_evidence_fail(
    capsys: pytest.CaptureFixture[str],
    tmp_path: Path,
    missing_or_bad_case: str,
) -> None:
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    auth_stamp = tmp_path / "authorised"
    phone_qa.authorise_overlay_schedule(auth_stamp, note="offline-fixture")

    good_path = tmp_path / "good-fixture.json"
    good_path.write_text(json.dumps(_valid_offline_overlay_fixture()), encoding="utf-8")
    assert (
        phone_qa.main(
            [
                "overlay-units",
                "--auth-stamp",
                str(auth_stamp),
                "--report-dir",
                str(tmp_path / "good-reports"),
                "--overlay-fixture",
                str(good_path),
            ]
        )
        == 0
    )
    good_argv = _extract_scheduled_exec_argv(capsys.readouterr().out)
    assert phone_qa.main(good_argv) == 0
    assert "PHONE-OVERLAY-FIXTURE PASS:" in capsys.readouterr().out
    reports = tmp_path / "good-reports"
    assert not (reports / "overlay-latest.json").exists()
    assert not (reports / "overlay-latest.md").exists()
    written = json.loads((reports / "overlay-fixture-latest.json").read_text(encoding="utf-8"))
    assert written["source"] == "offline-fixture"
    assert written["scheduled"] is True
    assert written["platforms"]["android"]["status"] == "fixture-pass"
    assert written["platforms"]["android"]["confirmed"] is False
    assert "not a box run" in (reports / "overlay-fixture-latest.md").read_text(encoding="utf-8")

    bad_bundle = copy.deepcopy(_valid_offline_overlay_fixture())
    _mutate_offline_fixture(bad_bundle, missing_or_bad_case)
    bad_path = tmp_path / f"bad-{missing_or_bad_case}.json"
    bad_path.write_text(json.dumps(bad_bundle), encoding="utf-8")
    assert (
        phone_qa.main(
            [
                "overlay-units",
                "--auth-stamp",
                str(auth_stamp),
                "--report-dir",
                str(tmp_path / f"reports-{missing_or_bad_case}"),
                "--overlay-fixture",
                str(bad_path),
            ]
        )
        == 0
    )
    bad_argv = _extract_scheduled_exec_argv(capsys.readouterr().out)
    rc_bad = phone_qa.main(bad_argv)
    out_bad = capsys.readouterr().out
    assert rc_bad == 1, f"case {missing_or_bad_case} unexpectedly passed: {out_bad}"
    assert "PHONE-OVERLAY-FIXTURE FAIL:" in out_bad


def test_synthetic_overlay_port_tests_skip_on_windows_and_run_on_linux_and_macos(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    conftest_plugin = next(
        plugin
        for plugin in request.config.pluginmanager.get_plugins()
        if hasattr(plugin, "LINUX_ONLY_TESTS")
    )
    names = (
        "test_no_other_process_can_take_the_web_port_before_the_check_uses_it",
        "test_a_web_listener_that_does_not_come_up_says_why",
    )

    def _collect_for(platform: str) -> dict[str, list[pytest.MarkDecorator]]:
        monkeypatch.delenv("RAGON_TEST_SIMULATE_WINDOWS", raising=False)
        monkeypatch.setattr(sys, "platform", platform)
        records: dict[str, list[pytest.MarkDecorator]] = {name: [] for name in names}
        items = [
            types.SimpleNamespace(
                path=Path(__file__),
                originalname=name,
                function=None,
                add_marker=records[name].append,
            )
            for name in names
        ]
        conftest_plugin.pytest_collection_modifyitems(request.config, items)
        return records

    win_marks = _collect_for("win32")
    assert all(any(mark.name == "skip" for mark in marks) for marks in win_marks.values()), (
        win_marks
    )
    for posix_platform in ("linux", "darwin"):
        assert _collect_for(posix_platform) == {name: [] for name in names}
