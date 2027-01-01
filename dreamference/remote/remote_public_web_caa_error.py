"""The refusal when the CAA records of the public page's name are missing or different."""

from dreamference.remote.remote_public_route_error import PublicRouteError


class PublicWebCaaError(PublicRouteError):
    """The name servers were read, and the two records are missing or different."""

    def __init__(self, fault: str, records: list[str]) -> None:
        """`fault` is the sentence about the name, `records` the two lines to add."""
        super().__init__("\n  ".join([f"{fault} Add them and run this again:", *records]))
        self.fault = fault
        self.records = records


__all__ = ["PublicWebCaaError"]
