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
    const val MAX_FILE_BYTES = 1024 * 1024
    private fun boundedText(input: java.io.InputStream): String {
        val bytes = input.readNBytes(MAX_FILE_BYTES + 1)
        if (bytes.size > MAX_FILE_BYTES) throw java.io.IOException("file exceeded the size limit")
        return Charsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(bytes)).toString()
    }

    override fun readText(path: String): String? {
        val file = Paths.get(path).toAbsolutePath().normalize()
        val root = file.root ?: throw java.io.IOException("file has no root")
        val noFollow = java.nio.file.LinkOption.NOFOLLOW_LINKS
        try {
            Files.newDirectoryStream(root).use { directory ->
                if (directory is java.nio.file.SecureDirectoryStream<Path>) {
                    // Hold each parent by handle as the next is opened. Replacing a directory by a link
                    // cannot redirect the final open out of the selected tree.
                    var parent: java.nio.file.SecureDirectoryStream<Path> = directory
                    val opened = ArrayList<java.nio.file.SecureDirectoryStream<Path>>()
                    try {
                        for (i in 0 until file.nameCount - 1) {
                            val next = parent.newDirectoryStream(file.getName(i), noFollow)
                            opened.add(next)
                            parent = next
                        }
                        val name = file.fileName
                        val attr = parent.getFileAttributeView(name, java.nio.file.attribute.BasicFileAttributeView::class.java, noFollow).readAttributes()
                        if (!attr.isRegularFile || attr.size() > MAX_FILE_BYTES) throw java.io.IOException("cannot read file within limit")
                        return parent.newByteChannel(name, setOf(java.nio.file.StandardOpenOption.READ, noFollow)).use {
                            boundedText(java.nio.channels.Channels.newInputStream(it))
                        }
                    } finally {
                        opened.asReversed().forEach { it.close() }
                    }
                }
            }
            // Providers without directory handles must identify the same ordinary file before and after the read.
            val attributes = java.nio.file.attribute.BasicFileAttributes::class.java
            val before = Files.readAttributes(file, attributes, noFollow)
            if (!before.isRegularFile || before.size() > MAX_FILE_BYTES || file.toRealPath() != file) throw java.io.IOException("unsafe file")
            val text = Files.newInputStream(file, noFollow).use(::boundedText)
            val after = Files.readAttributes(file, attributes, noFollow)
            if (file.toRealPath() != file || before.fileKey() == null || before.fileKey() != after.fileKey() ||
                before.lastModifiedTime() != after.lastModifiedTime() || before.size() != after.size()) throw java.io.IOException("file changed while reading")
            return text
        } catch (_: java.nio.file.NoSuchFileException) {
            return null
        }
    }
    override fun realpath(path: String): String? = try { Paths.get(path).toRealPath().toString() } catch (_: Exception) { null }
    override fun isSymlink(path: String): Boolean = try { Files.isSymbolicLink(Paths.get(path)) } catch (_: Exception) { false }
}

data class ResolvedFile(val fsPath: String, val displayPath: String, val rootPath: String)

/** A path from the server, resolved inside the project's folders or refused (the port of `resolveWorkspaceFile`). */
object WorkspaceFiles {
    private val GIT_INTERNALS = Regex("(^|[\\\\/])\\.git([\\\\/]|$)", RegexOption.IGNORE_CASE)

    private fun inside(root: Path, p: Path): Boolean {
        val rel = root.relativize(p).toString()
        return rel.isNotEmpty() && !rel.startsWith("..") && !Paths.get(rel).isAbsolute
    }

    private fun escapes(rel: String): Boolean = rel == "" || rel.startsWith("..") || Paths.get(rel).isAbsolute || GIT_INTERNALS.containsMatchIn(rel)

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
        if (rawPath.isEmpty() || rawPath.contains('\u0000') || GIT_INTERNALS.containsMatchIn(rawPath)) return null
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
        if (GIT_INTERNALS.containsMatchIn(candidate.toString()) || GIT_INTERNALS.containsMatchIn(lexicalRel)) return null
        val realRoot = Paths.get(fs.realpath(root.toString()) ?: root.toString())
        var walk = root
        for (segment in root.relativize(candidate)) {
            if (GIT_INTERNALS.containsMatchIn(segment.toString())) return null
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
