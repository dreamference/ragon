"""The error of a machine whose accounts cannot be read."""

from __future__ import annotations

__all__ = ["AccountsUnreadError"]


class AccountsUnreadError(Exception):
    """The accounts are there and cannot be read now, so nobody can say whether they hold people."""
