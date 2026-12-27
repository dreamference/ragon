"""A JSON fraction or exponent with its numeric value and original spelling."""


class StoredFloat(float):
    """Keep normal float comparisons and arithmetic while retaining the token for a file rewrite."""

    token: str

    def __new__(cls, token: str) -> "StoredFloat":
        """Construct from the number token supplied by the JSON decoder."""
        number = super().__new__(cls, token)
        number.token = token
        return number
