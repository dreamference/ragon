"""The refusal a backup action raises (row A40)."""


class BackupError(ValueError):
    """A refusal with a sentence the admin can read; it never names a secret."""
