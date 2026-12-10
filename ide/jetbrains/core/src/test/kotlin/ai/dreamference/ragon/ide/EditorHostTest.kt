package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class EditorHostTest {
    private var session: AppServerSession? = null

    @AfterTest fun tearDown() { session?.stop() }

    private fun host(airgapOn: Boolean, composed: String? = "COMPOSED", sent: MutableList<Map<String, Any?>> = ArrayList()): Pair<EditorHost, MutableList<Map<String, Any?>>> {
        val java = File(System.getProperty("java.home"), "bin/java").path
        val command = listOf(java, "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer")
        val initialized = AtomicBoolean(false)
        val s = AppServerSession(
            Found(java, FoundVia.SETTING), ClientInfo(version = "0"),
            object : SessionListener {
                override fun message(message: Map<String, Any?>) { sent.add(message) }
                override fun diagnostic(text: String) {}
                override fun exited(code: Int?) {}
                override fun initialized(answer: Map<String, Any?>) { initialized.set(true) }
            },
            { PlainPrompts() }, restart = null, command = command,
        )
        session = s
        s.start()
        val start = System.nanoTime(); while (!initialized.get() && System.nanoTime() - start < 20_000_000_000L) Thread.sleep(20)
        val level = if (airgapOn) "{\"level\":\"on\",\"source\":\"config\"}" else "{\"level\":\"off\",\"source\":\"default\"}"
        return EditorHost(s, "ragon", null, askRoot = "/nonexistent/ask", airgapRun = { _, _, _ -> level to 0 }, compose = { _, _, _ -> composed }) to sent
    }

    @Test fun aShellCommandIsRefusedAtOnAndPassesAtOff() {
        val shell = obj("id" to 1L, "method" to "thread/shellCommand", "params" to obj("threadId" to "t1", "command" to "ls"))
        val (on, _) = host(airgapOn = true)
        val refused = on.send(shell)
        assertTrue(isRefusal(refused))
        assertTrue((refused!![FAILED] as String).contains("/airgapped off"))
        session!!.stop()
        val (off, _) = host(airgapOn = false)
        assertEquals(null, off.send(shell))
    }

    @Test fun aNamedPromptIsComposedBeforeVettingAndAnUncomposablePromptIsRefused() {
        val start = obj("id" to 2L, "method" to "thread/start", "params" to obj("prompt" to "high-swe"))
        val (ok, _) = host(airgapOn = false, composed = "TEXT")
        assertEquals(null, ok.send(start))
        session!!.stop()
        val (bad, _) = host(airgapOn = false, composed = null)
        val refused = bad.send(start)
        assertEquals(FilterText.noPrompt("high-swe"), refused!![FAILED])
    }
}
