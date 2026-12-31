"""The member's side of the Admin mode hop (ADMIN_UI §4.5, row A20): `admin-action` and `admin-job`.

`serve-job` hands these two operations here. Each takes one signed envelope on standard input (the
primary's token, the request it binds and, where a root step needs it, the root ticket of §6.2
rule 2) and answers one JSON line. A member refuses an envelope that is not signed by its
primary's key, is for another node, is expired or used, or whose inputs are not the signed ones.
"""

import base64
import hashlib
import hmac
import json
import os
import re
import sqlite3
import subprocess
import sys
import time
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings

REFUSAL: Final[str] = "ragon-admin node serve-job: that is not an admin operation."

ADMIN: Final[str] = "admin"
CLAIM_REQUEST_KEY: Final[str] = "rk"
REQUEST_KEY: Final[str] = "requestKey"
ADMIN_ACTION: Final[str] = "admin-action"
ADMIN_JOB: Final[str] = "admin-job"
START: Final[str] = "start"
STATUS: Final[str] = "status"
LOG: Final[str] = "log"
ADMIN_JOB_VERBS: Final[tuple[str, ...]] = (START, STATUS, LOG, "cancel")
ALGORITHM: Final[str] = "RS256"
NONCE_MAX: Final[int] = 128
# How far ahead of this node's clock an envelope's issue time may lie.
SKEW_S: Final[int] = 60
NO_ANSWER: Final[dict[str, Any]] = {"ok": False, "summary": "The runner gave no answer."}
ENVELOPE_MAX_BYTES: Final[int] = 1_048_576
TOKEN_MAX_CHARS: Final[int] = 16_384
ENVELOPE_LIFETIME_S: Final[int] = 120
ENVELOPE_ISSUER: Final[str] = "ragon-primary"
PRIMARY_KEY_FILE: Final[str] = "primary-jwt.pub.pem"
NONCE_FILE: Final[str] = "admin-hop-nonces"
JOB_ID_FORMAT: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{16}")
# The caller's request key the primary signs into a job start (`rk`): the digest of the user and
# the run nonce, the same on every retry of one request, unlike the envelope's own nonce.
REQUEST_KEY_FORMAT: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
# The risk of an action that never takes a node's change lock (§5.2).
READ_RISK: Final[str] = "read"
# Not an action of the catalogue: the values of one of this node's pick lists, for the primary's page.
CHOICES: Final[str] = "choices"
# User-facing text of the hop, in one place and keyed so the translation table can take it in one step.
HOP_TEXT: Final[dict[str, str]] = {
    "hop.bad_envelope": "The action envelope is not readable.",
    "hop.bad_signature": "The action envelope is not signed by this node's primary.",
    "hop.wrong_node": "The action envelope is for another node.",
    "hop.expired": "The action envelope has expired.",
    "hop.used": "The action envelope was already used.",
    "hop.nonce_unavailable": "This node could not record the action envelope. Try again.",
    "hop.receipt_unavailable": "This node could not record the job request. Try again.",
    "hop.changed": "The request does not match the signed action envelope.",
    "hop.intent_changed": "This request id was already used for different inputs.",
    "hop.pair_again": "Pair this node again from its current primary.",
    "hop.no_primary_key": "This node holds no key of its primary; pair it from the primary first.",
    "hop.update_node": "This node runs {version}; update it to use this page.",
    "hop.bad_job": "The job id is not a job id.",
    "hop.no_job": "There is no such job on this node.",
    "hop.not_long": "This action does not run as a job.",
    "hop.bad_verb": "That is not an admin-job operation.",
    "hop.busy": "{admin} is running {action} on this node since {since}.",
    "hop.busy_now": "Another change is starting on this node; try again in a moment.",
    "hop.busy_unreadable": "This node's jobs cannot be read, so no change starts on it now.",
}


