"""`ragon-admin remote setup|status|remove|code|peers|revoke` (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §3, §4).

Remote access lets a client off the LAN reach its node by name, through a NetBird overlay whose
control plane runs on the node and one rented box that sees only ciphertext. Nothing changes for a
user who never runs `remote setup`: no unit, no container, no advertisement key, no port.

`setup` is idempotent: run again, it keeps the CA, the secret, the token and the peers, reissues
the two server certificates under the same CA, and redeploys the box (which is how a replaced box is set up). `remove`
undoes the box and the tunnel and keeps the node's CA and peers, so a new box under the same name
needs no re-enrolment; `--purge` deletes them too and takes the node out of the overlay.

`setup --box-only` is the first half on its own: the box is deployed and the node's CA, certificates
and tunnel key are made, but nothing runs on the node (no container, no tunnel, no NetBird client,
no sudo). It lets the box be checked before the node is touched; `setup` without it completes the rest.
"""

import base64
import contextlib
import ipaddress
import json
import os
import platform
import re
import secrets
import socket
import time
from pathlib import Path
from typing import Any, Final

from dreamference.remote.hooks_certificate import JOURNAL as HOOKS_JOURNAL
from dreamference.remote.remote_box import VERIFIED, RemoteBox
from dreamference.remote.remote_box_refused_error import RemoteBoxRefusedError
from dreamference.remote.remote_bundle_options import BundleOptions
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_enrolment import OLDER_CLIENT, RemoteEnrolment
from dreamference.remote.remote_former_relay import RemoteFormerRelay
from dreamference.remote.remote_hooks import LOCK_FILE, RemoteHooks
from dreamference.remote.remote_hooks import RECORD_KEY as HOOKS_RECORD_KEY
from dreamference.remote.remote_join_script import RemoteJoinScript
from dreamference.remote.remote_node_peer import RemoteNodePeer
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_relay_certificate import (
    DNS_LABEL,
    RECORD_KEYS,
    RemoteRelayCertificate,
)
from dreamference.remote.remote_settings import (
    BOX_PUBLIC_PORT,
    CODE_MINUTES,
    ENROL_PORT,
    NETBIRD_VERSION,
    NODE_PEER_PREFIXES,
    OVERLAY_DOMAIN,
    RELAY_PORT,
    SETUP_KEY_MAX_MINUTES,
    STUN_PORT,
    TUNNEL_UNIT,
    RemoteSettings,
)
from dreamference.remote.remote_tunnel import RemoteTunnel
from dreamference.remote.remote_unfinished_box import NOTE_FILE, RemoteUnfinishedBox
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

STORE_KEY_BYTES = 32
RENEW_DAYS = 30
ACTIVE = "active"
ABSENT = "absent"
WITHDRAWN = "withdrawn"
SECRET_BYTES = 32
DOT = "."
ERROR = "error"
YES = "yes"
ED25519 = "ssh-ed25519 "
MAX_DNS_NAME = 253
PACKAGE_TOOLS = ("apt", "dnf")

# What `remote.json` holds that this version writes. A setup rerun rebuilds or carries each by its own
# rule; any other field is a later version's (`RemoteAccess._carried`).
KNOWN_KEYS: Final[frozenset[str]] = frozenset(
    {
        "dns_name", "ssh", "overlay_name", "overlay_domain", "netbird_version", "ca_scope", "set_up",
        "node_peer", "peer_check_pending", "box_only", "public_certificate", *RECORD_KEYS,
        HOOKS_RECORD_KEY, HOOKS_JOURNAL,
    }
)  # fmt: skip


