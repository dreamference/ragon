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
    private val roots = listOf(whole("/work/p"))

    @Test fun insideIsResolved() {
        val r = WorkspaceFiles.resolve("src/a.kt", roots, null, Fs())!!
        assertEquals(whole("/work/p/src/a.kt"), r.fsPath)
        assertEquals("src/a.kt", r.displayPath)
    }

    @Test fun escapesAndInternalsAreRefused() {
        val fs = Fs()
        assertNull(WorkspaceFiles.resolve("../x", roots, null, fs))
        assertNull(WorkspaceFiles.resolve(whole("/outside/example.txt"), roots, null, fs))
        assertNull(WorkspaceFiles.resolve(".git/config", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("a/.GIT/hooks/x", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("a\u0000b", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("a", emptyList(), null, fs))
    }

    @Test fun linkOutOfTheProjectIsRefused() {
        assertNull(WorkspaceFiles.resolve("link/x", roots, null, Fs(mapOf(whole("/work/p/link") to "/etc"))))
        assertEquals(whole("/work/p/ok/x"), WorkspaceFiles.resolve("ok/x", roots, null, Fs(mapOf(whole("/work/p/ok") to whole("/work/p/real"))))?.fsPath)
    }

    @Test fun cwdInsideARootBasesRelativePaths() {
        assertEquals(whole("/work/p/sub/a"), WorkspaceFiles.resolve("a", roots, whole("/work/p/sub"), Fs())?.fsPath)
        assertEquals(whole("/work/p/a"), WorkspaceFiles.resolve("a", roots, whole("/work/p"), Fs())?.fsPath)
        assertEquals(whole("/work/p/a"), WorkspaceFiles.resolve("a", roots, null, Fs())?.fsPath, "no folder was named")
    }

    /** A folder that was named and cannot be the base has no stand-in: the file would be another one than the server means. */
    @Test fun aRelativePathHasNoBaseInAFolderThatIsNotTheProjects() {
        for (cwd in listOf(whole("/elsewhere"), whole("/work"), whole("/work/pp"), "/", "sub", "./sub", "", " ", whole("/work/p/\u0000"), whole("/work/p/../q"))) {
            for (path in listOf("a", "p/a", "../p/a", "work/p/a")) assertNull(WorkspaceFiles.resolve(path, roots, cwd, Fs()), "$path in '$cwd'")
            assertEquals(whole("/work/p/a"), WorkspaceFiles.resolve(whole("/work/p/a"), roots, cwd, Fs())?.fsPath, "a whole path needs no folder: '$cwd'")
        }
        assertNull(WorkspaceFiles.resolve("a", roots, whole("/work/p/.git"), Fs()))
    }

    // Red-team pass 2, D12: names Windows treats as `.git`.
    @Test fun ntfsAliasesOfDotGitAreRefused() {
        val fs = Fs()
        for (p in listOf(".git./config", ".git /config", ".git../config", "GIT~1/config", "a/git~2/hooks/x", ".git::\$INDEX_ALLOCATION/config", ".GiT:stream/x", "a\\.git.\\config", ".git.")) {
            assertNull(WorkspaceFiles.resolve(p, roots, null, fs), p)
        }
    }

    @Test fun namesThatMerelyLookLikeGitAreStillResolved() {
        val fs = Fs()
        for (p in listOf(".github/x.yml", ".gitignore", "git/x", "a.git/x", "gitx~1/y", "..hidden", "a/...b", ".gitmodules")) {
            assertEquals(whole("/work/p/$p"), WorkspaceFiles.resolve(p, roots, null, fs)?.fsPath, p)
        }
        assertNull(WorkspaceFiles.resolve("../x", roots, null, fs))
        assertNull(WorkspaceFiles.resolve("a/../../x", roots, null, fs))
    }

    @Test fun aliasPredicate() {
        for (n in listOf(".git", ".GIT", ".git.", ".git ", "GIT~1", ".git:x")) assertEquals(true, WorkspaceFiles.isGitAlias(n), n)
        for (n in listOf("", ".", "..", ".gitx", "x.git", "git", " .git")) assertEquals(false, WorkspaceFiles.isGitAlias(n), n)
    }
}
