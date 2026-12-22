package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

/** Windows, macOS and path-shape branches of the finder that RagonFinderTest does not reach. */
class RagonFinderPlatformTest {
    private fun finder(files: Set<String>) = { path: String -> path in files }

    @Test fun aWindowsSettingMustBeADriveOrUncPathAndIsTrimmed() {
        val files = setOf("C:\\r\\ragon.exe", "\\\\srv\\share\\ragon.exe", "D:/r/ragon.exe")
        assertEquals(Found("C:\\r\\ragon.exe", FoundVia.SETTING), RagonFinder.find("  C:\\r\\ragon.exe  ", emptyMap(), Platform.WINDOWS, "C:\\Users\\u", finder(files)))
        assertEquals(Found("\\\\srv\\share\\ragon.exe", FoundVia.SETTING), RagonFinder.find("\\\\srv\\share\\ragon.exe", emptyMap(), Platform.WINDOWS, "C:\\Users\\u", finder(files)))
        assertEquals(Found("D:/r/ragon.exe", FoundVia.SETTING), RagonFinder.find("D:/r/ragon.exe", emptyMap(), Platform.WINDOWS, "C:\\Users\\u", finder(files)))
        for (bad in listOf("ragon.exe", "\\r\\ragon.exe", "C:ragon.exe", "/usr/bin/ragon")) {
            assertNull(RagonFinder.find(bad, emptyMap(), Platform.WINDOWS, "C:\\Users\\u", finder(files + bad)), bad)
        }
    }

    @Test fun aPosixSettingThatIsBlankIsTreatedAsUnset() {
        val env = mapOf("PATH" to "/usr/bin")
        assertEquals(Found("/usr/bin/ragon", FoundVia.PATH), RagonFinder.find("   ", env, Platform.LINUX, "/home/u", finder(setOf("/usr/bin/ragon"))))
        assertEquals(Found("/usr/bin/ragon", FoundVia.PATH), RagonFinder.find(null, env, Platform.MAC, "/Users/u", finder(setOf("/usr/bin/ragon"))))
    }

    @Test fun windowsPathEntriesSkipRelativeOnesAndTolerateTrailingSeparators() {
        val env = mapOf("PATH" to "tools;;.\\bin;C:\\Ragon\\bin\\;D:/x/")
        val files = setOf("tools\\ragon.exe", ".\\bin\\ragon.exe", "C:\\Ragon\\bin\\ragon.exe")
        assertEquals(Found("C:\\Ragon\\bin\\ragon.exe", FoundVia.PATH), RagonFinder.find(null, env, Platform.WINDOWS, "C:\\Users\\u", finder(files)))
        // A bare ragon (no .exe) on the Windows PATH is not the binary the finder asks for.
        assertNull(RagonFinder.find(null, mapOf("PATH" to "C:\\Ragon"), Platform.WINDOWS, "C:\\Users\\u", finder(setOf("C:\\Ragon\\ragon"))))
    }

    @Test fun windowsInstallPlacesIgnoreEmptyAndRelativeVariablesAndTheHomeFolder() {
        assertEquals(emptyList(), RagonFinder.installLocations(Platform.WINDOWS, emptyMap(), "C:\\Users\\u"))
        assertEquals(emptyList(), RagonFinder.installLocations(Platform.WINDOWS, mapOf("RAGON_INSTALL_DIR" to "", "LOCALAPPDATA" to "AppData\\Local"), "C:\\Users\\u"))
        assertEquals(
            listOf("C:\\Users\\u\\AppData\\Local\\Programs\\Ragon\\bin\\ragon.exe"),
            RagonFinder.installLocations(Platform.WINDOWS, mapOf("RAGON_INSTALL_DIR" to "bin", "LOCALAPPDATA" to "C:\\Users\\u\\AppData\\Local\\"), "C:\\Users\\u"),
        )
        assertEquals(
            listOf("\\\\srv\\tools\\ragon.exe"),
            RagonFinder.installLocations(Platform.WINDOWS, mapOf("RAGON_INSTALL_DIR" to "\\\\srv\\tools\\"), ""),
        )
    }

    @Test fun macKeepsTheSystemApplicationEvenWithoutAUsableHome() {
        assertEquals(listOf("/Applications/Ragon.app/Contents/Resources/ragon"), RagonFinder.installLocations(Platform.MAC, emptyMap(), ""))
        assertEquals(listOf("/Applications/Ragon.app/Contents/Resources/ragon"), RagonFinder.installLocations(Platform.MAC, emptyMap(), "Users/u"))
        assertEquals(emptyList(), RagonFinder.installLocations(Platform.LINUX, emptyMap(), ""))
    }

    @Test fun macFindsTheAppBundleAfterTheLocalBinFolder() {
        val app = "/Applications/Ragon.app/Contents/Resources/ragon"
        assertEquals(Found(app, FoundVia.INSTALL), RagonFinder.find(null, mapOf("PATH" to "/usr/bin"), Platform.MAC, "/Users/u", finder(setOf(app, "/Users/u/Applications/Ragon.app/Contents/Resources/ragon"))))
        assertEquals(Found("/Users/u/.local/bin/ragon", FoundVia.INSTALL), RagonFinder.find(null, emptyMap(), Platform.MAC, "/Users/u", finder(setOf(app, "/Users/u/.local/bin/ragon"))))
    }

    @Test fun aWindowsSettingThatIsNotRunnableNamesItInTheMessage() {
        assertEquals("ragon.executable is not an executable file: C:\\gone\\ragon.exe", RagonFinder.notInstalled("C:\\gone\\ragon.exe", Platform.WINDOWS).message)
        assertEquals("ragon.executable must be an absolute path (~ is not expanded): ~\\ragon.exe", RagonFinder.notInstalled("~\\ragon.exe", Platform.WINDOWS).message)
        assertEquals(Strings.INSTALL_COMMAND_WINDOWS, RagonFinder.notInstalled("C:\\gone\\ragon.exe", Platform.WINDOWS).command)
    }

    @Test fun theBridgeIsAlwaysStartedStdio() {
        assertEquals(listOf("ide-bridge", "--stdio"), IDE_BRIDGE_ARGS)
    }

    @Test fun platformDetectionNamesTheThreeFamilies() {
        val saved = System.getProperty("os.name")
        try {
            for ((name, expected) in listOf("Windows 11" to Platform.WINDOWS, "Mac OS X" to Platform.MAC, "Linux" to Platform.LINUX, "FreeBSD" to Platform.LINUX)) {
                System.setProperty("os.name", name)
                assertEquals(expected, Platform.current(), name)
            }
        } finally {
            System.setProperty("os.name", saved)
        }
    }
}
