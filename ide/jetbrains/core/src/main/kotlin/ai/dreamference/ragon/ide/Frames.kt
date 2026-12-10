package ai.dreamference.ragon.ide

/**
 * What `ragon ide-bridge --stdio` adds to the app-server's own messages (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §7).
 * The bridge runs the Rust policy (`ragon-rs/web`) between this plug-in and the app-server, so the plug-in carries no
 * policy code: a refusal comes back as a line with this key (and the `id` of the request it refused, if it had one).
 */
const val FAILED = "__ragonFailed"

/** A line of the bridge's own that is not a protocol message: the app-server wrote something else. */
const val DIAGNOSTIC = "__ragonDiagnostic"

/** An account message to the bridge, held to the policy's `desktopAccount`; the answer carries the same key. */
const val ACCOUNT = "ragonAccount"

fun refusal(message: String): Map<String, Any?> = linkedMapOf(FAILED to message)

fun isRefusal(answer: Any?): Boolean = Json.asObject(answer)?.get(FAILED) is String
