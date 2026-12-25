"""Why an invite or a reset link was refused."""

from collections.abc import Iterator
from contextlib import contextmanager

from dreamference.accounts.accounts_error import AccountsError


class AccountsInviteError(AccountsError):
    """A refusal with a code that a page can put in its reader's language."""

    def __init__(self, code: str, text: str) -> None:
        """Keeps the code beside the text.

        Args:
            code: One word for the reason.
            text: The reason, safe to show to the person who holds the link.
        """
        super().__init__(text)
        self.code = code

    @classmethod
    @contextmanager
    def coded(cls, code: str) -> Iterator[None]:
        """Gives an account rule's refusal in the block this code."""
        try:
            yield
        except AccountsError as error:
            raise cls(code, str(error)) from error
