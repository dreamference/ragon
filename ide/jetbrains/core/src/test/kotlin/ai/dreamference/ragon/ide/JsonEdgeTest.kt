package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith

/** Parser and writer edges the bridge frames rely on: escapes, numbers, whitespace, duplicate keys, error paths. */
class JsonEdgeTest {
    @Test fun aSurrogatePairEscapeParsesToOneCodePointAndIsWrittenRaw() {
        val parsed = Json.parse("\"\\ud83d\\ude00\"") as String
        assertEquals("\uD83D\uDE00", parsed)
        assertEquals(1, parsed.codePointCount(0, parsed.length))
        assertEquals("\"\uD83D\uDE00\"", Json.stringify(parsed))
    }

    @Test fun everyShortEscapeIsReadAndControlCharactersAreWrittenAsLowerCaseUnicode() {
        assertEquals("\"\\/\b\u000c\n\r\t", Json.parse("\"\\\"\\\\\\/\\b\\f\\n\\r\\t\""))
        assertEquals("\"\\b\\f\\n\\r\\t\"", Json.stringify("\b\u000c\n\r\t"))
        assertEquals("\"\\u001f\"", Json.stringify("\u001f"))
        assertEquals("/", Json.parse("\"\\u002F\""))
    }

    @Test fun truncatedAndUnknownEscapesAreRefused() {
        for (bad in listOf("\"\\u12\"", "\"\\u12", "\"\\", "\"abc", "\"\\x41\"")) {
            assertFailsWith<JsonException>(bad) { Json.parse(bad) }
        }
    }

    @Test(
        expectedExceptions = [AssertionError::class],
        description = "bug #6068",
    )
    fun aNonHexUnicodeEscapeIsRefusedAsJsonException() {
        for (bad in listOf("\"\\uzzzz\"", "\"\\u+041\"", "\"\\u-001\"")) {
            assertFailsWith<JsonException>(bad) { Json.parse(bad) }
        }
    }

    @Test fun numbersKeepIntegersAsLongsAndFallBackToDoublesWhenTheyDoNotFit() {
        assertEquals(0L, Json.parse("-0"))
        assertEquals(-12L, Json.parse("-12"))
        assertEquals(1000.0, Json.parse("1e3"))
        assertEquals(1.5, Json.parse("1.5"))
        assertEquals(9.223372036854775808E18, Json.parse("9223372036854775808"))
        assertEquals("1000", Json.stringify(Json.parse("1e3")))
        assertEquals("1.5", Json.stringify(1.5))
        assertEquals("9223372036854775807", Json.stringify(Long.MAX_VALUE))
    }

    @Test fun malformedNumbersAreRefused() {
        for (bad in listOf("-", "1-2", "1.2.3", "1e", "--1", "[1,-]")) {
            assertFailsWith<JsonException>(bad) { Json.parse(bad) }
        }
    }

    @Test fun whitespaceBetweenTokensIsAcceptedAndTheLastDuplicateKeyWinsInFirstSeenPosition() {
        val value = Json.asObject(Json.parse(" \t\r\n{ \"a\" : [ 1 , 2 ] , \"b\":1,\"a\":3 } \n"))!!
        assertEquals(listOf("a", "b"), value.keys.toList())
        assertEquals(3L, value["a"])
    }

    @Test fun emptyContainersAndNestedStructuresRoundTrip() {
        val text = """{"a":{},"b":[],"c":[[],[{}]],"d":null,"e":false}"""
        assertEquals(text, Json.stringify(Json.parse(text)))
    }

    @Test fun structuralMistakesAreRefused() {
        for (bad in listOf("{1:2}", "{\"a\":}", "[1 2]", "{\"a\":1 \"b\":2}", "[", "{\"a\"", "tru", "-x", "?", "{\"a\":1,}")) {
            assertFailsWith<JsonException>(bad) { Json.parse(bad) }
        }
    }

    @Test fun aValueThatIsNotJsonCannotBeWritten() {
        assertFailsWith<JsonException> { Json.stringify(Any()) }
    }

    @Test fun copyIsIndependentOfTheOriginal() {
        val original = Json.parse("""{"a":{"b":[1]}}""") as MutableMap<String, Any?>
        val copy = Json.copy(original) as MutableMap<String, Any?>
        (copy["a"] as MutableMap<String, Any?>)["b"] = "changed"
        assertEquals("""{"a":{"b":[1]}}""", Json.stringify(original))
    }

    @Test fun asObjectIsNullForNonObjects() {
        assertEquals(null, Json.asObject(Json.parse("[1]")))
        assertEquals(null, Json.asObject(null))
    }
}
