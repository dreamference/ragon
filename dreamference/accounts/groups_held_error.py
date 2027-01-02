"""The groups file could not be cleared of an erased person, so the erasure is not finished."""

from dreamference.accounts.accounts_error import AccountsError


class GroupsHeldError(AccountsError):
    """Its text names the file, what stopped the change and what the admin does about it."""
