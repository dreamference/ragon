"""The refusal to read or to change a file that only has the name of the record of the purges."""


class NotTheRecordError(PermissionError):
    """Something else has the record's name."""
