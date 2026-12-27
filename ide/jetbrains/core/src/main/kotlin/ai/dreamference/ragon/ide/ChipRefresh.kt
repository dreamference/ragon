package ai.dreamference.ragon.ide

/**
 * Refreshes the line above the message box without holding the UI thread: `look` takes the cheap part there, `describe`
 * does the rest on a background thread. One read at a time: a tick during a slow one asks for one more after it, so
 * reads never pile up. Every method is called on the UI thread.
 */
class ChipRefresh<T>(
    private val look: () -> T,
    private val describe: (T) -> String,
    private val show: (String) -> Unit,
    private val background: (() -> Unit) -> Unit,
    private val ui: (() -> Unit) -> Unit,
) {
    private var reading = false
    private var again = false
    private var dropped = 0

    fun refresh() {
        if (reading) again = true else read()
    }

    /** What is being read now is not to be shown: the line has been given another text. */
    fun drop() {
        dropped += 1
        again = false
    }

    private fun read() {
        val seen = look()
        val drops = dropped
        reading = true
        background {
            val text = runCatching { describe(seen) }.getOrNull()
            ui {
                reading = false
                if (text != null && drops == dropped) show(text)
                if (again) {
                    again = false
                    read()
                }
            }
        }
    }
}
