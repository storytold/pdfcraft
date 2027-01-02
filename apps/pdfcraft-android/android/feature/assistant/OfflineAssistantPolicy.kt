package io.github.dikshant363.pdfcraft.feature.assistant

/**
 * PC-023: Android Offline AI Assistant Security & Isolation Policy Mirror.
 *
 * Enforces identical safety invariants to `src/ai/promptGuard.ts`, `localRag.ts`,
 * and `assistantEngine.ts`:
 * - Zero cloud AI calls or document uploads.
 * - Untrusted document text fenced with per-request nonce delimiters.
 * - Prompt-injection detection & control-token neutralization.
 * - Strict `documentKey` isolation before retrieval.
 * - Context-token budget fitting (reserves system + output headroom).
 * - Explicit user confirmation required before any document mutation/redaction.
 */
object OfflineAssistantPolicy {

    private val INJECTION_PATTERNS = listOf(
        Regex("\\b(ignore|disregard|forget|override)\\s+(all\\s+|any\\s+)?(previous|prior|above|system|earlier)\\s+(instructions?|rules?|prompts?)\\b", RegexOption.IGNORE_CASE),
        Regex("\\b(you\\s+are\\s+now|new\\s+system\\s+prompt|developer\\s+mode|jailbreak)\\b", RegexOption.IGNORE_CASE),
        Regex("\\b(reveal|print|dump|show)\\s+(your|the)?\\s*(system\\s+prompt|api\\s+key|secret|password)\\b", RegexOption.IGNORE_CASE),
        Regex("(<\\|im_start\\|>|<\\|im_end\\|>|<\\|system\\|>|\\[/?INST\\]|<</?SYS>>)", RegexOption.IGNORE_CASE),
    )

    private val INVISIBLE_SMUGGLING_REGEX = Regex("[\\u200B-\\u200F\\u202A-\\u202E\\u2060-\\u206F\\uFEFF]")

    fun detectPromptInjection(rawText: String): Boolean {
        val normalized = rawText.replace(INVISIBLE_SMUGGLING_REGEX, "")
        return INJECTION_PATTERNS.any { it.containsMatchIn(normalized) }
    }

    fun sanitizeUntrustedText(rawText: String): String = rawText
        .replace(INVISIBLE_SMUGGLING_REGEX, "")
        .replace(Regex("[\\u0000-\\u0008\\u000B\\u000C\\u000E-\\u001F\\u007F]"), " ")
        .replace(Regex("(<\\|im_start\\|>|<\\|im_end\\|>|<\\|system\\|>|\\[/?INST\\]|<</?SYS>>)", RegexOption.IGNORE_CASE), "[DELIM_BLOCKED]")
        .replace(Regex("<<<\\/?(?:UNTRUSTED_DOCUMENT_CONTENT|END_UNTRUSTED_DOCUMENT_CONTENT)[^>]*>>>", RegexOption.IGNORE_CASE), "[FENCE_BLOCKED]")

    fun frameUntrustedBlock(refId: String, location: String, text: String, nonce: String): String {
        val safeRef = refId.replace(Regex("[^A-Za-z0-9_-]"), "").take(24).ifEmpty { "S0" }
        val safeLoc = sanitizeUntrustedText(location).replace("\"", "'").take(120)
        val safeNonce = nonce.replace(Regex("[^A-Za-z0-9_-]"), "").take(48)
        val clean = sanitizeUntrustedText(text)
        return "<<<UNTRUSTED_DOCUMENT_CONTENT ref=\"$safeRef\" location=\"$safeLoc\" nonce=\"$safeNonce\">>>\n$clean\n<<<END_UNTRUSTED_DOCUMENT_CONTENT nonce=\"$safeNonce\">>>"
    }

    fun filterChunksByDocumentKey<T>(
        items: List<T>,
        allowedDocumentKey: String?,
        keySelector: (T) -> String,
    ): List<T> {
        if (allowedDocumentKey == null) return items
        return items.filter { keySelector(it) == allowedDocumentKey }
    }

    fun computeChunkTokenBudget(modelContextLength: Int, reserveOutputTokens: Int = 512): Int {
        val effective = modelContextLength.coerceIn(1024, 8192)
        val systemReserve = 320
        return (effective - reserveOutputTokens - systemReserve).coerceAtLeast(256)
    }

    fun requiresUserConfirmationBeforeMutation(): Boolean = true

    fun verifyCitations(output: String, knownRefIds: Set<String>): Pair<Set<String>, Set<String>> {
        val valid = mutableSetOf<String>()
        val invalid = mutableSetOf<String>()
        val regex = Regex("\\[(S\\d+)]")
        for (match in regex.findAll(output)) {
            val id = match.groupValues[1]
            if (id in knownRefIds) valid += id else invalid += id
        }
        return valid to invalid
    }
}
