package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith

class JsonTest {
    @Test fun roundTripKeepsKeyOrderAndTypes() {
        val text = """{"id":1,"method":"thread/list","params":{"limit":5,"q":"a\"b\n\u00e9","xs":[1,2.5,true,null]}}"""
        val value = Json.parse(text)
        assertEquals(text.replace("\\u00e9", "é"), Json.stringify(value))
        assertEquals(1L, Json.asObject(value)!!["id"])
    }

    @Test fun stringIdsAndNumbersStringifyAsJavaScriptDoes() {
        assertEquals("1", Json.stringify(1L))
        assertEquals("\"a\"", Json.stringify("a"))
        assertEquals("\"\\u0001\"", Json.stringify("\u0001"))
    }

    @Test fun rejectsWhatIsNotJson() {
        for (bad in listOf("", "{", "[1,]x", "{\"a\" 1}", "nul", "{} {}", "\"a\nb\"")) assertFailsWith<JsonException>(bad) { Json.parse(bad) }
    }

    @Test fun copyIsDeep() {
        val original = Json.parse("""{"a":{"b":[1]}}""")
        val copy = Json.copy(original)
        assertEquals(original, copy)
    }
}
