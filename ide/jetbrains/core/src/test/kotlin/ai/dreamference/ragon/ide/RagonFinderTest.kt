package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class RagonFinderTest {
    private fun finder(files: Set<String>) = { path: String -> path in files }

    @org.testng.annotations.Test(groups = ["germanMessages"])
    fun germanMissingBinaryHelpPreservesTheSettingAndInstallCommand() {
        val missing = RagonFinder.notInstalled(null, Platform.WINDOWS)
        assertEquals("Ragon ist auf diesem Gerät nicht installiert", missing.message)
        assertEquals(Strings.INSTALL_COMMAND_WINDOWS, missing.command)
        assertEquals(RELEASE_PAGE, missing.link)
        val relative = RagonFinder.notInstalled("~/{path}", Platform.LINUX)
        assertEquals("ragon.executable muss ein absoluter Pfad sein (~ wird nicht expandiert): ~/{path}", relative.message)
        val absolute = RagonFinder.notInstalled("/abs/{path}", Platform.LINUX)
        assertEquals("ragon.executable verweist auf keine ausführbare Datei: /abs/{path}", absolute.message)
    }

    @Test fun theSettingWinsWhenItIsAnExecutableFile() {
        val found = RagonFinder.find("/opt/r/ragon", mapOf("PATH" to "/usr/bin"), Platform.LINUX, "/home/u", finder(setOf("/opt/r/ragon", "/usr/bin/ragon")))
        assertEquals(Found("/opt/r/ragon", FoundVia.SETTING), found)
    }

    @Test fun aBadSettingDoesNotFallThrough() {
        val files = setOf("/usr/bin/ragon")
        val env = mapOf("PATH" to "/usr/bin")
        assertNull(RagonFinder.find("ragon", env, Platform.LINUX, "/home/u", finder(files)))
        assertNull(RagonFinder.find("~/bin/ragon", env, Platform.LINUX, "/home/u", finder(files)))
        assertNull(RagonFinder.find("/missing/ragon", env, Platform.LINUX, "/home/u", finder(files)))
        assertEquals("ragon.executable must be an absolute path (~ is not expanded): ragon", RagonFinder.notInstalled("ragon", Platform.LINUX).message)
        assertEquals("ragon.executable is not an executable file: /missing/ragon", RagonFinder.notInstalled("/missing/ragon", Platform.LINUX).message)
    }

    @Test fun thePathComesBeforeTheInstallPlacesAndSkipsRelativeEntries() {
        val env = mapOf("PATH" to ":rel/bin:/a:/b")
        val files = setOf("rel/bin/ragon", "/b/ragon", "/home/u/.local/bin/ragon")
        assertEquals(Found("/b/ragon", FoundVia.PATH), RagonFinder.find(null, env, Platform.LINUX, "/home/u", finder(files)))
    }

    @Test fun theInstallPlacesPerPlatform() {
        assertEquals(
            Found("/home/u/.local/bin/ragon", FoundVia.INSTALL),
            RagonFinder.find("", mapOf("PATH" to "/usr/bin"), Platform.LINUX, "/home/u", finder(setOf("/home/u/.local/bin/ragon"))),
        )
        assertEquals(
            listOf("/home/u/.local/bin/ragon", "/Applications/Ragon.app/Contents/Resources/ragon", "/home/u/Applications/Ragon.app/Contents/Resources/ragon"),
            RagonFinder.installLocations(Platform.MAC, emptyMap(), "/home/u"),
        )
        assertEquals(
            listOf("C:\\ragon\\ragon.exe", "C:\\Users\\u\\AppData\\Local\\Programs\\Ragon\\bin\\ragon.exe"),
            RagonFinder.installLocations(Platform.WINDOWS, mapOf("RAGON_INSTALL_DIR" to "C:\\ragon", "LOCALAPPDATA" to "C:\\Users\\u\\AppData\\Local"), "C:\\Users\\u"),
        )
        assertEquals(emptyList(), RagonFinder.installLocations(Platform.LINUX, emptyMap(), "relative"))
    }

    @Test fun windowsSplitsThePathOnSemicolonAndLooksForTheExe() {
        val env = mapOf("Path" to "C:\\Tools;C:\\Ragon\\bin")
        val files = setOf("C:\\Ragon\\bin\\ragon.exe")
        assertEquals(Found("C:\\Ragon\\bin\\ragon.exe", FoundVia.PATH), RagonFinder.find(null, env, Platform.WINDOWS, "C:\\Users\\u", finder(files)))
    }

    @Test fun nothingFoundOffersTheInstallCommandAndTheReleasePage() {
        assertNull(RagonFinder.find(null, emptyMap(), Platform.LINUX, "/home/u", finder(emptySet())))
        val help = RagonFinder.notInstalled(null, Platform.WINDOWS)
        assertEquals("Ragon is not installed on this machine", help.message)
        assertEquals(Strings.INSTALL_COMMAND_WINDOWS, help.command)
        assertEquals("https://github.com/dreamference/ragon/releases", help.link)
        assertEquals(Strings.INSTALL_COMMAND_POSIX, RagonFinder.notInstalled(null, Platform.MAC).command)
    }
}
