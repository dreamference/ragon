package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class WorkspaceFilesTest {
    private class Fs(val links: Map<String, String> = emptyMap()) : FileSystemReader {
        override fun readText(path: String): String? = null
        override fun realpath(path: String): String? = links[path] ?: path
        override fun isSymlink(path: String) = path in links
    }
    private val roots = listOf("/work/p")

    @Test fun insideIsResolved() {
        val r = WorkspaceFiles.resolve("src/a.kt", roots, null, Fs())!!
        assertEquals("/work/p/src/a.kt", r.fsPath)
        assertEquals("src/a.kt", r.displayPath)
    }

    @Test fun escapesAndInternalsAreRefused() {
        val fs = Fs()
        assertNull(WorkspaceFiles.resolve("../x", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("/etc/passwd", roots, null, fs))
        assertNull(WorkspaceFiles.resolve(".git/config", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("a/.GIT/hooks/x", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("a\u0000b", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("a", emptyList(), null, fs))
    }

    @Test fun linkOutOfTheProjectIsRefused() {
        assertNull(WorkspaceFiles.resolve("link/x", roots, null, Fs(mapOf("/work/p/link" to "/etc"))))
        assertEquals("/work/p/ok/x", WorkspaceFiles.resolve("ok/x", roots, null, Fs(mapOf("/work/p/ok" to "/work/p/real")))?.fsPath)
    }

    @Test fun cwdInsideARootBasesRelativePaths() {
        assertEquals("/work/p/sub/a", WorkspaceFiles.resolve("a", roots, "/work/p/sub", Fs())?.fsPath)
        assertEquals("/work/p/a", WorkspaceFiles.resolve("a", roots, "/elsewhere", Fs())?.fsPath)
    }
}
