package ai.dreamference.ragon.ide

/**
 * A small JSON reader and writer for the app-server's JSON lines, so the core has no dependency and
 * cannot clash with the JSON libraries an IDE bundles. Objects are `LinkedHashMap<String, Any?>`
 * (key order kept), arrays `List<Any?>`, numbers `Long` or `Double`, plus `String`, `Boolean`, null.
 */
typealias JsonObject = MutableMap<String, Any?>

class JsonException(message: String) : Exception(message)

object Json {
    fun parse(text: String): Any? {
        val reader = Reader(text)
        reader.skipSpace()
        val value = reader.value()
        reader.skipSpace()
        if (!reader.done()) throw JsonException("trailing characters at ${reader.pos}")
        return value
    }

    fun stringify(value: Any?): String = StringBuilder().also { write(it, value) }.toString()

    @Suppress("UNCHECKED_CAST")
    fun isObject(value: Any?): Boolean = value is Map<*, *>

    @Suppress("UNCHECKED_CAST")
    fun asObject(value: Any?): Map<String, Any?>? = if (value is Map<*, *>) value as Map<String, Any?> else null

    /** A deep copy that is safe to change. */
    fun copy(value: Any?): Any? = when (value) {
        is Map<*, *> -> LinkedHashMap<String, Any?>().also { out -> value.forEach { (k, v) -> out[k as String] = copy(v) } }
        is List<*> -> value.map { copy(it) }
        else -> value
    }

    /** The value with the members of every object in the order of their names: two that say the same are written the same. A list keeps its order. */
    fun ordered(value: Any?): Any? = when (value) {
        is Map<*, *> -> value.entries.sortedBy { it.key as String }.associate { it.key to ordered(it.value) }
        is List<*> -> value.map(::ordered)
        else -> value
    }

    private fun write(out: StringBuilder, value: Any?) {
        when (value) {
            null -> out.append("null")
            is Boolean -> out.append(value.toString())
            is Int, is Long -> out.append(value.toString())
            is Double -> out.append(if (value == Math.floor(value) && Math.abs(value) < 1e15) value.toLong().toString() else value.toString())
            is Number -> out.append(value.toString())
            is String -> quote(out, value)
            is Map<*, *> -> {
                out.append('{')
                var first = true
                for ((k, v) in value) {
                    if (!first) out.append(',')
                    first = false
                    quote(out, k as String)
                    out.append(':')
                    write(out, v)
                }
                out.append('}')
            }
            is Iterable<*> -> {
                out.append('[')
                var first = true
                for (v in value) {
                    if (!first) out.append(',')
                    first = false
                    write(out, v)
                }
                out.append(']')
            }
            is Set<*> -> throw JsonException("a set is not JSON")
            else -> throw JsonException("not JSON: ${value::class.simpleName}")
        }
    }

    private fun quote(out: StringBuilder, s: String) {
        out.append('"')
        for (c in s) {
            when {
                c == '"' -> out.append("\\\"")
                c == '\\' -> out.append("\\\\")
                c == '\n' -> out.append("\\n")
                c == '\r' -> out.append("\\r")
                c == '\t' -> out.append("\\t")
                c == '\b' -> out.append("\\b")
                c == '\u000c' -> out.append("\\f")
                c < ' ' -> out.append("\\u%04x".format(c.code))
                else -> out.append(c)
            }
        }
        out.append('"')
    }

    private class Reader(val text: String) {
        var pos = 0

        fun done() = pos >= text.length

        fun skipSpace() {
            while (pos < text.length && text[pos] in " \t\n\r") pos++
        }

        fun value(): Any? {
            if (done()) throw JsonException("unexpected end")
            return when (val c = text[pos]) {
                '{' -> obj()
                '[' -> arr()
                '"' -> str()
                't' -> literal("true", true)
                'f' -> literal("false", false)
                'n' -> literal("null", null)
                else -> if (c == '-' || c in '0'..'9') num() else throw JsonException("unexpected '$c' at $pos")
            }
        }

        private fun literal(word: String, v: Any?): Any? {
            if (!text.startsWith(word, pos)) throw JsonException("bad literal at $pos")
            pos += word.length
            return v
        }

        private fun obj(): Any? {
            pos++
            val map = LinkedHashMap<String, Any?>()
            skipSpace()
            if (peek() == '}') { pos++; return map }
            while (true) {
                skipSpace()
                if (peek() != '"') throw JsonException("expected a key at $pos")
                val key = str()
                skipSpace()
                if (peek() != ':') throw JsonException("expected ':' at $pos")
                pos++
                skipSpace()
                map[key] = value()
                skipSpace()
                when (peek()) {
                    ',' -> pos++
                    '}' -> { pos++; return map }
                    else -> throw JsonException("expected ',' or '}' at $pos")
                }
            }
        }

        private fun arr(): Any? {
            pos++
            val list = ArrayList<Any?>()
            skipSpace()
            if (peek() == ']') { pos++; return list }
            while (true) {
                skipSpace()
                list.add(value())
                skipSpace()
                when (peek()) {
                    ',' -> pos++
                    ']' -> { pos++; return list }
                    else -> throw JsonException("expected ',' or ']' at $pos")
                }
            }
        }

        private fun peek(): Char = if (pos < text.length) text[pos] else throw JsonException("unexpected end")

        private fun str(): String {
            pos++
            val sb = StringBuilder()
            while (true) {
                if (done()) throw JsonException("unterminated string")
                val c = text[pos++]
                when {
                    c == '"' -> return sb.toString()
                    c == '\\' -> {
                        if (done()) throw JsonException("unterminated string")
                        when (val e = text[pos++]) {
                            '"' -> sb.append('"')
                            '\\' -> sb.append('\\')
                            '/' -> sb.append('/')
                            'b' -> sb.append('\b')
                            'f' -> sb.append('\u000c')
                            'n' -> sb.append('\n')
                            'r' -> sb.append('\r')
                            't' -> sb.append('\t')
                            'u' -> {
                                if (pos + 4 > text.length) throw JsonException("bad escape")
                                val digits = text.substring(pos, pos + 4)
                                if (!digits.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
                                    throw JsonException("bad escape")
                                }
                                sb.append(digits.toInt(16).toChar())
                                pos += 4
                            }
                            else -> throw JsonException("bad escape \\$e")
                        }
                    }
                    c < ' ' -> throw JsonException("control character in string")
                    else -> sb.append(c)
                }
            }
        }

        private fun num(): Any? {
            val start = pos
            if (text[pos] == '-') pos++
            while (pos < text.length && text[pos] in "0123456789.eE+-") pos++
            val s = text.substring(start, pos)
            return if (s.any { it in ".eE" }) s.toDoubleOrNull() ?: throw JsonException("bad number $s")
            else s.toLongOrNull() ?: s.toDoubleOrNull() ?: throw JsonException("bad number $s")
        }
    }
}
