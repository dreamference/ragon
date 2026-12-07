package ai.dreamference.ragon.ide

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class AirgappedTest {
    @Test fun onlyAnObjectWithALevelFromASuccessfulRunIsAnAnswer() {
        assertEquals(AirgapLevel("on", "config"), AirgapReader.parseAnswer("""{"level":"on","source":"config"}""", 0))
        assertEquals(AirgapLevel("off", ""), AirgapReader.parseAnswer("""{"level":"off"}""", 0))
        assertNull(AirgapReader.parseAnswer("""{"level":"on"}""", 1))
        assertNull(AirgapReader.parseAnswer("""{"level":"maybe"}""", 0))
        assertNull(AirgapReader.parseAnswer("on", 0))
        assertNull(AirgapReader.parseAnswer("[]", 0))
        assertNull(AirgapReader.parseAnswer(null, 0))
        assertNull(AirgapReader.parseAnswer("""{"level":"on"}""", null))
    }

    @Test fun aRunThatHangsIsCutOffAndCountsAsNoAnswer() {
        val sleeper = File.createTempFile("ragon-sleep", ".sh").also { it.writeText("#!/bin/sh\nexec sleep 30\n"); it.setExecutable(true) }
        try {
            val started = System.nanoTime()
            assertNull(runBounded(listOf(sleeper.path), null, 1))
            assertTrue((System.nanoTime() - started) / 1_000_000_000 < 10, "the wait must be what is bounded")
        } finally {
            sleeper.delete()
        }
    }

    @Test fun noAnswerCountsAsOn() {
        assertTrue(AirgapReader.on("ragon", null, null, run = { _, _, _ -> null }))
        assertFalse(AirgapReader.on("ragon", null, null, run = { _, _, _ -> """{"level":"off","source":"default"}""" to 0 }))
    }

    @Test fun theStricterOfTheTwoPlacesWinsAndTheThreadIsPassedOnlyWhenSafe() {
        val calls = ArrayList<Pair<List<String>, File?>>()
        val project = File(System.getProperty("java.io.tmpdir"))
        val run: AirgapRun = { _, args, cwd ->
            calls.add(args to cwd)
            (if (cwd == null) """{"level":"off","source":"default"}""" else """{"level":"on","source":"dreamference.toml"}""") to 0
        }
        assertTrue(AirgapReader.on("ragon", "thread-1", project, run))
        assertEquals(listOf("airgapped", "--json", "--thread", "thread-1"), calls[0].first)
        calls.clear()
        AirgapReader.on("ragon", "a; rm -rf /", null, run)
        assertEquals(listOf("airgapped", "--json"), calls.single().first)
    }
}
