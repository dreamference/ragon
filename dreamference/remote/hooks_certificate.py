"""Hooks DNS changes and their undo record, shared by issuance, renewal and cleanup."""

from http import HTTPMethod
from typing import Any, Final

from dreamference.remote.remote_hooks_record import (
    CLEANUP_KEY,
    RECORD_KINDS,
    RemoteHooksRecord,
)
from dreamference.remote.remote_public_certificate import HTTP_OK, RemotePublicCertificate
from dreamference.remote.remote_record_schema import CAA, DATA, RemoteRecordSchema
from dreamference.remote.remote_settings import RemoteSettings

JOURNAL: Final[str] = CLEANUP_KEY
MAX_RECORDS: Final[int] = 100
RECORD_LIST: Final[str] = "/dns_records?"
FIELDS: Final = ("type", "name", "content", "data", "ttl", "proxied", "comment", "tags", "settings")


class HooksCertificate(RemotePublicCertificate):
    """Mark creates at the provider and record each displaced record before deleting it."""

    dns_response_limit = 256 * 1024

    @classmethod
    def _cloudflare(
        cls, method: str, path: str, body: dict[str, Any] | None = None
    ) -> tuple[int, dict[str, Any]]:
        if method == HTTPMethod.POST:
            journal = RemoteHooksRecord.of(RemoteSettings.read()).cleanup
            if journal is None or not body or body.get("name") != journal["name"]:
                return 0, {}
            body = {**body, "comment": journal["marker"]}
        status, response = super()._cloudflare(method, path, body)
        if method == HTTPMethod.GET and RECORD_LIST in path:
            records = response.get("result")
            info = response.get("result_info") or {}
            if (
                not isinstance(records, list)
                or len(records) > MAX_RECORDS
                or not isinstance(info, dict)
                or info.get("total_count", len(records)) != len(records)
                or not all(cls._has_id(item) for item in records)
            ):
                return 0, {}
        return status, response

    @staticmethod
    def _has_id(item: object) -> bool:
        """Whether a listed record can be named in a request, and saved under its id."""
        return isinstance(item, dict) and isinstance(item.get("id"), str) and bool(item["id"])

    @classmethod
    def _delete_record(cls, zone: str, record: dict[str, Any]) -> int:
        settings = RemoteSettings.read() or {}
        journal = RemoteHooksRecord.of(settings).cleanup
        if journal is None or record.get("name") != journal["name"]:
            return 0
        if record.get("comment") != journal["marker"]:
            removed = journal["removed"]
            if record["id"] not in removed and len(removed) >= MAX_RECORDS:
                return 0
            payload = cls._payload(record)
            if RemoteRecordSchema.saved_fault(payload, journal["name"], "") is None:
                removed[record["id"]] = payload
                RemoteSettings.write(settings)
            elif record["id"] not in removed:
                return 0  # deleted, it could not be put back
        return super()._delete_record(zone, record)

    @staticmethod
    def _payload(record: dict[str, Any]) -> dict[str, Any]:
        # A CAA record's value is its data, and the content the provider's rendering of it; an address
        # record's value is its content.
        rendered = "content" if record.get("type") == CAA and DATA in record else DATA
        return {key: record[key] for key in FIELDS if key in record and key != rendered}

    @classmethod
    def restore(cls, name: str, journal: dict[str, Any]) -> bool:
        """Remove only marked records and reinstate the original provider payloads."""
        from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate

        zone = cls.zone_id(name)
        if zone is None or journal.get("name") != name:
            return False
        for kind in RECORD_KINDS:
            records = RemoteRelayCertificate._records(zone, name, kind, cls)
            if records is None:
                return False
            remaining = []
            for item in records:
                if item.get("comment") != journal["marker"]:
                    remaining.append(item)
                elif super()._delete_record(zone, item) != HTTP_OK:
                    return False
            for rid, original in journal["removed"].items():
                if original["type"] != kind or any(
                    r["id"] == rid or cls._payload(r) == original for r in remaining
                ):
                    continue
                status, _ = super()._cloudflare("POST", f"/zones/{zone}/dns_records", original)
                if status != HTTP_OK:
                    return False
        return True
