package io.github.dikshant363.pdfcraft.feature.forms

/**
 * Pure Kotlin parity policy mirroring `src/forms/safeScriptSandbox.ts` and
 * `src/forms/acroFormModel.ts` for PC-010 (Annotations, AcroForms & Script Isolation).
 *
 * NOTE: This container does not include a JDK/Gradle/Android SDK toolchain, so Kotlin
 * compilation and JUnit execution are marked NOT RUNNABLE in this environment.
 */
object FormSandboxPolicy {

    const val MAX_SOURCE_LENGTH = 2_048
    const val MAX_STEPS = 500
    const val MAX_DEPTH = 20
    const val MAX_ATTACHMENT_BYTES = 5 * 1024 * 1024
    const val MAX_AUDIO_BYTES = 8 * 1024 * 1024

    val BLOCKED_IDENTIFIERS: Set<String> = setOf(
        "eval",
        "function",
        "constructor",
        "__proto__",
        "prototype",
        "window",
        "document",
        "globalthis",
        "fetch",
        "xmlhttprequest",
        "websocket",
        "localstorage",
        "sessionstorage",
        "cookie",
        "import",
        "require",
        "process",
        "runtime",
        "class",
        "system",
        "file",
        "intent",
        "app",
        "util",
        "this",
        "new",
        "for",
        "while",
        "do",
        "throw",
    )

    val UNSUPPORTED_FEATURES: List<String> = listOf(
        "Dynamic/static XFA forms are flagged read-only; standard AcroForm fields only.",
        "Arbitrary Acrobat JavaScript DOM APIs, network, storage, and host calls are blocked.",
        "3D, RichMedia, and Flash/SWF annotations are not rendered or executed.",
        "Cryptographic PKCS#7/PAdES signing of signature fields is not yet implemented.",
    )

    data class PolicyCheckResult(
        val allowed: Boolean,
        val blockedReason: String? = null,
        val detail: String? = null,
    )

    fun inspectScript(source: String): PolicyCheckResult {
        val trimmed = source.trim()
        if (trimmed.isEmpty()) return PolicyCheckResult(allowed = true)
        if (trimmed.length > MAX_SOURCE_LENGTH) {
            return PolicyCheckResult(
                allowed = false,
                blockedReason = "SCRIPT_TOO_LONG",
                detail = "Script exceeds $MAX_SOURCE_LENGTH characters.",
            )
        }
        val forbiddenChars = listOf(';', '{', '}', '[', ']', '`', '\\')
        val badChar = forbiddenChars.firstOrNull { trimmed.contains(it) }
        if (badChar != null) {
            return PolicyCheckResult(
                allowed = false,
                blockedReason = "BLOCKED_SYNTAX",
                detail = "Blocked syntax character '$badChar' in form script.",
            )
        }
        val identRegex = Regex("[a-zA-Z_$][a-zA-Z0-9_$]*")
        for (match in identRegex.findAll(trimmed)) {
            val ident = match.value.lowercase()
            if (ident in BLOCKED_IDENTIFIERS) {
                return PolicyCheckResult(
                    allowed = false,
                    blockedReason = "BLOCKED_IDENTIFIER",
                    detail = "Blocked identifier '${match.value}' is not permitted in the sandbox.",
                )
            }
        }
        return PolicyCheckResult(allowed = true)
    }

    fun sanitizeAttachmentName(name: String): String {
        val withoutTraversal = name
            .replace(Regex("^(?:[./\\\\]*\\.\\.[/\\\\]+)+"), "")
            .replace(Regex("^[./\\\\]+"), "")
        val cleaned = withoutTraversal
            .replace(Regex("[/\\\\:*?\"<>|\\u0000-\\u001F]"), "_")
            .trim()
        return cleaned.ifEmpty { "attachment.bin" }.take(120)
    }

    fun validateAttachmentSize(sizeBytes: Long): PolicyCheckResult {
        if (sizeBytes <= 0L) {
            return PolicyCheckResult(allowed = false, blockedReason = "EMPTY_FILE", detail = "Attachment is empty.")
        }
        if (sizeBytes > MAX_ATTACHMENT_BYTES) {
            return PolicyCheckResult(
                allowed = false,
                blockedReason = "FILE_TOO_LARGE",
                detail = "Attachment exceeds 5 MiB limit.",
            )
        }
        return PolicyCheckResult(allowed = true)
    }

    fun detectCycles(dependencies: Map<String, List<String>>): List<String> {
        val visiting = mutableSetOf<String>()
        val visited = mutableSetOf<String>()
        val cycles = mutableListOf<String>()

        fun dfs(node: String) {
            if (node in visited) return
            if (node in visiting) {
                if (node !in cycles) cycles += node
                return
            }
            visiting += node
            dependencies[node].orEmpty().forEach { dep ->
                if (dep in dependencies) dfs(dep)
            }
            visiting -= node
            visited += node
        }

        dependencies.keys.forEach(::dfs)
        return cycles
    }
}
