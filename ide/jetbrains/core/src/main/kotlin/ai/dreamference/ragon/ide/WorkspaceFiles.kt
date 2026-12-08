package ai.dreamference.ragon.ide

import java.io.File
import java.nio.file.Files
import java.nio.file.Path
import java.nio.file.Paths

/** What the editor host reads of the disk; a stand-in in tests. */
interface FileSystemReader {
    fun readText(path: String): String?
    fun realpath(path: String): String?
    fun isSymlink(path: String): Boolean
}

object NioFileSystemReader : FileSystemReader {
    override fun readText(path: String): String? = try { File(path).takeIf { it.isFile }?.readText() } catch (_: Exception) { null }
    override fun realpath(path: String): String? = try { Paths.get(path).toRealPath().toString() } catch (_: Exception) { null }
    override fun isSymlink(path: String): Boolean = try { Files.isSymbolicLink(Paths.get(path)) } catch (_: Exception) { false }
}

data class ResolvedFile(val fsPath: String, val displayPath: String, val rootPath: String)

/** A path from the server, resolved inside the project's folders or refused (the port of `resolveWorkspaceFile`). */
object WorkspaceFiles {
    private val SHORT_GIT = Regex("git~\\d+")

    /**
     * True for `.git` and what Windows treats as the same name: any case, trailing dots and spaces
     * (`.git.`, `.git `), an alternate data stream (`.git::$INDEX_ALLOCATION`) and the 8.3 short name
     * (`GIT~1`). Judged by the name alone so it holds on every host.
     */
    fun isGitAlias(segment: String): Boolean {
        val name = segment.substringBefore(':').trimEnd('.', ' ').lowercase()
        return name == ".git" || SHORT_GIT.matches(name)
    }

    /** True when some segment of `path` (split on either separator) is `.git` or an alias of it. */
    fun touchesGit(path: String): Boolean = path.split('\\', '/').any { isGitAlias(it) }

    /** True when the relative path starts with a `..` segment (a file named `..hidden` does not). */
    private fun leavesUp(rel: String): Boolean = rel == ".." || rel.startsWith("../") || rel.startsWith("..\\")

    private fun inside(root: Path, p: Path): Boolean {
        val rel = root.relativize(p).toString()
        return rel.isNotEmpty() && !leavesUp(rel) && !Paths.get(rel).isAbsolute
    }

    private fun escapes(rel: String): Boolean = rel == "" || leavesUp(rel) || Paths.get(rel).isAbsolute || touchesGit(rel)

    /** True when some segment of `target` below `root` is a symbolic link. */
    fun hasSymlinkSegment(root: String, target: String, fs: FileSystemReader = NioFileSystemReader): Boolean {
        val r = Paths.get(root)
        val t = Paths.get(target)
        if (!inside(r, t)) return false
        var walk = r
        for (segment in r.relativize(t)) {
            walk = walk.resolve(segment)
            if (fs.isSymlink(walk.toString())) return true
        }
        return false
    }

    fun resolve(rawPath: String, roots: List<String>, cwd: String? = null, fs: FileSystemReader = NioFileSystemReader): ResolvedFile? {
        if (rawPath.isEmpty() || rawPath.contains('\u0000') || touchesGit(rawPath)) return null
        val rootPaths = roots.filter { it.isNotEmpty() && Paths.get(it).isAbsolute }.map { Paths.get(it).normalize() }
        if (rootPaths.isEmpty()) return null
        var baseDir = rootPaths[0]
        if (cwd != null && !cwd.contains('\u0000') && Paths.get(cwd).isAbsolute) {
            val c = Paths.get(cwd).normalize()
            if (rootPaths.any { c == it || inside(it, c) }) baseDir = c
        }
        val raw = Paths.get(rawPath)
        val candidate = (if (raw.isAbsolute) raw else baseDir.resolve(raw)).normalize()
        val root = rootPaths.firstOrNull { inside(it, candidate) } ?: return null
        val lexicalRel = root.relativize(candidate).toString()
        if (touchesGit(candidate.toString()) || touchesGit(lexicalRel)) return null
        val realRoot = Paths.get(fs.realpath(root.toString()) ?: root.toString())
        var walk = root
        for (segment in root.relativize(candidate)) {
            if (isGitAlias(segment.toString())) return null
            walk = walk.resolve(segment)
            if (fs.isSymlink(walk.toString())) {
                val real = fs.realpath(walk.toString()) ?: return null
                if (escapes(realRoot.relativize(Paths.get(real)).toString())) return null
            }
        }
        // The nearest existing ancestor must also stay inside (a dangling or new path below a link).
        var ancestor: Path? = candidate
        while (ancestor != null && ancestor.startsWith(root)) {
            val real = fs.realpath(ancestor.toString())
            if (real != null) {
                val rel = realRoot.relativize(Paths.get(real)).toString()
                if ((ancestor == candidate && rel == "") || (rel != "" && escapes(rel))) return null
                break
            }
            ancestor = ancestor.parent
        }
        return ResolvedFile(candidate.toString(), lexicalRel.replace(File.separatorChar, '/'), root.toString())
    }
}
