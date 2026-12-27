package ai.dreamference.ragon.ide

import java.io.File

/** Which step of the finder answered: the tool window shows it. */
enum class FoundVia { SETTING, PATH, INSTALL }

data class Found(val path: String, val via: FoundVia)

/** The platform the finder reasons about (injected so tests run every one on any host). */
enum class Platform { LINUX, MAC, WINDOWS;
    companion object {
        fun current(): Platform {
            val os = System.getProperty("os.name").lowercase()
            return when {
                os.contains("win") -> WINDOWS
                os.contains("mac") || os.contains("darwin") -> MAC
                else -> LINUX
            }
        }
    }
}

object Strings {
    const val INSTALL_COMMAND_POSIX = "bash install.sh"
    const val INSTALL_COMMAND_WINDOWS = "powershell -ExecutionPolicy Bypass -File .\\install.ps1"
}

/** The release page: the only link the panel offers when nothing is found (§3.2 step 4). */
const val RELEASE_PAGE = "https://github.com/dreamference/ragon/releases"

/** What the panel shows when nothing is found. */
data class NotInstalled(val message: String, val command: String, val link: String)

/**
 * The arguments of the child: `ragon ide-bridge --stdio`, which starts the app-server itself and vets every
 * message with the shared policy (§7). The plug-in never starts `app-server` directly.
 */
val IDE_BRIDGE_ARGS = listOf("ide-bridge", "--stdio")

/**
 * Finding `ragon` (spec §3.2): the setting, `ragon` on the `PATH`, then the installer's places.
 * Nothing found is an answer too. Mirrors `ide/vscode/src/node.ts`; the setting, the environment and
 * the file test arrive as arguments so no IDE API is needed.
 */
object RagonFinder {
    /** A Windows path that names one place whatever folder it is read in: with its drive, or on a share (`FULL` of `desktop/shared/programs.ts`). */
    private val windowsFull = Regex("^(?:[A-Za-z]:[\\\\/]|[\\\\/]{2}[^\\\\/])")

    private fun isAbsolute(path: String, platform: Platform): Boolean =
        if (platform == Platform.WINDOWS) windowsFull.containsMatchIn(path) else path.startsWith("/")

    /**
     * Whether `path` starts that very file: the rule of the desktop app's `programFile` (#4181). Windows adds an ending
     * to a name without one and drops dots and spaces at its end, so such a name would start another file.
     */
    private fun startsAsNamed(path: String, platform: Platform): Boolean {
        if (!isAbsolute(path, platform)) return false
        if (platform != Platform.WINDOWS) return true
        val name = path.substringAfterLast('\\').substringAfterLast('/')
        return Regex("\\..").containsMatchIn(name) && !path.endsWith('.') && !path.endsWith(' ')
    }

    private fun join(platform: Platform, vararg parts: String): String {
        val sep = if (platform == Platform.WINDOWS) "\\" else "/"
        return parts.mapIndexed { i, p -> if (i == 0) p.trimEnd('/', '\\') else p.trim('/', '\\') }.joinToString(sep)
    }

    fun runnableFile(candidate: String, platform: Platform = Platform.current()): Boolean {
        val f = File(candidate)
        if (!f.isFile) return false
        return platform == Platform.WINDOWS || f.canExecute()
    }

    /** The installer's places for `ragon`, in the order tried (§3.2 step 3). */
    fun installLocations(platform: Platform, env: Map<String, String>, home: String): List<String> {
        if (platform == Platform.WINDOWS) {
            val dir = env["RAGON_INSTALL_DIR"]
            val local = env["LOCALAPPDATA"]
            return buildList {
                if (!dir.isNullOrEmpty() && isAbsolute(dir, platform)) add(join(platform, dir, "ragon.exe"))
                if (!local.isNullOrEmpty() && isAbsolute(local, platform)) add(join(platform, local, "Programs", "Ragon", "bin", "ragon.exe"))
            }
        }
        val absoluteHome = home.isNotEmpty() && isAbsolute(home, platform)
        val places = ArrayList<String>()
        if (absoluteHome) places.add(join(platform, home, ".local", "bin", "ragon"))
        if (platform == Platform.MAC) {
            places.add("/Applications/Ragon.app/Contents/Resources/ragon")
            if (absoluteHome) places.add(join(platform, home, "Applications", "Ragon.app", "Contents", "Resources", "ragon"))
        }
        return places
    }

    /**
     * Steps 1 to 3 of §3.2; null is step 4. A setting that is not an absolute path or names no
     * executable file does not fall through silently: it answers null so the panel can say so.
     */
    fun find(
        setting: String? = null,
        env: Map<String, String> = System.getenv(),
        platform: Platform = Platform.current(),
        home: String = env["HOME"] ?: env["USERPROFILE"] ?: System.getProperty("user.home") ?: "",
        isFile: (String) -> Boolean = { runnableFile(it, platform) },
    ): Found? {
        val named = setting?.trim().orEmpty()
        if (named.isNotEmpty()) {
            if (!startsAsNamed(named, platform)) return null
            return if (isFile(named)) Found(named, FoundVia.SETTING) else null
        }
        val windows = platform == Platform.WINDOWS
        val name = if (windows) "ragon.exe" else "ragon"
        val pathValue = env["PATH"] ?: env["Path"] ?: ""
        // Only absolute entries: an empty or relative one would be read against the project folder.
        val folders = pathValue.split(if (windows) ';' else ':').map { if (windows) it.trim().removeSurrounding("\"") else it }
        for (dir in folders.filter { it.isNotEmpty() }) {
            if (!isAbsolute(dir, platform)) continue
            val candidate = join(platform, dir, name)
            if (startsAsNamed(candidate, platform) && isFile(candidate)) return Found(candidate, FoundVia.PATH)
        }
        for (candidate in installLocations(platform, env, home)) {
            if (startsAsNamed(candidate, platform) && isFile(candidate)) return Found(candidate, FoundVia.INSTALL)
        }
        return null
    }

    fun notInstalled(setting: String? = null, platform: Platform = Platform.current()): NotInstalled {
        val named = setting?.trim().orEmpty()
        val message = when {
            named.isEmpty() -> Messages.text("notInstalled")
            isAbsolute(named, platform) -> Messages.text("executableNotRunnable", "path" to named)
            else -> Messages.text("executableMustBeAbsolute", "path" to named)
        }
        return NotInstalled(
            message,
            if (platform == Platform.WINDOWS) Strings.INSTALL_COMMAND_WINDOWS else Strings.INSTALL_COMMAND_POSIX,
            RELEASE_PAGE,
        )
    }
}
