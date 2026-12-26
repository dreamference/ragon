package ai.dreamference.ragon.ide

/** The command of a `commandExecution` item, from its newest message; `text` is null when that could not be read or is no longer held. */
data class ItemCommand(val text: String?)

/**
 * What an approval request asks for, in words, so that the card shows every field of it.
 *
 * An allow-list: a field this plugin does not know, or whose value it cannot put into words, is still
 * shown (its name and value as text, cut with a mark when long) and is named in [unshown]. A request
 * with anything in [unshown] is not accepted here.
 *
 * [offered] is the request's own list of answers; null is a request without one, an older server's, which takes each.
 */
data class ApprovalScope(
    val lines: List<String> = emptyList(),
    val unshown: List<String> = emptyList(),
    val offered: Set<String>? = null,
) {
    /**
     * Why this answer may not be given, as a reason code; null when it may. The buttons, the diff toolbar and what
     * sends an answer all ask this. Refusing is always possible: servers take `decline` without listing it.
     */
    fun refusal(decision: String): String? = when {
        decision !in APPROVING -> null
        unshown.isNotEmpty() -> "unshown"
        offered != null && decision !in offered -> "notOffered"
        else -> null
    }

    companion object {
        /** The answers that allow something. */
        val APPROVING = setOf("accept", "acceptForSession")

        /** Fields that name the request or its answers and ask for nothing themselves. */
        val NAMING = setOf("threadId", "turnId", "itemId", "startedAtMs", "approvalId")

        /** The server's reading of `command`, and answers this card does not have: its buttons are Accept once and Decline. */
        val NOT_ASKED = setOf("commandActions", "proposedExecpolicyAmendment", "proposedNetworkPolicyAmendments")

        /** The answers the request takes; read into [offered]. */
        private const val OFFER = "availableDecisions"

        /** The fields each request's card puts into words. */
        val WORDED = mapOf(
            "item/commandExecution/requestApproval" to setOf(
                "kind", "environmentId", "reason", "networkApprovalContext", "command", "cwd", "additionalPermissions",
            ),
            "item/fileChange/requestApproval" to setOf("reason", "grantRoot"),
        )

        private const val MAX_RAW = 500
        private const val MAX_NAME = 80

        /** Characters that are not seen, or that reorder the text around them. */
        private val UNSEEN = Regex("[\\u0000-\\u001f\\u007f-\\u009f\\u061c\\u200b-\\u200f\\u2028-\\u202e\\u2060-\\u206f\\ufeff]")

        private fun escaped(c: Char) = when (c) {
            '\n' -> "\\n"
            '\t' -> "\\t"
            else -> "\\u{${c.code.toString(16)}}"
        }

        /** A value on one line, with every unseen character written out. */
        fun plainLine(value: String): String = UNSEEN.replace(value) { escaped(it.value[0]) }

        /** A text that keeps its own lines, with every other unseen character written out. */
        fun plainText(value: String): String = UNSEEN.replace(value) {
            val c = it.value[0]
            if (c == '\n' || c == '\t') it.value else escaped(c)
        }

        private fun cut(text: String, max: Int) =
            if (text.length <= max) text else text.take(max) + Messages.text("cardCut")

        /** `command`: the command of the item the request names, where the request itself has none. */
        fun of(method: String, params: Map<String, Any?>, command: ItemCommand? = null): ApprovalScope =
            Reader().read(method, params, command)
    }

    private class Reader {
        val lines = ArrayList<String>()
        val unshown = ArrayList<String>()

        fun raw(name: String, value: Any?) {
            val label = cut(plainLine(name), MAX_NAME)
            if (label in unshown) return
            unshown.add(label)
            lines.add(Messages.text("cardOtherField", "name" to label, "value" to cut(plainLine(Json.stringify(value)), MAX_RAW)))
        }

        private fun others(value: Map<String, Any?>, known: Set<String>, at: String) {
            for ((name, entry) in value) if (name !in known && entry != null) raw(at + name, entry)
        }

        /** A string field, or null; a value of another type is shown raw. */
        private fun string(params: Map<String, Any?>, name: String): String? {
            val value = params[name] ?: return null
            if (value is String) return value
            raw(name, value)
            return null
        }

        /** A folder; one that is only blanks would leave its line out of the card, so it is shown raw. */
        private fun folder(params: Map<String, Any?>, name: String) {
            string(params, name)?.takeIf { it.isBlank() }?.let { raw(name, it) }
        }

        /**
         * The plain answers of the request's list. A structured answer is a wider one and never stands in for
         * `accept`; a list that is none, or holds something that is no answer, is not read at all.
         */
        private fun offered(value: Any?): Set<String>? {
            if (value == null) return null
            if (value is List<*> && value.all { it is String || Json.isObject(it) }) return value.filterIsInstance<String>().toSet()
            raw(OFFER, value)
            return emptySet()
        }

        fun read(method: String, p: Map<String, Any?>, item: ItemCommand?): ApprovalScope {
            val worded = WORDED[method].orEmpty()
            others(p, worded + NAMING + NOT_ASKED + OFFER, "")
            val offered = offered(p[OFFER])
            string(p, "reason")
            if (method == "item/fileChange/requestApproval") {
                folder(p, "grantRoot")
            } else {
                val command = string(p, "command")
                folder(p, "cwd")
                when (val kind = p["kind"]) {
                    null, "command" -> Unit
                    "writeStdin" -> lines.add(Messages.text("cardStdin"))
                    else -> raw("kind", kind)
                }
                network(p["networkApprovalContext"])
                permissions(p["additionalPermissions"])
                // "local" is the machine the card's own session runs on.
                string(p, "environmentId")?.takeIf { it != "local" }
                    ?.let { lines.add(Messages.text("cardEnvironment", "environment" to plainLine(it))) }
                // The request names an item whose command is not known as it is now, or has neither a command nor a host.
                if (command.isNullOrBlank() && if (item != null) item.text == null else p["networkApprovalContext"] == null) {
                    unshown.add("command")
                }
            }
            return ApprovalScope(lines, unshown, offered)
        }

        /** The card's own first lines name the host and the protocol; here only what they cannot say. */
        private fun network(context: Any?) {
            if (context == null) return
            val map = Json.asObject(context) ?: return raw("networkApprovalContext", context)
            others(map, setOf("host", "protocol"), "networkApprovalContext.")
            val host = map["host"]
            if (host !is String || host.isBlank()) raw("networkApprovalContext.host", host)
            val protocol = map["protocol"]
            if (protocol !in setOf("http", "https", "socks5Tcp", "socks5Udp")) {
                raw("networkApprovalContext.protocol", protocol)
            }
        }

        private fun permissions(profile: Any?) {
            if (profile == null) return
            val at = "additionalPermissions"
            val map = Json.asObject(profile) ?: return raw(at, profile)
            others(map, setOf("network", "fileSystem"), "$at.")
            map["network"]?.let { value ->
                val network = Json.asObject(value) ?: return@let raw("$at.network", value)
                others(network, setOf("enabled"), "$at.network.")
                when (val enabled = network["enabled"]) {
                    null -> Unit
                    true -> lines.add(Messages.text("cardNetworkOn"))
                    false -> lines.add(Messages.text("cardNetworkOff"))
                    else -> raw("$at.network.enabled", enabled)
                }
            }
            map["fileSystem"]?.let { value ->
                val files = Json.asObject(value) ?: return@let raw("$at.fileSystem", value)
                fileSystem(files, "$at.fileSystem.")
            }
        }

        private fun fileSystem(files: Map<String, Any?>, at: String) {
            others(files, setOf("read", "write", "entries", "globScanMaxDepth"), at)
            // The same place can come in `entries` and in the older lists: it is said once.
            val places = linkedMapOf("read" to LinkedHashSet<String>(), "write" to LinkedHashSet(), "deny" to LinkedHashSet())
            for (access in listOf("read", "write")) {
                val list = files[access] ?: continue
                if (list is List<*> && list.all { it is String && it.isNotEmpty() }) {
                    list.forEach { places.getValue(access).add(plainLine(it as String)) }
                } else raw(at + access, list)
            }
            files["entries"]?.let { entries ->
                if (entries !is List<*>) return@let raw(at + "entries", entries)
                for (entry in entries) {
                    val map = Json.asObject(entry)
                    val access = places[map?.get("access")]
                    val name = place(map?.get("path"))
                    if (map != null && access != null && name != null &&
                        map.all { (key, v) -> key == "path" || key == "access" || v == null }
                    ) access.add(name) else raw(at + "entries", entries)
                }
            }
            for ((access, key) in listOf("read" to "cardMayRead", "write" to "cardMayWrite", "deny" to "cardMayNotOpen")) {
                val named = places.getValue(access)
                if (named.isNotEmpty()) lines.add(Messages.text(key, "places" to named.joinToString("\n")))
            }
            when (val depth = files["globScanMaxDepth"]) {
                null -> Unit
                is Number -> lines.add(Messages.text("cardGlobDepth", "depth" to Json.stringify(depth)))
                else -> raw(at + "globScanMaxDepth", depth)
            }
        }

        /** A place a file permission names, in words; null for one that cannot be. */
        private fun place(value: Any?): String? {
            val path = Json.asObject(value) ?: return null
            fun only(vararg keys: String) = path.all { (key, v) -> key in keys || v == null }
            fun named(name: String) = (path[name] as? String)?.takeIf { it.isNotEmpty() }
            return when (path["type"]) {
                "path" -> named("path")?.takeIf { only("type", "path") }?.let(::plainLine)
                "glob_pattern" -> named("pattern")?.takeIf { only("type", "pattern") }
                    ?.let { Messages.text("cardPattern", "pattern" to plainLine(it)) }
                "special" -> Json.asObject(path["value"])?.takeIf { only("type", "value") }?.let(::special)
                else -> null
            }
        }

        private fun special(value: Map<String, Any?>): String? {
            if (value.any { (key, v) -> key != "kind" && key != "subpath" && v != null }) return null
            val name = when (value["kind"]) {
                "root" -> Messages.text("placeRoot")
                "minimal" -> Messages.text("placeMinimal")
                "project_roots" -> Messages.text("placeProjects")
                "tmpdir" -> Messages.text("placeTmpdir")
                "slash_tmp" -> "/tmp"
                else -> return null
            }
            val subpath = value["subpath"] ?: return name
            return if (value["kind"] == "project_roots" && subpath is String) "$name, ${plainLine(subpath)}" else null
        }
    }
}