class NodeAdminHop:
    """Checks and carries out the primary's admin envelopes on this node."""

    # ---- the member hop of Admin mode (spec ADMIN_UI §4.5) -------------------------------------

    @classmethod
    def serve(cls, operation: str, arguments: list[str], source) -> int:
        """Carries out `admin-action` or `admin-job <verb> [job id]`: one signed envelope on stdin.

        The answer is one JSON line on standard output. A refusal is an answer (exit 0), so the
        primary can tell it from a connection that failed.

        Args:
            operation: `admin-action` or `admin-job`.
            arguments: Nothing for `admin-action`; the verb (and a job id) for `admin-job`.
            source: The stream the envelope comes on.

        Returns:
            int: 0 when an answer was written, 2 for a request that is no admin operation at all.
        """
        verb = arguments[0] if operation == ADMIN_JOB and arguments else ""
        wanted = 0 if operation == ADMIN_ACTION else (1 if verb == START else 2)
        if (operation == ADMIN_JOB and verb not in ADMIN_JOB_VERBS) or len(arguments) != wanted:
            sys.stderr.write(REFUSAL + "\n")
            return 2
        from dreamference.node.move_primary import MAX_STEP_BYTES, MovePrimary

        # Only `admin-action` may carry a node step past 1 MiB; a job verb's envelope is never
        # read past the usual cap, so it is refused unread. The cap counts bytes.
        limit = MAX_STEP_BYTES if operation == ADMIN_ACTION else ENVELOPE_MAX_BYTES
        raw, size = MovePrimary.read_request(source, limit)
        if raw is None or size > limit:
            answer = cls.hop_refused("bad_envelope")
        else:
            answer = cls.hop_answer(raw, verb, arguments[1] if len(arguments) > 1 else "")
        sys.stdout.write(json.dumps(answer, ensure_ascii=False) + "\n")
        sys.stdout.flush()
        return 0

    @staticmethod
    def hop_refused(key: str, **fields: str) -> dict:
        """The answer for a refused envelope: `ok` false, the text, and the key of the refusal."""
        return {"ok": False, "refused": key, "summary": HOP_TEXT[f"hop.{key}"].format(**fields)}

    @staticmethod
    def hop_hash(action: str, inputs: object) -> str:
        """The hash of the exact request the token signs: the action and its inputs, canonical JSON."""
        text = json.dumps(
            {"action": action, "inputs": inputs},
            sort_keys=True,
            separators=(",", ":"),
            ensure_ascii=False,
        )
        return hashlib.sha256(text.encode("utf-8")).hexdigest()

    @classmethod
    def primary_key_path(cls) -> Path:
        """The file holding the primary's public signing key (PEM), pinned when the node was paired."""
        return Path.home() / ".config" / "dreamference" / PRIMARY_KEY_FILE

    @classmethod
    def hop_claims(cls, token: str, pem: bytes) -> dict | None:
        """Checks the token's RS256 signature against the primary's key; the claims, or None.

        Args:
            token: A compact JWT.
            pem: The verification key from the same pin record used to check the role.

        Returns:
            dict | None: The claims, or None for any token that does not verify.
        """
        from cryptography.exceptions import InvalidSignature
        from cryptography.hazmat.primitives import hashes, serialization
        from cryptography.hazmat.primitives.asymmetric import padding, rsa

        def decode(part: str) -> bytes:
            return base64.urlsafe_b64decode(part + "=" * (-len(part) % 4))

        # A token is a few hundred bytes; its parts are decoded before the signature is checked,
        # so a long one (inside a large node-step envelope) is refused before any decoding.
        if len(token) > TOKEN_MAX_CHARS:
            return None
        try:
            head_part, claims_part, signature_part = token.split(".")
            header = json.loads(decode(head_part))
            claims = json.loads(decode(claims_part))
            key = serialization.load_pem_public_key(pem)
            # A header that is no JSON object (`[]`, a number) is a bad signature, not a crash.
            if not isinstance(header, dict) or header.get("alg") != ALGORITHM:
                return None
            if not isinstance(key, rsa.RSAPublicKey):
                return None
            key.verify(
                decode(signature_part),
                f"{head_part}.{claims_part}".encode("ascii"),
                padding.PKCS1v15(),
                hashes.SHA256(),
            )
        except (ValueError, TypeError, OSError, InvalidSignature, UnicodeError, RecursionError):
            return None
        return claims if isinstance(claims, dict) else None

    @classmethod
    def hop_nonce_unused(cls, nonce: str, expires: float, now: float) -> bool:
        """Records a nonce, and says whether it had not been seen (the file keeps the live ones)."""
        path = Path.home() / ".local" / "state" / "dreamference" / NONCE_FILE
        path.parent.mkdir(parents=True, exist_ok=True)
        descriptor = os.open(path, os.O_RDWR | os.O_CREAT, 0o600)
        with os.fdopen(descriptor, "r+") as handle:
            NodeServe.lock_exclusive(handle)
            live: dict[str, float] = {}
            for line in handle.read().splitlines():
                seen, _, until = line.partition(" ")
                if until.replace(".", "", 1).isdigit() and float(until) > now:
                    live[seen] = float(until)
            fresh = nonce not in live
            live[nonce] = max(expires, live.get(nonce, 0.0))
            handle.seek(0)
            handle.truncate()
            handle.write("".join(f"{seen} {until}\n" for seen, until in live.items()))
        return fresh

    @classmethod
    def hop_claims_checked(cls, envelope: dict, now: float, verb: str) -> dict | None:
        """Checks signed fields before using the action or its move id to authorize the sender."""
        try:
            with NodeAdminRuntime.pin_lock() as path:
                primary, pem = NodeAdminRuntime.read_pin(path)
                claims = cls.hop_claims(envelope["token"], pem)
                if claims is None or claims.get("iss") != ENVELOPE_ISSUER:
                    return cls.hop_refused("bad_signature")
                if refusal := cls.hop_target(claims, now):
                    return refusal
                if not cls.hop_bound(envelope, claims, verb):
                    return cls.hop_refused("changed")
                if not cls.hop_primary(primary, pem, envelope, verb):
                    return cls.hop_refused("pair_again")
        except (ValueError, OSError) as exc:
            return cls.hop_refused(
                "no_primary_key" if isinstance(exc, FileNotFoundError) else "pair_again"
            )
        return cls.hop_late(envelope, claims, "" if verb == START else verb, now)

    @classmethod
    def hop_target(cls, claims: dict, now: float) -> dict | None:
        """Checks the signed time window and recipient before accepting the primary's request."""
        expires, issued = claims.get("exp"), claims.get("iat")
        if not isinstance(expires, (int, float)) or not isinstance(issued, (int, float)):
            return cls.hop_refused("bad_envelope")
        if expires <= now or issued > now + SKEW_S or expires - issued > ENVELOPE_LIFETIME_S:
            return cls.hop_refused("expired")
        own = NodeIdentity.read()
        if not own or claims.get("node") != own:
            return cls.hop_refused("wrong_node")
        return None

    @classmethod
    def hop_primary(cls, primary: str, pem: bytes, envelope: dict, verb: str) -> bool:
        """Check member pairing and any chosen role, or the saved move pin after TAKE."""
        if not NodeSettings.auth_primary():
            return bool(
                primary
                and (primary == NodeSettings.pinned_primary() or NodeSettings.primary_unchosen())
            )
        if verb or not cls.hop_step(envelope.get("action")):
            return False
        from dreamference.node.move_primary import MovePrimary

        return MovePrimary.has_move_pin(primary, pem, envelope.get("inputs"))

    @classmethod
    def hop_bound(cls, envelope: dict, claims: dict, verb: str) -> bool:
        """Whether the action, its inputs and the ticket are exactly what the token binds."""
        action, inputs = envelope.get("action"), envelope.get("inputs", {})
        ticket = envelope.get("ticket") or ""
        if not (isinstance(action, str) and isinstance(inputs, dict) and isinstance(ticket, str)):
            return False
        operation = f"{ADMIN_JOB}.{verb}" if verb else ADMIN_ACTION
        subject, name = claims.get("sub"), claims.get("name")
        if not isinstance(subject, str) or not isinstance(name, str):
            return False
        requires_admin = verb in (START, "cancel")
        if requires_admin and not (subject and name):
            return False
        if requires_admin or ADMIN in envelope:
            admin = cls.hop_admin(envelope)
            if admin.get("id") != subject or admin.get("username") != name:
                return False
        ticket_hash = hashlib.sha256(ticket.encode("utf-8")).hexdigest() if ticket else ""
        has_key = CLAIM_REQUEST_KEY in claims or REQUEST_KEY in envelope
        if (verb == START or (not verb and has_key)) and not cls.hop_request_key_bound(
            envelope, claims
        ):
            return False
        return (
            claims.get("op") == operation
            and claims.get("act") == (operation if verb and verb != START else action)
            and hmac.compare_digest(str(claims.get("ih")), cls.hop_hash(action, inputs))
            and hmac.compare_digest(str(claims.get("th", "")), ticket_hash)
        )

    @classmethod
    def hop_late(cls, envelope: dict, claims: dict, scope: str, now: float) -> dict | None:
        """The refusal for a nonce that is unusable or used, or an action this node does not know."""
        from dreamference.admin import catalogue

        nonce = claims.get("nonce")
        if not isinstance(nonce, str) or not nonce or len(nonce) > NONCE_MAX:
            return cls.hop_refused("bad_envelope")
        known = catalogue.load_catalogue()["actions"]
        action = envelope["action"]
        if not scope and action not in known and action != CHOICES and not cls.hop_step(action):
            from dreamference import __version__

            return cls.hop_refused("update_node", version=__version__)
        try:
            fresh = cls.hop_nonce_unused(nonce, float(claims["exp"]), now)
        except OSError:
            return cls.hop_refused("nonce_unavailable")
        return None if fresh else cls.hop_refused("used")

    @classmethod
    def hop_check(
        cls, envelope: object, now: float, verb: str = ""
    ) -> tuple[dict | None, dict | None]:
        """Checks an envelope: signature, node, expiry, nonce, inputs hash, ticket hash, catalogue.

        Args:
            envelope: The decoded envelope: `token`, `action`, `inputs`, `admin`, `ticket`.
            now: The clock, epoch seconds.
            verb: The job verb, or empty for an inline action.

        Returns:
            tuple: `(envelope, None)` when it holds, `(None, refusal answer)` when it does not.
        """
        if not isinstance(envelope, dict) or not isinstance(envelope.get("token"), str):
            return None, cls.hop_refused("bad_envelope")
        refusal = cls.hop_claims_checked(envelope, now, verb)
        if refusal is not None:
            return None, refusal
        return envelope, None

    @classmethod
    def hop_answer(cls, raw: str, verb: str, job_id: str, now: float | None = None) -> dict:
        """The answer to one envelope: the runner's result, a job record, a log chunk or a refusal.

        Args:
            raw: The envelope's JSON text.
            verb: `start`, `status`, `log`, `cancel`; empty for `admin-action`.
            job_id: The job named on the command line (not for `start`).
            now: The clock; the real one when absent.

        Returns:
            dict: The answer, always with `ok`.
        """
        envelope = cls.hop_parse(raw, verb)
        scope = verb if verb not in ("", START) else ""
        if scope and not JOB_ID_FORMAT.fullmatch(job_id):
            return cls.hop_refused("bad_job")
        # The job is part of what is signed, so a token for one job cannot read another.
        inputs = envelope.get("inputs") if isinstance(envelope, dict) else None
        if scope and not (isinstance(inputs, dict) and inputs.get("job") == job_id):
            return cls.hop_refused("changed")
        checked, refusal = cls.hop_check(envelope, time.time() if now is None else now, verb)
        if checked is None:
            return refusal or cls.hop_refused("bad_envelope")
        if scope:
            return cls.hop_job_read(scope, job_id, checked)
        if verb == START:
            return cls.hop_start_once(checked)
        return cls.hop_inline_key_checked(checked) or cls.hop_exclusive(checked, cls.hop_run)

    @classmethod
    def hop_inline_key_checked(cls, envelope: dict) -> dict | None:
        """What an inline action's request key settles before the node's change lock is asked.

        A key of a job start, or of other inputs, is refused; a key whose answer is kept gets that
        answer, also while a job holds the node. None: carry the action on.
        """
        from dreamference.admin.jobs import AdminJobs

        key = envelope.get("requestKey")
        if (
            not isinstance(key, str)
            or cls.hop_step(envelope.get("action"))
            or not NodeServe.admin_jobs_supported()
        ):
            return None
        try:
            with AdminJobs.request_receipts() as db:
                if AdminJobs.has_job_claim(db, key):
                    return cls.hop_refused("intent_changed")
                intent = AdminJobs.intent(envelope["action"], envelope.get("inputs", {}))
                if not AdminJobs.same_intent(db, key, intent):
                    return cls.hop_refused("intent_changed")
                return AdminJobs.kept_inline(db, key)
        except (OSError, ValueError, sqlite3.Error):
            return cls.hop_refused("receipt_unavailable")

    @staticmethod
    def hop_request_key_bound(envelope: dict, claims: dict) -> bool:
        """Whether a job start carries the signed request key (`rk`) and names the same one.

        An envelope without one (a primary from before request receipts) is refused: without
        it a retried start could not find the job the first try started.
        """
        signed, given = claims.get("rk"), envelope.get("requestKey")
        return (
            isinstance(signed, str)
            and isinstance(given, str)
            and REQUEST_KEY_FORMAT.fullmatch(signed) is not None
            and hmac.compare_digest(signed, given)
        )

    @classmethod
    def hop_start_once(cls, envelope: dict) -> dict:
        """Starts a job at most once per request key (§10.2), whatever happened to earlier replies.

        The receipt is read and the start is claimed in one SQLite transaction, before the busy
        check (a retry while the first job runs gets that job, not "busy"), and the receipt is
        committed before the unit starts. A retry of the same request, with a fresh envelope
        nonce, after a lost reply, a failed index write on the primary or a restart of `ragon
        web`, answers the first job: `ok`, `job`, `node` and `action`, without a record.
        """
        from dreamference.admin.jobs import AdminJobs

        # A member without Linux user units stores nothing: its change lock and grey answer stand.
        if not NodeServe.admin_jobs_supported():
            return cls.hop_exclusive(envelope, cls.hop_job_start)
        refusal = cls.hop_start_vet(envelope["action"])
        if refusal is not None:
            return refusal
        key, action = envelope["requestKey"], envelope["action"]
        try:
            with AdminJobs.request_receipts() as db:
                intent = AdminJobs.intent(action, envelope.get("inputs", {}))
                receipt = AdminJobs.receipt(db, key)
                # Also for a key with no job here: an inline change may have used it.
                other_action = receipt is not None and receipt["action"] != action
                if other_action or not AdminJobs.same_intent(db, key, intent):
                    return cls.hop_refused("intent_changed")
                found = cls.hop_receipt_hit(receipt)
                if found is not None:
                    return found

                def bind(record: Mapping[str, Any]) -> None:
                    AdminJobs.bind_receipt(db, key, record, intent)

                return cls.hop_exclusive(
                    envelope, lambda checked: cls.hop_job_start(checked, before_unit=bind)
                )
        except (OSError, ValueError, sqlite3.Error):
            return cls.hop_refused("receipt_unavailable")

    @classmethod
    def hop_receipt_hit(cls, found: dict | None) -> dict | None:
        """The answer to a retried start from its receipt: the first job, without a record."""
        if found is None:
            return None
        own = NodeIdentity.read()
        if found["node"] != own:
            return cls.hop_refused("changed")
        return {"ok": True, "job": found["job"], "node": own, "action": found["action"]}

    @staticmethod
    def hop_changing(action: object, inputs: object) -> bool:
        """Whether an action with these inputs changes this node; one this node cannot rate does."""
        from dreamference.admin import catalogue

        if action == CHOICES:
            return False
        try:
            return (
                catalogue.effective(str(action), inputs if isinstance(inputs, dict) else {})["risk"]
                != READ_RISK
            )
        except (KeyError, TypeError, ValueError):
            return True

    @classmethod
    def hop_exclusive(cls, envelope: dict, carry: Callable[[dict], dict]) -> dict:
        """Carries a changing action only while no job holds this node's change lock (§5.2).

        The primary lets go of its own lock for a member job once the member has started it,
        because it may not read the job's end; the job's record holds the node here until it ends,
        whatever happens to `ragon web` or the connection. Read actions and the primary's node
        steps (`move-primary.*`, the primary's job holds every node's lock) pass unchecked, and so
        does a reboot or shutdown the admin forced (RQ-30.2).

        Args:
            envelope: The checked envelope.
            carry: `hop_run` or `hop_job_start`.

        Returns:
            dict: The carried answer, or the refusal that names who holds the node.
        """
        from dreamference.admin import catalogue
        from dreamference.admin.jobs import AdminJobs

        action, inputs = envelope["action"], envelope.get("inputs", {})
        if (
            cls.hop_step(action)
            or not cls.hop_changing(action, inputs)
            or catalogue.forced_power(action, inputs)
        ):
            return carry(envelope)
        with AdminJobs.change_lock() as held:
            if not held:
                return cls.hop_refused("busy_now")
            # Without local job units the file lock alone covers the full changing action.
            if not NodeServe.admin_jobs_supported():
                return carry(envelope)
            refusal = cls._busy_holder()
            if refusal is not None:
                return refusal
            if carry != cls.hop_run:
                return carry(envelope)
        # The Linux inline child acquires this same lock and checks holders again.
        return carry(envelope)

    @classmethod
    def _busy_holder(cls) -> dict | None:
        from dreamference.admin.jobs import AdminJobs

        try:
            holder = AdminJobs.change_holder(
                lambda record: cls.hop_changing(record.get("action"), record.get("inputs"))
            )
        except OSError:
            return cls.hop_refused("busy_unreadable")
        if holder is not None:
            admin = holder.get("admin")
            name = admin.get("username") if isinstance(admin, dict) else None
            return cls.hop_refused(
                "busy",
                admin=str(name or "An admin"),
                action=str(holder.get("action", "")),
                since=str(holder.get("started", "")),
            )
        return None

    @staticmethod
    def hop_step(action: object) -> bool:
        """Whether the action is a node step (`move-primary.*`): signed by the primary, never paged."""
        from dreamference.node.move_primary import NODE_STEPS

        return isinstance(action, str) and action in NODE_STEPS

    @classmethod
    def hop_parse(cls, raw: str, verb: str) -> object:
        """The envelope's JSON, or None; only a node step's `admin-action` may pass 1 MiB.

        The parse comes before the signature check, so an envelope past 1 MiB must first show a
        node step's shape: a job verb's is refused unread, and one with more than a few JSON
        objects, arrays or members, or any character outside ASCII, is refused unparsed
        (`MovePrimary.large_request_ok`, the same gate as the runner's).
        """
        from dreamference.node.move_primary import MovePrimary

        size = len(raw) if raw.isascii() else len(raw.encode("utf-8", "surrogatepass"))
        large = size > ENVELOPE_MAX_BYTES
        if large and (verb != "" or not MovePrimary.large_request_ok(raw, size)):
            return None
        try:
            envelope = json.loads(raw)
        except (ValueError, RecursionError):
            return None
        step = verb == "" and isinstance(envelope, dict) and cls.hop_step(envelope.get("action"))
        return None if large and not step else envelope

    @classmethod
    def hop_run(cls, envelope: dict) -> dict:
        """Runs one action through this node's runner, `ragon-admin admin-exec`, as a child process."""
        inputs = envelope.get("inputs", {})
        request: dict[str, Any] = {"action": envelope["action"], "inputs": inputs}
        if envelope["action"] == CHOICES:
            if not isinstance(inputs, dict) or [*inputs] != ["list"]:
                return cls.hop_refused("bad_envelope")
            request = {"op": CHOICES, "list": inputs["list"]}
        admin = cls.hop_admin(envelope)
        if admin.get("id") and admin.get("username"):
            request["admin"] = {"id": str(admin["id"]), "username": str(admin["username"])}
        if isinstance(envelope.get("requestKey"), str):
            request["requestKey"] = envelope["requestKey"]
        try:
            done = subprocess.run(
                [NodeServe.admin_executable(), "admin-exec"],
                input=json.dumps(request),
                capture_output=True,
                text=True,
                check=False,
                cwd=str(Path("~").expanduser()),
            )
            answer = json.loads(done.stdout.strip().splitlines()[-1])
        except (OSError, ValueError, IndexError):
            return dict(NO_ANSWER)
        return answer if isinstance(answer, dict) else dict(NO_ANSWER)

    @staticmethod
    def hop_admin(envelope: dict) -> dict[str, Any]:
        """The admin the envelope names (`id`, `username`), an empty one when it names none."""
        admin = envelope.get(ADMIN)
        return admin if isinstance(admin, dict) else {}

    @classmethod
    def hop_start_vet(cls, action: str) -> dict | None:
        """The refusal of a job start before anything is stored: no long action, or greyed here."""
        from dreamference.admin import catalogue

        entry = catalogue.load_catalogue()["actions"].get(action)
        if entry is None or not (entry.get("long") or entry.get("cuts")):
            return cls.hop_refused("not_long")
        return NodeServe.admin_platform_answer(action, job=True)

    @classmethod
    def hop_job_start(
        cls, envelope: dict, before_unit: Callable[[Mapping[str, Any]], None] | None = None
    ) -> dict:
        """Starts the action's user unit and answers its record at once (the job outlives the SSH call).

        Args:
            envelope: The checked envelope.
            before_unit: Commits the request's receipt once the record exists, before the unit.
        """
        from dreamference.admin import catalogue
        from dreamference.admin.jobs import AdminJobs

        action = envelope["action"]
        refusal = cls.hop_start_vet(action)
        if refusal is not None:
            return refusal
        entry = catalogue.load_catalogue()["actions"][action]
        admin = cls.hop_admin(envelope)
        record = AdminJobs.start(
            {
                "node": NodeIdentity.read(),
                "action": action,
                "inputs": envelope.get("inputs", {}),
                "admin": {
                    "id": str(admin.get("id", "")),
                    "username": str(admin.get("username", "")),
                },
                "secret_fields": [
                    n for n, kind in entry["inputs"].items() if str(kind).startswith("secret")
                ],
                "cancellable": AdminJobs.may_cancel(action, envelope.get("inputs", {})),
            },
            NodeServe.admin_executable(),
            before_unit=before_unit,
        )
        return {
            "ok": True,
            "job": record.get("id"),
            "node": record.get("node"),
            "record": AdminJobs.present(record),
        }

    @classmethod
    def hop_job_read(cls, verb: str, job_id: str, envelope: dict) -> dict:
        """`admin-job status`, `log` (from the offset in the inputs) or `cancel` for a job of this node."""
        from dreamference.admin.jobs import AdminJobs

        local = AdminJobs.read(job_id)
        if local is None or local.get("node") != NodeIdentity.read():
            return cls.hop_refused("no_job")
        if verb == LOG:
            offset = envelope["inputs"].get("offset", 0)
            text, position = AdminJobs.read_log(job_id, offset if isinstance(offset, int) else 0)
            return {
                "ok": True,
                "node": local["node"],
                "job": job_id,
                "text": text,
                "offset": position,
            }
        if verb == STATUS:
            record = AdminJobs.status(job_id)
            return (
                {"ok": True, "record": AdminJobs.present(record)}
                if record
                else cls.hop_refused("no_job")
            )
        admin = cls.hop_admin(envelope)
        try:
            record = AdminJobs.cancel(
                job_id, {"id": str(admin.get("id", "")), "username": str(admin.get("username", ""))}
            )
        except ValueError as error:
            return {"ok": False, "refused": "cancel", "summary": str(error)}
        return AdminJobs.cancel_answer(record)
