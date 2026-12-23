"""Digit-only admin inputs are plain ASCII digits: `str.isdigit()` also says yes to "²" and "٩٠"."""

import pytest

from dreamference.admin.result_adapters import AdminResultAdapters

ODD = ["\u00b2", "\u0669\u0660", "\uff19\uff10", "9" * 5000, "1_0", "+5", " 5", "-1", ""]


@pytest.mark.parametrize("tail", [text for text in ODD if text], ids=lambda t: ascii(t)[:12])
def test_a_page_token_offset_is_plain_ascii_digits(tail):
    items = [{"id": str(i)} for i in range(5)]
    with pytest.raises(ValueError, match="invalid pageToken"):
        AdminResultAdapters.paginate(items, page_size=2, page_token=f"offset:{tail}")
    assert AdminResultAdapters.paginate(items, page_size=2, page_token="offset:2")["items"]
