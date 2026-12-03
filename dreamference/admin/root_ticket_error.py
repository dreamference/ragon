"""The refusal `RootTicket` raises: a message key and the text for it."""

from typing import Final

# Text for the caller to show, in one place and keyed so the translation table can take it in one step.
MESSAGES: Final[dict[str, str]] = {
    "refused.job_id": "The job id is not a short name of letters, digits, dashes and underscores.",
    "refused.node_id": "The node id is not a valid node id.",
    "refused.verb": "{verb} is not a root helper verb that takes a ticket.",
    "refused.args": "A ticket's arguments must be non-empty text without a line break or NUL.",
    "refused.lifetime": "A ticket lives at most 10 minutes.",
    "refused.key_unreadable": "The ticket key could not be read or used for signing.",
}


class RootTicketError(ValueError):
    """A ticket that is not issued, with the key of its text in `MESSAGES`."""

    def __init__(self, key: str, **fields: str) -> None:
        """Keep the message key and its fields.

        Args:
            key: The `MESSAGES` key, without the `refused.` prefix.
            **fields: The values the text names.
        """
        self.key = key
        self.fields = fields
        super().__init__(MESSAGES[f"refused.{key}"].format(**fields))
