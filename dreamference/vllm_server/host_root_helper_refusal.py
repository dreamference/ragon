"""The refusal `HostRootHelper.install` and `remove` raise: a message key and its fields.

The command module (`dreamference/cli/host_root_helper_cmds.py`) holds the text for each key, so
the translation table moves every sentence a person reads in one step.
"""


class HelperRefusedError(ValueError):
    """A refusal with a key of `MESSAGES` in the command module, so the text is translated there.

    `str(refusal)` stays an English sentence for logs and callers that print it as it is.
    """

    def __init__(self, key: str, **fields: str) -> None:
        """Keep the message key and its fields.

        Args:
            key: The `MESSAGES` key, without the `refused.` prefix.
            **fields: The values the message names.
        """
        self.key = key
        self.fields = fields
        super().__init__(f"{key}: " + ", ".join(f"{k}={v}" for k, v in sorted(fields.items())))
