"""The site's languages and the one line the service says in them (docs/dev/site-assistant.md)."""

from __future__ import annotations

import re
from typing import Final

# A language the site is not written in, or that could not be told.
UNKNOWN: Final[str] = "other"
# Said above a passage the site has in English only.
ENGLISH_ONLY: Final[dict[str, str]] = {
    "ar": "هذا النص متوفر على الموقع بالإنجليزية فقط:",
    "bn": "সাইটে এই লেখাটি শুধু ইংরেজিতে আছে:",
    "de": "Diesen Text gibt es auf der Website nur auf Englisch:",
    "es": "El sitio tiene este texto solo en inglés:",
    "fr": "Le site n'a ce texte qu'en anglais :",
    "ha": "Shafin yana da wannan rubutu da Turanci kawai:",
    "hi": "साइट पर यह पाठ केवल अंग्रेज़ी में है:",
    "id": "Teks ini di situs hanya tersedia dalam bahasa Inggris:",
    "ja": "この文章はサイトに英語版しかありません:",
    "mr": "साइटवर हा मजकूर फक्त इंग्रजीत आहे:",
    UNKNOWN: "The site has this text in English only:",
    "pcm": "Dis text dey di site for English only:",
    "pt": "O site tem este texto só em inglês:",
    "ru": "Этот текст есть на сайте только на английском:",
    "sw": "Tovuti ina maandishi haya kwa Kiingereza tu:",
    "te": "సైట్‌లో ఈ పాఠ్యం ఇంగ్లీషులో మాత్రమే ఉంది:",
    "tr": "Bu metin sitede yalnızca İngilizce var:",
    "ur": "سائٹ پر یہ متن صرف انگریزی میں ہے:",
    "vi": "Trang web chỉ có đoạn này bằng tiếng Anh:",
    "zh": "网站上这段文字只有英文版：",
}
LANGUAGES: Final[frozenset[str]] = frozenset({"en", *ENGLISH_ONLY} - {UNKNOWN})
# Words only English prose is full of: fewer of them than this share and the text is not read as English.
ENGLISH_WORDS: Final[frozenset[str]] = frozenset(
    "the is are to of and your you it not with for that from this can does has have at by when only be how "
    "what which my we".split()
)
ENGLISH_SHARE: Final[float] = 0.2


def in_english(text: str) -> bool:
    """Return True when the text reads as English; a question may be in another language than the page."""
    words = re.findall(r"[^\W\d_]+", text.lower())
    return bool(words) and sum(word in ENGLISH_WORDS for word in words) >= ENGLISH_SHARE * len(
        words
    )
