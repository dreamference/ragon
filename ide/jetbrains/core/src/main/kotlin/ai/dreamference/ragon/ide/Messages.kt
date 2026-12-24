package ai.dreamference.ragon.ide

/**
 * Every user-facing string of the plugin, in the 20 languages of the site (IE-9). The text lives in
 * `i18n/<code>.json` next to this class, one file per language, `en` the base; `{name}` marks a
 * value the caller fills in. A string a language file lacks falls back to English, never to a blank.
 */
object Messages {
    /** The site's languages in the site's order (website/src/languages.json); `en` is the base. */
    val LANGUAGES: List<String> = listOf("en", "zh", "hi", "es", "ar", "fr", "bn", "pt", "id", "ur", "ru", "de", "ja", "pcm", "mr", "vi", "te", "sw", "ha", "tr")

    /** Right-to-left languages. */
    val RTL: Set<String> = setOf("ar", "ur")

    /** Keys whose text is the same in English and in a translation (none today: every string is translated). */
    val SHARED_WITH_ENGLISH: Set<String> = emptySet()

    private val PLACEHOLDER = Regex("\\{([A-Za-z][A-Za-z0-9_]*)\\}")
    private val tables = HashMap<String, Map<String, String>>()

    /** The raw table of one language code; empty when the code is unknown. */
    @Synchronized
    fun table(code: String): Map<String, String> = tables.getOrPut(code) {
        if (code !in LANGUAGES) return@getOrPut emptyMap()
        val stream = Messages::class.java.getResourceAsStream("i18n/$code.json") ?: return@getOrPut emptyMap()
        val text = stream.use { String(it.readBytes(), Charsets.UTF_8) }
        Json.asObject(Json.parse(text))?.mapNotNull { (k, v) -> (v as? String)?.let { k to it } }?.toMap() ?: emptyMap()
    }

    val KEYS: Set<String> get() = table("en").keys

    /** The language a locale tag (`pt-BR`, `zh_TW`, `de`) selects; English when none. */
    fun languageOf(tag: String?): String {
        val base = (tag ?: "").lowercase().split('-', '_')[0]
        return if (base in LANGUAGES) base else "en"
    }

    /** The text of [key] in the language of [tag], `{name}` filled from [args]; the key itself if unknown. */
    fun get(tag: String?, key: String, vararg args: Pair<String, String>): String {
        val raw = table(languageOf(tag))[key] ?: table("en")[key] ?: return key
        val values = args.toMap()
        // One pass: a value that itself contains {name} is not substituted again.
        return PLACEHOLDER.replace(raw) { m -> values[m.groupValues[1]] ?: m.value }
    }

    /** Same, in the JVM's default language: the system's, since IDE language packs exist for few of [LANGUAGES]. */
    fun text(key: String, vararg args: Pair<String, String>): String = get(java.util.Locale.getDefault().toLanguageTag(), key, *args)
}