class RemoteAccess:
    """The commands."""

    # -- seams the tests replace ------------------------------------------------------------------

    @classmethod
    def _confirm(cls, question: str) -> bool:
        try:
            return input(f"{question} [y/N] ").strip().lower() in ("y", "yes")
        except EOFError:
            return False

    @classmethod
    def _node_id(cls) -> str | None:
        from dreamference.node.node_identity import NodeIdentity

        return NodeIdentity.read()

    @classmethod
    def _advertise(cls, overlay_name: str | None) -> None:
        from dreamference.node.node_service_file import NodeServiceFile

        NodeServiceFile.update(remote=overlay_name)

    # -- setup ------------------------------------------------------------------------------------

    @classmethod
    def ssh_destination_problem(cls, ssh_to: str) -> str | None:
        """Why `--ssh` cannot name the box, if it cannot.

        Args:
            ssh_to: What `--ssh` named.

        Returns:
            Optional[str]: Why it will not do, or None. An address is refused: nothing in remote
            access writes one down, so the user names the box by a `Host` alias instead.
        """
        if not ssh_to or any(c.isspace() for c in ssh_to) or ssh_to.startswith("-"):
            return f"{ssh_to!r} is not an SSH destination."
        host = ssh_to.rpartition("@")[2].strip("[]")
        try:
            ipaddress.ip_address(host)
        except ValueError:
            return None
        return (
            f"{ssh_to!r} is an address, and remote access writes no address down. "
            "Give the box a Host alias in ~/.ssh/config and name that."
        )

    @classmethod
    def plan_lines(
        cls,
        dns_name: str,
        overlay_name: str,
        ssh_to: str | None = None,
        box_only: bool = False,
        scope: str | None = None,
    ) -> list[str]:
        """What `setup` says before it asks.

        Args:
            dns_name: The box's public DNS name.
            overlay_name: The node's overlay name.
            ssh_to: The user's SSH destination for the box, when not the DNS name.
            box_only: Only the box (`setup --box-only`).
            scope: The domain a new CA would be constrained to; the box's name when not given.

        Returns:
            List[str]: What `setup` will change, said before anything is done.
        """
        over = f"over your SSH ({'ssh ' + (ssh_to or dns_name)}, root or passwordless sudo)"
        node = (
            [
                "  On this node, files only (nothing runs here, no sudo):",
                "    - the node's certificate authority (name-constrained to "
                f"{dns_name} and the relay's name, nothing else) if there is none, and certificates from it",
                "    - the relay's shared secret and the tunnel's SSH key",
            ]
            if box_only
            else [
                "  On this node:",
                "    - make the node's certificate authority (name-constrained to "
                f"{dns_name} and the relay's name, nothing else) if there is none, and certificates from it",
                "    - run NetBird's management and signal as the container dreamference-remote, on loopback",
                f"    - keep an SSH tunnel to {dns_name} (user unit {TUNNEL_UNIT})",
                "    - install NetBird's client and the CA (one sudo) and join the overlay as "
                f"{overlay_name}",
            ]
        )
        return [
            f"Remote access through {dns_name} (NetBird {NETBIRD_VERSION}){', the box only' if box_only else ''}. "
            "This will:",
            *node,
            f"  On {dns_name}, {over}:",
            "    - install haproxy (the only package) on 443, TCP only, passing the box's own name to the tunnel",
            f"    - install NetBird's relay with STUN (ports {RELAY_PORT} TCP/UDP and {STUN_PORT} UDP), a pinned "
            "binary",
            "    - add the account ragon-tunnel, which may only hold the tunnel's listener",
            f"    - open {BOX_PUBLIC_PORT}/tcp, {RELAY_PORT}/tcp+udp and {STUN_PORT}/udp in its firewall if ufw or "
            "firewalld runs",
            "  Nothing else is installed on the box, and it never holds a key of the overlay.",
        ]

    @classmethod
    @RemoteRecordError.said
    @RemoteBoxRefusedError.said
    def setup(
        cls,
        dns_name: str,
        yes: bool = False,
        ssh_to: str | None = None,
        box_only: bool = False,
        ca_scope: str | None = None,
        narrow_ca: bool = False,
    ) -> int:
        """Sets up remote access, or brings it up to date.

        Args:
            dns_name: The box's public DNS name; `ssh <dns-name>` must work, or `ssh <ssh_to>`.
            yes: Do not ask before starting, and never wait for a sudo password.
            ssh_to: The user's SSH destination for the box (a `Host` alias) when it is not the DNS
                name; remembered in `remote.json` for `status` and `remove`.
            box_only: Deploy the box and stop: nothing runs on the node.
            ca_scope: The domain a new CA may sign under; by default the parent of the box's name
                (`remote.dreamference.ai` → `dreamference.ai`). Ignored once the CA exists.
            narrow_ca: Remake a wide (pre-0.9.11) CA, or one that does not name its curve,
                constrained to the control plane's and the relay's names and reissue the
                certificates; every enrolled client must join again.

        Returns:
            int: The exit status.
        """
        run, code = cls._setup_inputs(dns_name, ssh_to, ca_scope)
        if run is None:
            return code
        for line in cls.plan_lines(
            run["dns_name"], run["overlay_name"], run["ssh_to"], box_only, run["scope"]
        ):
            print(line)
        shown = cls._hooks_to_close(run)
        for name in shown[1]:
            print(f"  On {shown[0]}: close the hooks name {name}")
        if not yes and not cls._confirm("Go ahead?"):
            print("Nothing changed.")
            return 1
        with RemoteHooks.lock():
            # `hooks on|off` or another setup may have changed the record since: read it again.
            run, code = cls._setup_inputs(dns_name, ssh_to, ca_scope)
            if run is None:
                return code
            found = cls._hooks_to_close(run)
            if found != shown:
                print("❌ What setup would close is not what its plan showed: nothing was changed.")
                for when, (old, names) in (("The plan", shown), ("Now", found)):
                    closes = f"the hooks name {' and '.join(names)}" if names else "no hooks name"
                    print(f"   {when}: {f'{closes} on {old}' if old else 'no other box'}")
                print("   To see the new plan, run `ragon-admin remote setup` again.")
                return 1
            run["yes"] = yes
            run["narrow_ca"] = narrow_ca
            return cls._setup_stages(run, box_only)

    @classmethod
    def _setup_stages(cls, run: dict[str, Any], box_only: bool) -> int:
        """What `setup` does after the answer, with the hooks lock held to the end.

        Args:
            run: The run's facts, read under the lock.
            box_only: Deploy the box and stop.

        Returns:
            int: The exit status.
        """
        if not cls._stage_box_facts(run):
            return 1
        existing = run["existing"]
        if existing and existing["dns_name"] != run["dns_name"]:
            if not RemoteHooks.close_before_switch(existing, run["dns_name"]):
                return 1
            run["existing"] = RemoteSettings.read()
        elif existing and existing.get(HOOKS_RECORD_KEY) and RemoteHooks.stays_closed(existing):
            print(
                f"⚠️  The hooks name {existing[HOOKS_RECORD_KEY]} was closed and stays closed: "
                f"{RemoteHooks.reopen_hint(existing)}."
            )
        if not cls._stage_certificates(run):
            return 1
        if box_only:
            return cls._setup_box_only(run)
        stages = (cls._stage_control_plane, cls._stage_box, cls._stage_tunnel, cls._stage_node_peer)
        return 0 if all(stage(run) for stage in stages) else 1

    @staticmethod
    def _hooks_to_close(run: dict[str, Any]) -> tuple[str | None, list[str]]:
        """The old box that `setup` leaves, and the hooks names it closes there first.

        Args:
            run: The facts of `_setup_inputs`.

        Returns:
            tuple[str | None, list[str]]: The box and the names as they are printed; no box and no
            name when the setup is the first or stays on its box.
        """
        existing = run["existing"]
        if not existing or existing["dns_name"] == run["dns_name"]:
            return None, []
        return existing["dns_name"], RemoteHooks.names_to_close(existing)

    @classmethod
    def _setup_inputs(
        cls, dns_name: str, ssh_to: str | None, ca_scope: str | None
    ) -> tuple[dict[str, Any] | None, int]:
        """Checks what `setup` was given against this machine and what is set up already.

        Args:
            dns_name: The box's public DNS name, as typed.
            ssh_to: `--ssh`, or None.
            ca_scope: `--ca-scope`, or None.

        Returns:
            tuple[dict[str, Any] | None, int]: The run's facts so far, or None and the exit status
            (the reason printed).
        """
        dns_name = dns_name.strip().lower().rstrip(".")
        scope = (ca_scope or RemoteSettings.default_ca_scope(dns_name)).strip().lower().strip(".")
        labels = dns_name.split(DOT)
        if (
            len(labels) < 2  # noqa: PLR2004 - a label and a domain
            or len(dns_name) > MAX_DNS_NAME
            or not all(DNS_LABEL.fullmatch(label) for label in labels)
            or labels[-1].isdigit()  # a dotted address: no top-level domain is numeric
        ):
            print(
                f"❌ {dns_name!r} is not a DNS name (an address is refused: remote access writes none down). "
                "Give the box's public name, e.g. remote.example.org."
            )
            return None, 2
        reason = RemoteSettings.unsafe_host_reason(dns_name) or (
            None
            if RemoteSettings.in_scope(dns_name, scope)
            else f"is not under the CA scope {scope}"
        )
        if reason:
            print(f"❌ {dns_name} {reason}. Nothing was set up.")
            return None, 2
        node_id = cls._node_id()
        if not node_id:
            print(
                "❌ This machine is not a Ragon node yet (it has no node id). "
                "Start its model server once: ragon-admin server start"
            )
            return None, 1
        existing = RemoteSettings.read()
        cls._judge_records(existing)
        if (
            existing
            and existing["dns_name"] != dns_name
            and RemoteCertificateAuthority.ca_certificate().is_file()
            and not RemoteCertificateAuthority.permits(dns_name)
        ):
            print(
                f"❌ Remote access is set up through {existing['dns_name']}, and the node's CA may not sign "
                f"{dns_name}.\n   A box under another name needs a new CA and a new enrolment of every client:\n"
                f"   ragon-admin remote remove --purge, then ragon-admin remote setup {dns_name}"
            )
            return None, 1
        if ssh_to is None and existing and existing["dns_name"] == dns_name:
            ssh_to = existing.get("ssh")
        ssh_to = (ssh_to or "").strip() or None
        if ssh_to == dns_name:
            ssh_to = None
        problem = cls.ssh_destination_problem(ssh_to) if ssh_to is not None else None
        if problem:
            print(f"❌ {problem}")
            return None, 2
        run: dict[str, Any] = {
            "dns_name": dns_name, "scope": scope, "ssh_to": ssh_to, "node_id": node_id,
            "existing": existing, "overlay_name": RemoteSettings.overlay_name(node_id),
        }  # fmt: skip
        return run, 0

    @staticmethod
    def _judge_records(existing: dict[str, Any] | None) -> None:
        """Reads what the stages of `setup` keep, or make when it is absent, before anything changes.

        Args:
            existing: `remote.json`, or None.

        Raises:
            RemoteRecordError: One of them is there and cannot be used. A new one in its place would
                cut off what the old one belongs to: the store, the relay, the peers.
        """
        from dreamference.remote.remote_public_record import RemotePublicRecord

        RemoteHooks.refuse_unusable(existing)
        RemotePublicRecord.read()
        for secret in ("relay-secret", "store-key", "admin-token"):
            RemoteSettings.read_private(secret)

    @staticmethod
    def _judge_control_plane_secrets() -> None:
        """Reads the secrets the control plane's configuration is written from, before the box changes.

        A relay command deploys the box first and writes that configuration after it.

        Raises:
            RemoteRecordError: One of them is there and cannot be used.
        """
        for secret in ("relay-secret", "store-key"):
            RemoteSettings.read_private(secret)

    @classmethod
    def _stage_box_facts(cls, run: dict[str, Any]) -> bool:
        """Asks the box what it is: reachable, root, its architecture, packages and host key.

        Args:
            run: The run's facts, given `facts` here.

        Returns:
            bool: Whether the box can take the setup (the reason printed when not).
        """
        dns_name = run["dns_name"]
        destination = run["ssh_to"] or dns_name
        facts = RemoteBox.probe(dns_name, ssh_to=run["ssh_to"])
        run["facts"] = facts
        if ERROR in facts:
            problem = (
                f"`ssh {destination}` did not work: {facts[ERROR]}\n   Set it up so that `ssh {destination}` "
                "logs in with your key (or name a Host alias with --ssh), then run this again."
            )
        elif facts.get("root") != YES:
            problem = f"On {dns_name} you are neither root nor allowed passwordless sudo; the setup needs one."
        elif not facts.get("arch"):
            problem = (
                f"{dns_name} is neither amd64 nor arm64; NetBird's relay is pinned for those two."
            )
        elif facts.get("packages") not in PACKAGE_TOOLS:
            problem = f"{dns_name} has neither apt nor dnf to install haproxy from."
        elif not facts.get("host_key", "").startswith(ED25519):
            problem = f"{dns_name} has no ed25519 host key for the tunnel to check."
        elif refused := RemoteBox.refusal(dns_name, ssh_to=run["ssh_to"]):
            problem = refused
        else:
            return True
        print(f"❌ {problem}")
        return False

    @classmethod
    def _stage_certificates(cls, run: dict[str, Any]) -> bool:
        """The CA (once, for the control plane's host and the relay's), the two certificates and the relay's secret.

        Args:
            run: The run's facts, given `control`, `relay` and `secret` here.

        Returns:
            bool: Whether all exist afterwards.
        """
        print("🔐 Certificates…")
        names = list(dict.fromkeys([run["dns_name"], RemoteSettings.relay_name(run["dns_name"])]))
        wide = RemoteCertificateAuthority.is_wide(names)
        unnamed = RemoteCertificateAuthority.spells_out_its_curve(
            RemoteCertificateAuthority.ca_certificate()
        )
        if wide or unnamed:
            if run.get("narrow_ca"):
                print(
                    f"🔐 Remaking the CA for {', '.join(names)}; every enrolled client must join again."
                )
                if not RemoteCertificateAuthority.rotate(names):
                    return False
            elif unnamed:
                print(f"⚠️  {RemoteCertificateAuthority.curve_notice(run['dns_name'])}")
            else:
                print(f"⚠️  {RemoteCertificateAuthority.wide_notice(run['dns_name'])}")
        if not RemoteCertificateAuthority.ensure(names):
            return False
        run["control"] = RemoteCertificateAuthority.issue("control-plane", [run["dns_name"]])
        run["relay"] = RemoteCertificateAuthority.issue("relay", [run["dns_name"]])
        if run["control"] is None or run["relay"] is None:
            return False
        run["secret"] = RemoteSettings.read_private("relay-secret") or secrets.token_hex(
            SECRET_BYTES
        )
        RemoteSettings.write_private("relay-secret", run["secret"] + "\n")
        return True

    @classmethod
    def _stage_control_plane(cls, run: dict[str, Any]) -> bool:
        """The control plane's files and container, and a valid management token.

        Args:
            run: The run's facts, given `token` here.

        Returns:
            bool: Whether the control plane answers with a token.
        """
        print("🧭 Control plane…")
        store_key = (
            RemoteSettings.read_private("store-key")
            or base64.b64encode(secrets.token_bytes(STORE_KEY_BYTES)).decode()
        )
        RemoteSettings.write_private("store-key", store_key + "\n")
        control = run["control"]
        public = RemotePublicCertificate.files(run["dns_name"])
        if RemoteSettings.public_certificate() and all(path.is_file() for path in public):
            # The public certificate stays the control plane's across a rerun (spec §15).
            control = public
        RemoteControlPlane.write_files(
            run["dns_name"],
            run["secret"],
            store_key,
            control[0].read_text(),
            control[1].read_text(),
        )
        token = cls._control_plane_token(run["dns_name"], run["node_id"])
        if not token:
            print(
                "❌ No management token: the control plane was set up before, and its token is lost.\n"
                "   ragon-admin remote remove --purge starts over."
            )
            return False
        RemoteSettings.write_private("admin-token", token + "\n")
        run["token"] = token
        return True

    @classmethod
    def _stage_box(cls, run: dict[str, Any]) -> bool:
        """Deploys the box's half and pins its host key for the tunnel.

        Args:
            run: The run's facts.

        Returns:
            bool: Whether the box is deployed.
        """
        dns_name, facts = run["dns_name"], run["facts"]
        print(f"📦 The box ({dns_name}, {facts['arch']})…")
        tunnel_key = RemoteTunnel.public_key()
        if tunnel_key is None:
            print("❌ ssh-keygen could not make the tunnel's key.")
            return False
        relay = RemoteRelayCertificate.box_files(dns_name, run["relay"])
        # Noted before anything changes there, so `remove` finds the box when this fails half way.
        with RemoteUnfinishedBox.changing(dns_name, run["ssh_to"]):
            deployed = RemoteBox.deploy(
                dns_name, facts["arch"], facts["packages"], run["secret"], relay[0], relay[1], tunnel_key,
                ssh_to=run["ssh_to"], **cls._hooks_kwargs(run),
            )  # fmt: skip
        if not deployed:
            return False
        RemoteTunnel.write_known_host(dns_name, facts["host_key"])
        return True

    @classmethod
    def _hooks_kwargs(cls, run: dict[str, Any]) -> dict[str, str]:
        """`deploy`'s `hooks_name` argument, present only when hooks are on for this box."""
        name = cls._hooks_name(run)
        return {"hooks_name": name} if name else {}

    @staticmethod
    def _hooks_name(run: dict[str, Any]) -> str | None:
        """The hooks name that is open on this same box, which a rerun must keep open."""
        existing = run.get("existing") or {}
        name = existing.get(HOOKS_RECORD_KEY)
        if (
            existing.get("dns_name") != run["dns_name"]
            or not isinstance(name, str)
            or not name
            or RemoteHooks.stays_closed(existing)
        ):
            return None
        return name

    @classmethod
    def _carried(cls, existing: dict[str, Any] | None, dns_name: str) -> dict[str, Any]:
        """What a setup rerun keeps of the old `remote.json`.

        What `remote certificate` recorded survives (spec §15). A hooks name and its cleanup record
        (what `hooks off` puts back in the DNS) belong to the box the name was opened on: a rerun on
        the same box keeps both; another box starts without them (`close_before_switch`). So do the
        fields this version does not know: a later one wrote them about that box.

        Args:
            existing: The old record, or None.
            dns_name: The box this run sets up.

        Returns:
            dict[str, Any]: The keys to copy into the new record.
        """
        old = existing or {}
        carried = {key: old[key] for key in ("public_certificate", *RECORD_KEYS) if old.get(key)}
        if old.get("dns_name") == dns_name:
            carried |= {key: old[key] for key in (HOOKS_RECORD_KEY, HOOKS_JOURNAL) if old.get(key)}
            carried |= {key: value for key, value in old.items() if key not in KNOWN_KEYS}
        return carried

    @classmethod
    def _stage_tunnel(cls, run: dict[str, Any]) -> bool:
        """Starts the tunnel's user unit.

        Args:
            run: The run's facts.

        Returns:
            bool: Whether systemd started it.
        """
        print("🚇 Tunnel…")
        hooks_name = cls._hooks_name(run)
        if not (
            RemoteTunnel.install(run["dns_name"], hooks=True)
            if hooks_name is not None
            else RemoteTunnel.install(run["dns_name"])
        ):
            if hooks_name is not None:
                box_record: dict[str, Any] = {"dns_name": run["dns_name"]}
                if run.get("ssh_to"):
                    box_record["ssh"] = run["ssh_to"]
                RemoteHooks.rollback_reopen(box_record, hooks_name)
            print(f"❌ systemd did not start {TUNNEL_UNIT}: journalctl --user -u {TUNNEL_UNIT}")
            return False
        return True

    @classmethod
    def _refresh_gate_leaf(cls) -> bool:
        """Issue and stage the gate leaf under the existing CA for the next TLS handshake."""
        from dreamference.vllm_server.model_gate import GATE_DIR
        from dreamference.vllm_server.model_gate_tls import (
            CA_CERT,
            CA_KEY,
            STAGED_DIR,
            ModelGateTls,
        )

        folder = ModelGateTls.directory()
        try:
            staged_ca = GATE_DIR / STAGED_DIR / CA_CERT
            if staged_ca.exists() and staged_ca.read_bytes() != (folder / CA_CERT).read_bytes():
                raise ValueError("the gate and the stored node CA differ; restore the node CA")
            if (folder / CA_CERT).exists() != (folder / CA_KEY).exists():
                raise ValueError("the node CA is incomplete; restore it before running setup")
            return ModelGateTls.stage(ModelGateTls.ensure(folder), GATE_DIR)
        except (ImportError, OSError, ValueError) as exc:
            print(f"❌ Could not update the gate certificate: {exc}")
            return False

    @classmethod
    def _stage_node_peer(cls, run: dict[str, Any]) -> bool:
        """Enrols the node as a peer (once), checks its name and writes `remote.json`.

        Args:
            run: The run's facts.

        Returns:
            bool: Whether the node is a peer under its own name.
        """
        dns_name, overlay_name = run["dns_name"], run["overlay_name"]
        record: dict[str, Any] = {
            "dns_name": dns_name, "overlay_name": overlay_name, "overlay_domain": OVERLAY_DOMAIN,
            "netbird_version": NETBIRD_VERSION, "ca_scope": run["scope"],
            "set_up": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        }  # fmt: skip
        if run["ssh_to"]:
            record["ssh"] = run["ssh_to"]
        record.update(cls._carried(run["existing"], dns_name))
        enrolled = RemoteSettings.enrolled_overlay_name(run["node_id"], run["existing"])
        if (
            not enrolled
            and not (run["existing"] or {}).get("node_peer")
            and not cls._join_node(run)
        ):
            RemoteSettings.write(record)
            RemoteUnfinishedBox.settle(record)
            print(
                "⚠️  The box and the tunnel are up, but this node did not join the overlay. "
                f"Run ragon-admin remote setup {dns_name} again."
            )
            return False
        expected = enrolled or overlay_name
        label, absent = cls._confirm_peer_name(run, expected, recover=enrolled is not None)
        if label != expected:
            # A missing or ambiguous management response gives no new ownership evidence.
            # A definite mismatch withdraws the advert and SAN but never renames the peer.
            if label is not None or absent or not enrolled:
                record.update(
                    overlay_name=expected,
                    overlay_domain=expected.split(".", 1)[1],
                    peer_check_pending=True,
                )
                RemoteSettings.write(record)
                RemoteUnfinishedBox.settle(record)
                if enrolled:
                    cls._refresh_gate_leaf()
                    cls._advertise(None)
            print(
                f"❌ Management names this node {label or 'nothing'}, not {expected}; clients find the node "
                "only by the latter. `ragon-admin remote peers` shows the peers; remove a stale one with "
                f"`remote revoke`, then run ragon-admin remote setup {dns_name} again."
            )
            return False
        record["overlay_name"] = label
        record["overlay_domain"] = expected.split(".", 1)[1]
        record["node_peer"] = True
        RemoteSettings.write(record)
        RemoteUnfinishedBox.settle(record)
        if not cls._refresh_gate_leaf():
            return False
        cls._advertise(label)
        print(f"✅ Remote access is up. This node is {label} in the overlay.")
        print("   To enrol a laptop: on the node's LAN, run `ragon-admin remote code` here,")
        print("   then `ragon node remote join --code <the full pairing code>` on the laptop.")
        return True

    @classmethod
    def _confirm_peer_name(
        cls, run: dict[str, Any], expected: str, *, recover: bool
    ) -> tuple[str | None, bool]:
        """Check management's assignment and recover a deleted peer under its original name."""
        peer_name = expected.split(".", 1)[0]
        label, absent = cls._poll_peer_inventory(run["dns_name"], run["token"], peer_name)
        pending = (run["existing"] or {}).get("peer_check_pending") is True
        retry = absent or (pending and label is not None and label != expected)
        if recover and retry and cls._join_node(run, peer_name):
            label = cls.node_label(run["dns_name"], run["token"], peer_name)
        return label, absent

    @classmethod
    def _join_node(cls, run: dict[str, Any], peer_name: str | None = None) -> bool:
        """Mints the node's one-time key and brings its client up with it.

        Args:
            run: The run's facts.
            peer_name: Existing peer label to retain on re-enrolment.

        Returns:
            bool: Whether `netbird up` succeeded.
        """
        print("🌐 This node joins the overlay…")
        key = RemoteControlPlane.setup_key(run["dns_name"], run["token"], f"node {run['node_id']}")
        return key is not None and RemoteNodePeer.enrol(
            RemoteCertificateAuthority.ca_certificate(),
            RemoteSettings.management_url(run["dns_name"]),
            key,
            run["node_id"],
            run["yes"],
            peer_name=peer_name,
        )

    @classmethod
    def _control_plane_token(cls, dns_name: str, node_id: str) -> str | None:
        """Starts the control plane and returns a valid token.

        Made once, on the start that alone allows `/api/setup` to give one, else renewed.

        Args:
            dns_name: The box's public DNS name.
            node_id: The node's id.

        Returns:
            str | None: The token, or None (the reason printed).
        """
        if not RemoteControlPlane.start(setup_pat=False):
            return None
        needs_setup = RemoteControlPlane.wait_ready(dns_name)
        if needs_setup is None:
            print(
                "❌ The control plane did not answer on loopback. `docker logs dreamference-remote` says why."
            )
            return None
        if not needs_setup:
            token = RemoteSettings.read_private("admin-token")
            return (RemoteControlPlane.renew_token(dns_name, token) or token) if token else None
        return cls._bootstrap_token(dns_name, node_id)

    @classmethod
    def _bootstrap_token(cls, dns_name: str, node_id: str) -> str | None:
        """Makes the owner and the token, on the one start that allows `/api/setup` to give one.

        That start is on loopback with no tunnel: a store lost while the tunnel kept running would
        otherwise offer `/api/setup` to anyone through the box. `_stage_tunnel` starts it again.

        Args:
            dns_name: The box's public DNS name.
            node_id: The node's id.

        Returns:
            str | None: The token, or None (the reason printed).
        """
        if RemoteTunnel.state() != ABSENT and not RemoteTunnel.stop():
            print("❌ The control plane needs its owner made again, and the tunnel would not stop.")
            return None
        if (
            not RemoteControlPlane.start(setup_pat=True)
            or RemoteControlPlane.wait_ready(dns_name) is None
        ):
            return None
        token = RemoteControlPlane.bootstrap(dns_name, RemoteSettings.node_peer_name(node_id))
        if (
            not RemoteControlPlane.start(setup_pat=False)
            or RemoteControlPlane.wait_ready(dns_name) is None
        ):
            return None
        return token

    @classmethod
    def _setup_box_only(cls, run: dict[str, Any]) -> int:
        """`setup --box-only` after the checks and the certificates.

        The tunnel's key, the box, the tunnel's known-hosts file and `remote.json`. Nothing starts
        on the node.

        Args:
            run: The run's facts (`setup`'s stages so far).

        Returns:
            int: The exit status.
        """
        dns_name, ssh_to, facts = run["dns_name"], run["ssh_to"], run["facts"]
        secret, existing = run["secret"], run["existing"]
        relay = RemoteRelayCertificate.box_files(dns_name, run["relay"])
        overlay_name = run["overlay_name"]
        print(f"📦 The box ({dns_name}, {facts['arch']})…")
        tunnel_key = RemoteTunnel.public_key()
        if tunnel_key is None:
            print("❌ ssh-keygen could not make the tunnel's key.")
            return 1
        with RemoteUnfinishedBox.changing(dns_name, ssh_to):
            deployed = RemoteBox.deploy(
                dns_name,
                facts["arch"],
                facts["packages"],
                secret,
                relay[0],
                relay[1],
                tunnel_key,
                ssh_to=ssh_to,
                **cls._hooks_kwargs(run),
            )
        if not deployed:
            return 1
        RemoteTunnel.write_known_host(dns_name, facts["host_key"])
        # A setup that already went further keeps its record: only the box was redeployed. A box
        # under another name is another box, and the rest is still to be done for it.
        record: dict[str, Any] = (
            dict(existing)
            if existing
            and (existing.get("node_peer") or existing.get("peer_check_pending"))
            and existing.get("dns_name") == dns_name
            else {
                "dns_name": dns_name,
                "overlay_name": overlay_name,
                "overlay_domain": OVERLAY_DOMAIN,
                "netbird_version": NETBIRD_VERSION,
                "box_only": True,
            }
        )
        record["set_up"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
        record.update(cls._carried(existing, dns_name))
        record.pop("ssh", None)
        if ssh_to:
            record["ssh"] = ssh_to
        RemoteSettings.write(record)
        RemoteUnfinishedBox.settle(record)
        again = f"ragon-admin remote setup {dns_name}" + (f" --ssh {ssh_to}" if ssh_to else "")
        print(
            f"✅ The box is deployed: haproxy on {BOX_PUBLIC_PORT} passes {dns_name} to the tunnel's listener, "
            f"the relay listens on {RELAY_PORT} and STUN on {STUN_PORT}."
        )
        if record.get("box_only"):
            print(
                "   Nothing runs on this node yet. To finish (the control plane, the tunnel, this node's peer):"
            )
            print(f"   {again}")
        return 0

    @classmethod
    def node_label(cls, dns_name: str, token: str, peer_name: str, seconds: int = 30) -> str | None:
        """Asks management which overlay name it gave the node.

        It may change a name (a suffix for a duplicate), and clients find the node only by
        `ragon-<id>.<domain>`.

        Args:
            dns_name: The box's public DNS name.
            token: The management token.
            peer_name: The node's peer name.
            seconds: How long to wait for the peer to appear.

        Returns:
            Optional[str]: The node peer's overlay name, or None when it is not there.
        """
        label, _ = cls._poll_peer_inventory(dns_name, token, peer_name, seconds)
        return label

    @classmethod
    def _poll_peer_inventory(
        cls, dns_name: str, token: str, peer_name: str, seconds: int = 30
    ) -> tuple[str | None, bool]:
        """Wait for a peer and report absence only from the final valid inventory."""
        deadline = time.monotonic() + seconds
        while True:
            peers = RemoteControlPlane.peers(dns_name, token)
            if peers is not None:
                label, absent = cls._peer_assignment(peers, peer_name)
                if not absent:
                    return label, False
            if time.monotonic() >= deadline:
                return None, peers is not None
            time.sleep(2)

    @staticmethod
    def _peer_assignment(peers: list[dict[str, Any]], peer_name: str) -> tuple[str | None, bool]:
        """Return the unique assigned FQDN and distinguish absence from unusable evidence."""
        assigned = None
        for peer in peers:
            if not isinstance(peer, dict):
                return None, False
            name, label = peer.get("name"), peer.get("dns_label")
            if (
                not isinstance(name, str)
                or not name
                or name != name.strip()
                or not isinstance(label, str)
            ):
                return None, False
            fqdn = label.removesuffix(DOT)
            parts = fqdn.split(DOT)
            if (
                DOT not in fqdn
                or len(fqdn) > MAX_DNS_NAME
                or not all(DNS_LABEL.fullmatch(part) for part in parts)
            ):
                return None, False
            if name.lower() == peer_name:
                if assigned is not None:
                    return None, False
                assigned = fqdn.lower()
            elif parts[0].lower() == peer_name:
                return None, False
        return assigned, assigned is None

    # -- status, peers, revoke --------------------------------------------------------------------

    @staticmethod
    def _box_unit_lines(dns_name: str, ssh_to: str | None) -> bool:
        """Prints the state of haproxy and of each relay service on the box.

        Args:
            dns_name: The box's name.
            ssh_to: The box's SSH destination, when it is not its name.

        Returns:
            bool: Whether haproxy and one relay run.
        """
        units = RemoteBox.unit_states(dns_name, ssh_to=ssh_to)
        if units is None:
            print(f"Box units:  `ssh {ssh_to or dns_name}` did not answer")
            return False
        print("Box units:  " + ", ".join(f"{name} {state}" for name, state in units.items()))
        if advice := RemoteFormerRelay.advice(units):
            print(f"            ⚠️ {advice}")
        return RemoteFormerRelay.units_ok(units)

    @classmethod
    @RemoteRecordError.said
    def status(cls) -> int:
        """Prints the tunnel's state, the box's units, the CA's expiry and the peers.

        Returns:
            int: 0 when everything answers, 1 when something does not, 3 when not set up.
        """
        record = RemoteSettings.read()
        if record is None:
            print("Remote access is not set up (ragon-admin remote setup <box's DNS name>).")
            return 3
        dns_name = record["dns_name"]
        ssh_to = record.get("ssh")
        print(f"Box:        {dns_name}" + (f" (ssh {ssh_to})" if ssh_to else ""))
        healthy = cls._box_unit_lines(dns_name, ssh_to)
        port = RemoteBox.check_public_port(dns_name, RemoteCertificateAuthority.ca_certificate())
        healthy &= port == {"own": "verified", "other": "closed"}
        print(f"Port {BOX_PUBLIC_PORT}:   {RemoteBox.public_port_line(port)}")
        public = RemoteSettings.public_certificate()
        # With a public certificate the node CA's one left to watch is the relay's.
        expiry = RemoteCertificateAuthority.expiry(
            RemoteSettings.path("certs", "relay.crt" if public else "control-plane.crt")
        )
        if RemoteCertificateAuthority.is_wide(
            list(dict.fromkeys([dns_name, RemoteSettings.relay_name(dns_name)]))
        ):
            print(f"Node CA:    ⚠️ {RemoteCertificateAuthority.wide_notice(dns_name)}")
        if expiry is not None:
            days = int((expiry.timestamp() - time.time()) // 86400)
            print(
                ("Node CA certificates (the relay's)" if public else "Certificates")
                + f": valid {days} more days"
                + ("  ⚠️ run `ragon-admin remote setup` to reissue" if days < RENEW_DAYS else "")
            )
        if public:
            healthy &= cls._public_certificate_lines()
        if record.get("relay_name"):
            healthy &= cls._relay_certificate_lines(record["relay_name"])
        if record.get("box_only"):
            print("This node:  not set up yet (--box-only): no control plane, no tunnel, no peer.")
            print(
                f"            ragon-admin remote setup {dns_name}"
                + (f" --ssh {ssh_to}" if ssh_to else "")
                + " finishes it."
            )
            return 1
        print(f"This node:  {record.get('overlay_name')} (overlay {record.get('overlay_domain')})")
        tunnel = RemoteTunnel.state()
        healthy &= tunnel == ACTIVE
        print(f"Tunnel:     {tunnel} ({TUNNEL_UNIT})")
        print(
            f"Control:    {'running' if RemoteControlPlane.running() else 'NOT running'} (dreamference-remote)"
        )
        healthy &= RemoteControlPlane.running()
        token = RemoteSettings.read_private("admin-token")
        peers = RemoteControlPlane.peers(dns_name, token) if token else None
        if peers is None:
            healthy = False
            print("Peers:      management did not answer")
        else:
            connected = sum(1 for peer in peers if peer.get("connected"))
            print(
                f"Peers:      {len(peers)} enrolled, {connected} connected (ragon-admin remote peers)"
            )
            for line in cls.squatter_lines(peers, record):
                healthy = False
                print(line)
        return 0 if healthy else 1

    @classmethod
    def _public_certificate_lines(cls) -> bool:
        """Prints the public certificate's issuer, days left and renewal timer.

        Returns:
            bool: False when it is missing, nearly expired, or nothing renews it.
        """
        facts = RemotePublicCertificate.describe(RemotePublicCertificate.served_files()[0])
        timer = RemotePublicCertificate.timer_state()
        if facts is None:
            print("Public cert: ❌ the control plane's certificate cannot be read")
            return False
        warning = (
            "  ⚠️ due: ragon-admin remote certificate renew" if facts["days"] < RENEW_DAYS else ""
        )
        print(f"Public cert: {facts['issuer']}, valid {facts['days']} more days{warning}")
        print(f"Renewal:    {timer} (ragon-remote-certificate.timer, daily)")
        return facts["days"] >= 0 and timer == ACTIVE

    @classmethod
    def _relay_certificate_lines(cls, relay_name: str) -> bool:
        """Prints the relay's own certificate: issuer, days left, and whether the box presents it.

        Args:
            relay_name: The relay's own public name.

        Returns:
            bool: False when the box does not present lego's current relay certificate, or it expires.
        """
        certificate = RemotePublicCertificate.files(relay_name)[0]
        facts = RemotePublicCertificate.describe(certificate)
        outcome = RemoteBox._handshake(
            relay_name, RELAY_PORT, relay_name, None,
            expected=RemotePublicCertificate.fingerprint(certificate),
        )  # fmt: skip
        if facts is None:
            print(f"Relay cert: ❌ the relay's certificate for {relay_name} cannot be read")
            return False
        presented = (
            "presented by the box"
            if outcome == VERIFIED
            else f"❌ the box does not present it ({outcome})"
        )
        print(
            f"Relay cert: {facts['issuer']}, valid {facts['days']} more days, {presented} ({relay_name})"
        )
        return outcome == VERIFIED and facts["days"] >= 0

    # -- the public certificate (spec §15) ---------------------------------------------------------

    @classmethod
    @RemoteRecordError.said
    def certificate_issue(cls, staging: bool = False) -> int:
        """Gets the public certificate for the box's name and puts it in front of the control plane.

        With `staging`, only proves the DNS-01 flow against Let's Encrypt's staging CA: its
        certificate is kept in `acme-staging/` and never served (no peer trusts it).

        Args:
            staging: Let's Encrypt's staging CA, for a test.

        Returns:
            int: The exit status.
        """
        # Like every certificate command: `remote.json` is read, changed and written under the lock of
        # the hooks commands and of `remote setup`, so none of them undoes what another recorded.
        with RemoteHooks.lock():
            return cls._certificate_issue(staging)

    @classmethod
    def _certificate_issue(cls, staging: bool) -> int:
        record = RemoteSettings.read()
        if record is None or record.get("box_only"):
            print("❌ Remote access is not set up on this node (ragon-admin remote setup).")
            return 3
        dns_name = record["dns_name"]
        where = (
            "Let's Encrypt's staging CA (a test; nothing is served)" if staging else "Let's Encrypt"
        )
        print(f"🔐 A public certificate for {dns_name} from {where}, by DNS-01 in Cloudflare…")
        if not RemotePublicCertificate.obtain(dns_name, staging=staging):
            return 1
        certificate = RemotePublicCertificate.files(dns_name, staging)[0]
        facts = RemotePublicCertificate.describe(certificate) or {"issuer": "?", "days": "?"}
        print(f"✅ {facts['issuer']}, valid {facts['days']} more days ({certificate})")
        if staging:
            return 0
        if RemotePublicCertificate.due(dns_name):
            print("🔁 The control plane restarts with it (peers' tunnels carry on)…")
            if not RemotePublicCertificate.install(dns_name):
                return 1
        record["public_certificate"] = True
        RemoteSettings.write(record)
        if not RemotePublicCertificate.install_timer():
            print(
                "⚠️  The renewal timer did not start (systemctl --user status ragon-remote-certificate.timer)."
            )
            return 1
        print(
            "✅ The control plane presents it; ragon-remote-certificate.timer renews it daily when due."
        )
        return 0

    @classmethod
    @RemoteRecordError.said
    def certificate_renew(cls) -> int:
        """Renews the public certificates when due; each restarts only what it must.

        The renewal timer's command; a run that finds nothing due changes nothing. A new control-plane
        certificate restarts the control plane; a new relay certificate goes to the box and restarts
        the relay alone. One failing does not stop the other, and any failure is a non-zero exit (the
        timer's unit then alerts the owner).

        Returns:
            int: The exit status.
        """
        failed = False
        with RemoteHooks.lock():
            record = RemoteSettings.read() or {}
            fault = None
            if not record.get("hooks_name"):
                fault = RemoteHooks.nameless_fault(record)
            if fault:
                print(f"❌ {fault}.")
                failed = True
            elif not (
                record.get("public_certificate")
                or record.get("relay_name")
                or record.get("hooks_name")
            ):
                print(
                    "The control plane has no public certificate "
                    "(ragon-admin remote certificate issue)."
                )
                return 0
            RemotePublicCertificate.refresh_alert(cls._certificate_names(record))
            if record.get("public_certificate"):
                failed |= not cls._renew_control_plane(record["dns_name"])
            if record.get("relay_name"):
                failed |= not cls._renew_relay(record)
        # Takes the lock itself; a name that the record now says was closed in between is no failure.
        if record.get("hooks_name"):
            renewed = RemoteHooks.renew(record)
            if renewed:
                print("✅ The hooks certificate is current on the node.")
            elif renewed is not None:
                latest = RemoteSettings.read()
                failed |= latest is None or bool(latest.get("hooks_name"))
        return 1 if failed else 0

    @staticmethod
    def _renew_relay(record: dict) -> bool:
        """Renews the relay's certificate on the box and says how it went.

        Args:
            record: The remote-access record.

        Returns:
            bool: True when the box has a current certificate.
        """
        try:
            renewed = RemoteRelayCertificate.renew(record)
        except RemoteBoxRefusedError as error:
            print(f"❌ {error}")
            return False
        if renewed:
            print("✅ The relay's certificate is current on the box.")
        return renewed

    @staticmethod
    def _certificate_names(record: dict) -> dict[str, str]:
        """The public names whose certificates `certificate_renew` keeps current.

        Args:
            record: The remote-access record.

        Returns:
            dict[str, str]: Each recorded certificate's kind (`public`, `relay`, `hooks`) and its name.
        """
        names = {}
        if record.get("public_certificate"):
            names["public"] = record["dns_name"]
        if record.get("relay_name"):
            names["relay"] = RemoteSettings.relay_name(record["dns_name"])
        if record.get("hooks_name"):
            names["hooks"] = record["hooks_name"]
        return names

    @classmethod
    def _renew_control_plane(cls, dns_name: str) -> bool:
        """The control plane's half of `certificate_renew`.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            bool: Whether the control plane serves the current certificate afterwards.
        """
        if not RemotePublicCertificate.obtain(dns_name):
            return False
        if not RemotePublicCertificate.due(dns_name):
            facts = RemotePublicCertificate.describe(RemotePublicCertificate.files(dns_name)[0])
            print(f"✅ Not due: valid {facts['days'] if facts else '?'} more days.")
            return True
        print("🔁 A new certificate: the control plane restarts with it (peers' tunnels carry on)…")
        if not RemotePublicCertificate.install(dns_name):
            return False
        print("✅ Renewed and served.")
        return True

    @classmethod
    @RemoteRecordError.said
    @RemoteBoxRefusedError.said
    def certificate_relay(cls, staging: bool = False, name: str | None = None) -> int:
        """Gives the relay a public certificate under a name of its own (spec §15.5).

        Args:
            staging: Let's Encrypt's staging CA: proves the flow, changes nothing on the box.
            name: The relay's name; by default `relay.` and the box's parent domain.

        Returns:
            int: The exit status.
        """
        with RemoteHooks.lock():
            return cls._certificate_relay(staging, name)

    @classmethod
    def _certificate_relay(cls, staging: bool, name: str | None) -> int:
        record = RemoteSettings.read()
        if record is None or record.get("box_only"):
            print("❌ Remote access is not set up on this node (ragon-admin remote setup).")
            return 3
        cls._judge_control_plane_secrets()
        dns_name = record["dns_name"]
        relay_name = (
            (name or record.get("relay_name") or RemoteSettings.default_relay_name(dns_name))
            .strip()
            .lower()
            .rstrip(".")
        )
        reason = RemoteSettings.unsafe_host_reason(relay_name)
        if reason:
            print(f"❌ {relay_name} {reason}. No client would join through it.")
            return 2
        if not RemoteRelayCertificate.valid_name(relay_name, dns_name):
            print(f"❌ {relay_name!r} cannot be the relay's name: it must differ from {dns_name}.")
            return 2
        return cls._relay_issue(record, relay_name, staging)

    @classmethod
    def _relay_issue(cls, record: dict[str, Any], relay_name: str, staging: bool) -> int:
        """`certificate_relay` once the name is fixed: DNS, certificate, box, management, timer.

        Args:
            record: `remote.json`.
            relay_name: The relay's name.
            staging: Let's Encrypt's staging CA.

        Returns:
            int: The exit status.
        """
        dns_name = record["dns_name"]
        where = "Let's Encrypt's staging CA (a test)" if staging else "Let's Encrypt"
        print(f"🔐 A public certificate for the relay, {relay_name}, from {where}…")
        # Before the challenge even in a test: a name that does not exist yet makes the resolvers answer
        # NXDOMAIN for `_acme-challenge.<name>` from their cache, and lego's propagation check times out.
        if (
            cls._box_refuses([record])
            or not RemoteRelayCertificate.ensure_addresses(relay_name, dns_name)
            or not RemoteRelayCertificate.obtain(relay_name, staging=staging)
        ):
            return 1
        certificate = RemotePublicCertificate.files(relay_name, staging)[0]
        facts = RemotePublicCertificate.describe(certificate) or {"issuer": "?", "days": "?"}
        print(f"✅ {facts['issuer']}, valid {facts['days']} more days")
        if staging:
            return 0
        print("🔁 The box's relay restarts with it; then management names the relay's new address…")
        if not RemoteRelayCertificate.switch(record, relay_name):
            print("❌ The relay was put back on the node CA's certificate.")
            return 1
        if not RemotePublicCertificate.install_timer():
            print(
                "⚠️  The renewal timer did not start (systemctl --user status ragon-remote-certificate.timer)."
            )
            return 1
        print(
            f"✅ The relay presents its own certificate at {relay_name}; peers learn the address from "
            "management and need no re-enrolment. The daily timer renews it."
        )
        return 0

    @classmethod
    @RemoteRecordError.said
    @RemoteBoxRefusedError.said
    def certificate_relay_off(cls) -> int:
        """Puts the node CA's certificate and the box's name back on the relay.

        Returns:
            int: The exit status.
        """
        with RemoteHooks.lock():
            return cls._certificate_relay_off()

    @classmethod
    def _certificate_relay_off(cls) -> int:
        record = RemoteSettings.read()
        if record is None or not record.get("relay_name"):
            print("The relay has no certificate of its own.")
            return 0
        cls._judge_control_plane_secrets()
        if not RemoteRelayCertificate.off(record):
            print("❌ Could not put the relay back (ragon-admin remote status).")
            return 1
        print("✅ The relay presents the node CA's certificate at the box's name again.")
        return 0

    @classmethod
    @RemoteRecordError.said
    def certificate_off(cls) -> int:
        """Puts the node CA's certificate back in front of the control plane, and stops renewing.

        Returns:
            int: The exit status.
        """
        with RemoteHooks.lock():
            return cls._certificate_off()

    @classmethod
    def _certificate_off(cls) -> int:
        record = RemoteSettings.read()
        if record is None:
            print("Remote access is not set up.")
            return 3
        certificate = RemoteSettings.path("certs", "control-plane.crt")
        key = RemoteSettings.path("certs", "control-plane.key")
        if not (certificate.is_file() and key.is_file()):
            print(
                "❌ The node CA's control-plane certificate is missing (ragon-admin remote setup)."
            )
            return 1
        if not (record.get("relay_name") or record.get("hooks_name")):
            # The relay's own certificate (spec §15.5) and the hooks name's are renewed by the same timer.
            RemotePublicCertificate.remove_timer()
        record["public_certificate"] = False
        RemoteSettings.write(record)
        print("🔁 The control plane restarts with the node CA's certificate…")
        if not RemotePublicCertificate.serve(
            record["dns_name"], certificate.read_text(), key.read_text()
        ):
            return 1
        print(
            "✅ The node CA's certificate is served again; clients that trust only the system store "
            "(Android) cannot reach management."
        )
        return 0

    @classmethod
    def peer_lines(cls, peers: list[dict[str, Any]]) -> list[str]:
        """The peers as `remote peers` prints them.

        Args:
            peers: Management's peers.

        Returns:
            List[str]: One line per peer: name, overlay name, connected or last seen, system.
        """
        lines = []
        for peer in sorted(peers, key=lambda entry: str(entry.get("name", ""))):
            seen = (
                "connected" if peer.get("connected") else f"last seen {peer.get('last_seen', '?')}"
            )
            lines.append(
                f"  {peer.get('name', '?'):<28} {peer.get('dns_label', ''):<52} {seen:<34} {peer.get('os', '')}"
            )
        return lines

    @classmethod
    def squatters(
        cls, peers: list[dict[str, Any]], record: dict[str, Any]
    ) -> list[tuple[str, str]]:
        """The other peers holding either of this node's overlay names (spec §16.2).

        The node's own peer is found by the label `setup` checked with management (`overlay_name`
        in `remote.json`), never by a peer name: a peer's name is its own choice. Every other peer
        whose label is `ragon-<id>.<domain>` or the legacy `mightling-<id>.<domain>` claims the
        node's name.

        Args:
            peers: Management's peers.
            record: `remote.json`.

        Returns:
            List[Tuple[str, str]]: For each claimant its name (may be empty) and its lower-case
                label, which `revoke` accepts; sorted by label.
        """
        node_id = cls._node_id()
        if not node_id:
            return []
        # `overlay_name` is the node's own label only once management confirmed it (`node_peer`);
        # setup also writes it when the join failed or management gave the node another label.
        own = (
            str(record.get("overlay_name") or "").strip().lower().rstrip(DOT)
            if record.get("node_peer")
            else ""
        )
        domain = str(record.get("overlay_domain") or OVERLAY_DOMAIN).strip().lower().strip(DOT)
        labels = {f"{prefix}{node_id.strip().lower()}.{domain}" for prefix in NODE_PEER_PREFIXES}
        claimants = []
        own_seen = False
        for peer in peers:
            raw = str(peer.get("dns_label", "")).strip().lower()
            label = raw.rstrip(DOT)
            if label not in labels:
                continue
            if label == own and not own_seen:
                own_seen = True
                continue
            # A second peer on the node's exact label is flagged too: `revoke` then lists both.
            claimants.append((str(peer.get("name") or ""), raw))
        return sorted(claimants, key=lambda item: item[1])

    @classmethod
    def squatter_lines(cls, peers: list[dict[str, Any]], record: dict[str, Any]) -> list[str]:
        """One warning line per peer that claims this node's name.

        The command names the peer by its label (DNS characters only, as `revoke` matches it); a
        peer's name is shown only with control characters escaped.

        Args:
            peers: Management's peers.
            record: `remote.json`.

        Returns:
            List[str]: The warnings.
        """
        return [
            f"{ascii(name)[1:-1] if name else label} claims this node's name; "
            f"revoke it: ragon-admin remote revoke {label}"
            for name, label in cls.squatters(peers, record)
        ]

    @classmethod
    @RemoteRecordError.said
    def peers(cls) -> int:
        """Lists the enrolled peers.

        Returns:
            int: The exit status.
        """
        record = RemoteSettings.read()
        token = RemoteSettings.read_private("admin-token")
        if record is None or not token:
            print("Remote access is not set up.")
            return 3
        peers = RemoteControlPlane.peers(record["dns_name"], token)
        if peers is None:
            print("❌ Management did not answer (ragon-admin remote status).")
            return 1
        for line in cls.peer_lines(peers):
            print(line)
        for line in cls.squatter_lines(peers, record):
            print(line)
        return 0

    @classmethod
    @RemoteRecordError.said
    def revoke(cls, name: str) -> int:
        """Deletes a peer.

        Its key is forgotten and its overlay address released at once; it can be enrolled again only
        on the LAN.

        Args:
            name: The peer's name or overlay name (or an unambiguous prefix of either).

        Returns:
            int: The exit status.
        """
        record = RemoteSettings.read()
        token = RemoteSettings.read_private("admin-token")
        if record is None or not token:
            print("Remote access is not set up.")
            return 3
        peers = RemoteControlPlane.peers(record["dns_name"], token)
        if peers is None:
            print("❌ Management did not answer (ragon-admin remote status).")
            return 1
        wanted = name.strip().lower()
        matches = [
            peer
            for peer in peers
            if str(peer.get("name", "")).lower().startswith(wanted)
            or str(peer.get("dns_label", "")).lower().startswith(wanted)
        ]
        exact = [
            peer
            for peer in matches
            if wanted in (str(peer.get("name", "")).lower(), str(peer.get("dns_label", "")).lower())
        ]
        matches = exact or matches
        if len(matches) != 1:
            print(f"❌ {'No peer' if not matches else 'Several peers'} match {name!r}:")
            for line in cls.peer_lines(matches or peers):
                print(line)
            return 1
        peer = matches[0]
        if str(peer.get("dns_label", "")).startswith(record.get("overlay_name", "\0")):
            print("❌ That is this node; `ragon-admin remote remove --purge` takes it out.")
            return 1
        if not RemoteControlPlane.delete_peer(record["dns_name"], token, peer["id"]):
            print("❌ Management refused to delete it.")
            return 1
        print(
            f"✅ {peer.get('name')} is revoked: its key is forgotten; it can rejoin only on the LAN with a new code."
        )
        return 0

    # -- enrolment --------------------------------------------------------------------------------

    @classmethod
    def bundle(
        cls,
        record: dict[str, Any],
        token: str,
        node_id: str,
        client: str,
        options: BundleOptions | None = None,
    ) -> dict[str, Any] | None:
        """Makes one client's bundle, minting its setup key.

        Args:
            record: `remote.json`.
            token: The management token.
            node_id: The node's id.
            client: The client's host name, for the key's name.
            options: Which kind of key and whether the CA travels; None for the default (ten
                minutes, ordinary peer, CA included).

        Returns:
            Optional[Dict[str, Any]]: The bundle, or None.
        """
        options = options or BundleOptions()
        overlay_domain = record.get("overlay_domain", OVERLAY_DOMAIN)
        for role, host in (
            ("management", record["dns_name"]),
            ("relay", RemoteSettings.relay_name(record["dns_name"])),
        ):
            reason = RemoteSettings.unsafe_host_reason(host, (overlay_domain,))
            if reason:
                print(
                    f"❌ The {role} host {host} {reason}; no client would join, so no bundle was made."
                )
                return None
        tls = ModelGateTls.directory()
        # Older nodes may not have issued one or both certificates yet.
        gate_ca = tls / CA_CERT
        web_ca = tls / "web-ca.pem"
        # The per-node Matrix CA (spec section 8): the phone installs it by hand for Element X, so the
        # bundle carries it with its fingerprint to compare. Absent until the homeserver is on the overlay.
        from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority

        matrix_ca = MatrixCertificateAuthority.ca_certificate()
        matrix_text = matrix_ca.read_text() if matrix_ca.is_file() else ""
        extra = {} if options.minutes is None else {"minutes": options.minutes}
        key = RemoteControlPlane.setup_key(
            record["dns_name"], token, f"client {client}", ephemeral=options.ephemeral, **extra
        )
        if key is None:
            return None
        return {
            "version": 1,
            "gate_ca": gate_ca.read_text() if gate_ca.is_file() else "",
            "web_ca": web_ca.read_text() if web_ca.is_file() else "",
            "matrix_ca": matrix_text,
            "matrix_ca_fingerprint": RemotePublicCertificate.fingerprint(matrix_text) or "",
            "node": node_id,
            "name": socket.gethostname(),
            "ca": RemoteCertificateAuthority.ca_certificate().read_text()
            if options.with_ca
            else "",
            "management_url": RemoteSettings.management_url(record["dns_name"]),
            "relay": RemoteSettings.relay_address(record["dns_name"]),
            "overlay_domain": record.get("overlay_domain", OVERLAY_DOMAIN),
            "overlay_name": record["overlay_name"],
            "netbird_version": NETBIRD_VERSION,
            "setup_key": key,
        }

    @classmethod
    def parse_ttl(cls, text: str) -> int | None:
        """Reads a key lifetime such as `90m`, `2h` or `1d`.

        Args:
            text: A number and a unit (`m`, `h` or `d`); a bare number is minutes.

        Returns:
            Optional[int]: The minutes, or None when the text is not a lifetime between one minute
            and 24 hours.
        """
        match = re.fullmatch(r"(\d{1,4})([mhd]?)", text.strip().lower())
        if match is None:
            return None
        minutes = int(match.group(1)) * {"": 1, "m": 1, "h": 60, "d": 1440}[match.group(2)]
        return minutes if 1 <= minutes <= SETUP_KEY_MAX_MINUTES else None

    @classmethod
    def _bundle_file_problem(
        cls, target: Path, minutes: int | None, wants_ttl: bool, name: str
    ) -> str | None:
        """Why a bundle file cannot be made, before anything is minted; None when it can."""
        if wants_ttl and minutes is None:
            return "❌ --ttl is a number with m, h or d (1 minute to 24 hours), such as 2h."
        if name and not re.fullmatch(r"[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?", name):
            return "❌ --name is one DNS label: lowercase letters, digits and hyphens."
        if target.exists() or not target.parent.is_dir():
            return f"❌ {target} exists or its folder does not; nothing was minted."
        return None

    @classmethod
    @RemoteRecordError.said
    def bundle_file(
        cls,
        path: str,
        ttl: str | None = None,
        join: bool = False,
        name: str = "",
        ssh_user: str = "",
    ) -> int:
        """Writes one bundle to a new 0600 file, with no code and no listener.

        Plain, it is for a test runner off the LAN (the daily off-LAN acceptance): the bundle is
        the one `code` would hand a client, but its key enrols an **ephemeral** peer (management
        deletes it ten minutes after it goes offline), still one use and ten minutes.

        With `ttl` or `join` it is for a **new machine at another site** (spec §4.5): the key
        enrols an ordinary peer, still one use, and waits for `ttl` (two hours by default for
        `join`, at most 24); management refuses it after that, spent or not, which is how an unused
        key is revoked. `join` writes, instead of JSON, the one line that installs NetBird there
        and joins (`RemoteJoinScript`), for the owner to paste from an end-to-end encrypted channel.

        Whoever can run this already holds the node's management token, so the file gives nothing
        new away; it holds a live key until it is spent or expires, so the caller deletes it.

        Args:
            path: The file to create; an existing file is refused, never overwritten.
            ttl: How long the key waits (`90m`, `2h`); None for ten minutes.
            join: Write the one-line join instead of the JSON bundle.
            name: The new machine's name in the overlay (one DNS label); empty uses its host name.
            ssh_user: The account to put in the machine's `gx10-remote` alias.

        Returns:
            int: The exit status.
        """
        record = RemoteSettings.read()
        token = RemoteSettings.read_private("admin-token")
        node_id = cls._node_id()
        if record is None or not token or not node_id:
            print("Remote access is not set up (ragon-admin remote setup <box's DNS name>).")
            return 3
        minutes = cls.parse_ttl(ttl or "2h") if (ttl is not None or join) else None
        wrong = cls._bundle_file_problem(
            Path(path).expanduser(), minutes, ttl is not None or join, name
        )
        if wrong:
            print(wrong)
            return 1
        target = Path(path).expanduser()
        bundle = cls.bundle(
            record,
            token,
            node_id,
            name or "bundle file",
            BundleOptions(
                ephemeral=minutes is None,
                minutes=minutes,
                with_ca=not RemoteSettings.public_certificate(),
            ),
        )
        if bundle is None:
            return 1
        try:
            descriptor = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except OSError as error:
            print(f"❌ Could not create {target}: {error}")
            return 1
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            if join:
                script = RemoteJoinScript.script(bundle, peer=name, ssh_user=ssh_user)
                handle.write(RemoteJoinScript.one_line(script) + "\n")
            else:
                json.dump(bundle, handle, sort_keys=True)
        kind = "an ordinary peer" if minutes is not None else "one ephemeral peer"
        print(
            f"✅ {'The join line' if join else 'A bundle'} for {kind} (one use, valid "
            f"{minutes or CODE_MINUTES} minutes; unused, it expires by itself) is in {target} (0600)."
        )
        print("   It holds a live setup key: send it only over an end-to-end encrypted channel,")
        print("   then delete the file.")
        return 0

    @classmethod
    @RemoteRecordError.said
    def code(cls) -> int:
        """Prints a code and waits, on the LAN, for one client to enrol with it.

        Returns:
            int: 0 when a client enrolled, 1 otherwise.
        """
        record = RemoteSettings.read()
        token = RemoteSettings.read_private("admin-token")
        node_id = cls._node_id()
        if record is None or not token or not node_id:
            print("Remote access is not set up (ragon-admin remote setup <box's DNS name>).")
            return 3
        code = RemoteEnrolment.new_code()
        try:
            tls, pin = RemoteEnrolment.pairing_tls()
        except OSError as error:
            print(f"❌ Could not build the pairing certificate: {error}")
            return 1
        full_code = RemoteEnrolment.format_pairing_code(code, pin)
        try:
            print(
                f"🔢 Code: {full_code}   (valid {CODE_MINUTES} minutes, for one client, on this LAN)"
            )
            print(f"   On the client, on this LAN:  ragon node remote join --code {full_code}")
            print("   If the client answers with its usage text, update Ragon there first.")
            print(f"   Waiting on port {ENROL_PORT}… (Ctrl-C withdraws it)", flush=True)
            outcome = RemoteEnrolment.serve(
                code, lambda client: cls.bundle(record, token, node_id, client), tls=tls
            )
        except OSError as error:
            print(f"❌ Could not listen on port {ENROL_PORT}: {error}")
            return 1
        except KeyboardInterrupt:
            print("\nCode withdrawn.")
            return 1
        if outcome.startswith("enrolled:"):
            print(
                f"✅ {outcome.split(':', 1)[1]} has its bundle and is joining the overlay (ragon-admin remote peers)."
            )
            return 0
        if outcome == OLDER_CLIENT:
            print(
                "A client with an older Ragon used this code, so the code is withdrawn and nothing was"
            )
            print("enrolled. Update Ragon on the client, then make a new code.")
        else:
            print(
                "Code withdrawn after ten wrong attempts."
                if outcome == WITHDRAWN
                else "Code expired; nobody used it."
            )
        return 1

    # -- remove -----------------------------------------------------------------------------------

    @staticmethod
    def _public_route_stays() -> bool:
        """Whether the public page still has its route on the box, which `remove` would cut off."""
        from dreamference.remote.remote_public_record import RemotePublicRecord

        try:
            if RemotePublicRecord.read() is None:
                return False
        except RemoteRecordError as error:
            print(
                f"❌ {error}. It says which box has the public page: repair or restore it, or run "
                "`ragon-admin web public remove --box-gone` to close the page and forget its route."
            )
            return True
        print(
            "❌ The public page uses the same box and tunnel key: run "
            "`ragon-admin web public remove` first."
        )
        return True

    @classmethod
    @RemoteRecordError.said
    @RemoteBoxRefusedError.said
    def remove(cls, purge: bool = False, yes: bool = False) -> int:
        """Removes the box's units and files and the tunnel.

        With `purge`, also the control plane, the CA, the peers and the node's own peer.

        Args:
            purge: Delete the node's CA and the overlay too (every client must enrol again).
            yes: Do not ask.

        Returns:
            int: The exit status.
        """
        if cls._nothing_to_remove(purge):
            print("Remote access is not set up.")
            return 0
        what = "the box's relay and haproxy, the tunnel" + (
            ", the control plane, the node's CA and every enrolment" if purge else ""
        )
        if cls._public_route_stays() or (not yes and not cls._confirm(f"Remove {what}?")):
            print("Nothing changed.")
            return 1
        # `hooks on`, `certificate` or a setup may have changed the records since the question: they
        # are read again under the lock, which stays held until everything they name is gone.
        with RemoteHooks.lock():
            if cls._public_route_stays():
                print("Nothing changed.")
                return 1
            if cls._box_refuses(cls._boxes_to_remove(), removal=True):
                return 1
            status, left = cls._remove_parts(purge, yes)
        if left:
            print(f"❌ Not removed: {', '.join(left)}.")
            return 1
        if status == 0:
            print(
                "✅ Remote access removed, CA and enrolments included."
                if purge
                else "✅ The box and the tunnel are removed. The control plane, the CA and the enrolments "
                "are kept: `ragon-admin remote setup <name>` on a new box under the same name brings "
                "everyone back."
            )
        return status

    @staticmethod
    def _boxes_to_remove() -> list[dict[str, Any]]:
        """Every box that `remove` would change.

        A record that cannot be used names no box here: `_remove_parts` says so.
        """
        boxes = []
        for read in (RemoteUnfinishedBox.boxes, lambda: [RemoteSettings.read()]):
            with contextlib.suppress(RemoteRecordError):
                boxes += [box for box in read() if box]
        return list({RemoteUnfinishedBox.destination(box): box for box in boxes}.values())

    @staticmethod
    def _box_refuses(boxes: list[dict[str, Any]], *, removal: bool = False) -> bool:
        """Whether a box must not be changed now; prints what to do then."""
        refusals = [
            refused
            for box in boxes
            if (
                refused := RemoteBox.refusal(
                    box["dns_name"], ssh_to=box.get("ssh"), removal=removal
                )
            )
        ]
        for refused in refusals:
            print(f"❌ {refused}")
        return bool(refusals)

    @classmethod
    def _remove_parts(cls, purge: bool, yes: bool) -> tuple[int, list[str]]:
        """What `remove` does after the answer, with the hooks lock held.

        A `remote.json` that cannot be used does not name the box: this machine's side is closed all
        the same, and the record stays, so that the command can finish once it is restored.

        Args:
            purge: As in `remove`.
            yes: Never wait for input.

        Returns:
            tuple[int, list[str]]: The exit status of the steps that print their own failure, and
            what is left otherwise.
        """
        # The hooks exposure closes before the box's units go. It can update the record.
        hooks_status = RemoteHooks.off_if_on()
        record, unusable, left = None, False, []
        try:
            record = RemoteSettings.read()
        except RemoteRecordError as error:
            unusable = True
            print(
                f"❌ {error}. It does not say which box this is, so only this machine's side is removed. "
                "Repair or restore the file and run this again; delete it when the box is gone for good."
            )
            left.append("the box's relay and haproxy")
        clean, noted = cls._clean_boxes(record, left)
        RemoteTunnel.remove()
        tunnel_stays = RemoteTunnel.state() != ABSENT
        if tunnel_stays:
            left.append(f"the tunnel (systemctl --user stop {TUNNEL_UNIT})")
        if purge:
            left += cls._purge(
                record,
                unusable,
                yes,
                keep_record=tunnel_stays or not (clean or noted),
                hooks_stay=hooks_status != 0 and not unusable,
            )
        return hooks_status or int(not clean), left

    @staticmethod
    def _clean_boxes(record: dict[str, Any] | None, left: list[str]) -> tuple[bool, bool]:
        """Cleans the box on record and every unfinished one; the ones not reached stay noted.

        Args:
            record: `remote.json`, or None.
            left: What is left of remote access, given a note that cannot be used here.

        Returns:
            tuple[bool, bool]: Whether every box that is known is clean, and whether the note says
            which are not.

        Raises:
            RemoteBoxRefusedError: A box refused after all; the note and everything here stay.
        """
        boxes = [record] if record else []
        try:
            noted = RemoteUnfinishedBox.boxes()
        except RemoteRecordError as error:
            left.append(
                f"the box of an unfinished setup ({error}; delete the file when the box is gone for good)"
            )
            noted = None
        known = {RemoteUnfinishedBox.destination(box): box for box in [*(noted or []), *boxes]}
        unclean = [
            box
            for box in known.values()
            if not RemoteBox.remove(box["dns_name"], ssh_to=box.get("ssh"))
        ]
        if noted is not None:
            RemoteUnfinishedBox.keep(unclean)
            if unclean:
                print(
                    "⚠️  Run this again when the box answers. When it is gone for good, delete "
                    f"{RemoteSettings.path(NOTE_FILE)}."
                )
        return not unclean, noted is not None

    @classmethod
    def _purge(
        cls,
        record: dict[str, Any] | None,
        unusable: bool,
        yes: bool,
        *,
        keep_record: bool,
        hooks_stay: bool,
    ) -> list[str]:
        """The node's own half of remote access: container, timer, overlay peer and files.

        Args:
            record: `remote.json`, or None.
            unusable: `remote.json` is there and cannot be used: it stays.
            yes: Never wait for input.
            keep_record: The tunnel remains or the unfinished-box note could not name the box.
            hooks_stay: The hooks name still needs its record and credentials.

        Returns:
            list[str]: What is left.
        """
        left = [] if RemoteControlPlane.stop() else ["the control plane's container"]
        RemoteControlPlane.remove_proxy()
        RemotePublicCertificate.remove_timer()
        left += cls._purge_overlay(record, unusable, yes)
        retry = keep_record or bool(left)
        if not hooks_stay:
            kept = {LOCK_FILE, NOTE_FILE}
            if unusable or retry:
                kept.add("remote.json")
            left += cls._delete_files(kept)
        if hooks_stay or retry or left:
            print("⚠️  Run `ragon-admin remote remove --purge` again once this is repaired.")
        return left

    @classmethod
    def _purge_overlay(cls, record: dict[str, Any] | None, unusable: bool, yes: bool) -> list[str]:
        """Leave the overlay and refresh the gate once the record no longer names the peer."""
        enrolled = unusable or bool(
            record and (record.get("node_peer") or record.get("peer_check_pending"))
        )
        gate_due = bool(record and record.get("gate_cleanup_pending") is True)
        peer_stays = enrolled and not RemoteNodePeer.leave(yes)
        if enrolled and not peer_stays:
            gate_due = True
            if record is not None:
                record.pop("node_peer", None)
                record.pop("peer_check_pending", None)
                record["gate_cleanup_pending"] = True
                RemoteSettings.write(record)
        cls._advertise(None)
        if peer_stays:
            return ["the node's own peer on the overlay"]
        if gate_due:
            if not cls._refresh_gate_leaf():
                return ["the overlay name on the gate certificate"]
            if record is not None:
                record.pop("gate_cleanup_pending", None)
                RemoteSettings.write(record)
        return []

    @staticmethod
    def _delete_files(keep: set[str]) -> list[str]:
        """Deletes what the folder of remote access holds.

        Args:
            keep: The names that stay.

        Returns:
            list[str]: The paths that could not be deleted (the control plane's container writes some
            as another user).
        """
        import shutil

        folder, left = RemoteSettings.folder(), []
        try:
            paths = [path for path in sorted(folder.iterdir()) if path.name not in keep]
        except OSError:
            return [str(folder)]
        for path in paths:
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path, ignore_errors=True)
            else:
                with contextlib.suppress(OSError):
                    path.unlink()
            if os.path.lexists(path):
                left.append(str(path))
        return left

    @staticmethod
    def _nothing_to_remove(purge: bool) -> bool:
        """Whether this machine has no remote access.

        A purge leaves the lock's file in the folder, and may leave the tunnel or, outside the
        folder, what only another purge removes.
        """
        folder = RemoteSettings.folder()
        if not os.path.lexists(folder):
            return True
        try:
            names = {path.name for path in folder.iterdir()}
        except OSError:
            return False
        return not purge and names == {LOCK_FILE} and RemoteTunnel.state() == ABSENT

    @classmethod
    def summary(cls) -> dict[str, Any]:
        """Remote access in brief, for `ragon-admin status` and the audit.

        Returns:
            Dict[str, Any]: For `ragon-admin status` and the audit: whether it is set up, the box,
            the overlay name and the tunnel's state; `unusable`, the reason, when `remote.json` is
            there and does not say.
        """
        try:
            record = RemoteSettings.read()
        except RemoteRecordError as error:
            return {"set_up": True, "unusable": str(error)}
        if record is None:
            return {"set_up": False}
        return {
            "set_up": True,
            "dns_name": record["dns_name"],
            "overlay_name": record.get("overlay_name"),
            "box_only": bool(record.get("box_only")),
            "tunnel": RemoteTunnel.state(),
            "system": platform.system(),
        }
