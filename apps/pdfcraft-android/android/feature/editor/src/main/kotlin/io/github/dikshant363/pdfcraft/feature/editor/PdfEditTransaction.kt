package io.github.dikshant363.pdfcraft.feature.editor

/**
 * PC-009 Transactional PDF Editing Policy & Recovery Model (Android Kotlin drop-in).
 *
 * Enforces the safety invariants required by PC-009 alongside the existing Rust engine:
 * 1. Never silently overwrite the source document (`overwriteConfirmed == true` required).
 * 2. Every save writes to a temporary artifact first, validates header + reopened page count,
 *    and commits atomically only on success.
 * 3. Honest disclosure: overlay text-patch and new text insertion are supported universally;
 *    arbitrary font-subset glyph rewriting is only enabled where the Rust engine supports it.
 *
 * NOTE: Not compilable in the Node/Bun web container (no JDK/Gradle/Android SDK installed).
 */
enum class EditSaveMode {
    SAVE_COPY,
    OVERWRITE_SOURCE,
}

data class EditSaveRequest(
    val mode: EditSaveMode,
    val sourceDisplayName: String,
    val copyDisplayName: String? = null,
    val overwriteConfirmed: Boolean = false,
)

data class EditValidationResult(
    val ok: Boolean,
    val headerValid: Boolean,
    val reopenedPageCount: Int,
    val byteLength: Long,
    val errors: List<String> = emptyList(),
)

data class EditRecoverySnapshot(
    val documentId: String,
    val sourceVersion: Int,
    val savedAtEpochMs: Long,
    val operationSummary: String,
    val serializedPlan: String,
)

data class ParsedPageRange(
    val label: String,
    val pageIndices: List<Int>,
)

object PdfEditTransactionPolicy {
    const val MAX_RANGE_PARTS = 50
    const val RECOVERY_MAX_AGE_MS = 7L * 24L * 60L * 60L * 1000L

    const val TEXT_EDITING_DISCLOSURE: String =
        "PdfCraft supports adding text, placing overlay replacement patches, and editing PDF metadata. " +
            "Universal in-place rewriting of embedded subset fonts, vector outlines, or scanned text is not guaranteed."

    fun defaultCopyName(sourceName: String, suffix: String = "edited"): String {
        val clean = sourceName.trim().ifEmpty { "document.pdf" }
        val stem = if (clean.lowercase().endsWith(".pdf")) clean.dropLast(4) else clean
        return "$stem ($suffix).pdf"
    }

    /**
     * Blocks silent overwrites unconditionally.
     */
    fun resolveSaveTarget(request: EditSaveRequest): String {
        return when (request.mode) {
            EditSaveMode.OVERWRITE_SOURCE -> {
                if (!request.overwriteConfirmed) {
                    throw IllegalStateException(
                        "Overwrite blocked: explicit user confirmation is required before replacing the source PDF."
                    )
                }
                request.sourceDisplayName
            }
            EditSaveMode.SAVE_COPY -> {
                val desired = request.copyDisplayName?.trim().orEmpty()
                if (desired.isEmpty()) {
                    defaultCopyName(request.sourceDisplayName)
                } else if (desired.lowercase().endsWith(".pdf")) {
                    desired
                } else {
                    "$desired.pdf"
                }
            }
        }
    }

    fun parsePageRanges(spec: String, pageCount: Int): Result<List<ParsedPageRange>> {
        if (pageCount <= 0) {
            return Result.failure(IllegalArgumentException("Document contains no pages."))
        }
        val parts = spec.split(',').map { it.trim() }.filter { it.isNotEmpty() }
        if (parts.isEmpty()) {
            return Result.failure(IllegalArgumentException("Enter at least one page or range (e.g. 1-2, 4)."))
        }
        if (parts.size > MAX_RANGE_PARTS) {
            return Result.failure(IllegalArgumentException("Maximum $MAX_RANGE_PARTS ranges per split."))
        }
        val regex = Regex("""^(\d+)(?:\s*-\s*(\d+))?$""")
        val out = mutableListOf<ParsedPageRange>()
        for (part in parts) {
            val match = regex.matchEntire(part)
                ?: return Result.failure(IllegalArgumentException("Invalid range \"$part\"."))
            val start = match.groupValues[1].toIntOrNull()
                ?: return Result.failure(IllegalArgumentException("Invalid start page in \"$part\"."))
            val end = if (match.groupValues[2].isNotEmpty()) {
                match.groupValues[2].toIntOrNull()
                    ?: return Result.failure(IllegalArgumentException("Invalid end page in \"$part\"."))
            } else {
                start
            }
            if (start < 1 || end < 1 || start > pageCount || end > pageCount) {
                return Result.failure(IllegalArgumentException("Range \"$part\" exceeds $pageCount pages."))
            }
            if (end < start) {
                return Result.failure(IllegalArgumentException("Range \"$part\" starts after it ends."))
            }
            val label = if (start == end) "p$start" else "p$start-$end"
            out.add(ParsedPageRange(label = label, pageIndices = (start..end).map { it - 1 }))
        }
        return Result.success(out)
    }

    fun validateOutput(
        bytes: ByteArray,
        expectedPageCount: Int,
        reopenPageCountProvider: (ByteArray) -> Int,
    ): EditValidationResult {
        val errors = mutableListOf<String>()
        if (bytes.isEmpty()) {
            return EditValidationResult(false, headerValid = false, reopenedPageCount = 0, byteLength = 0L, errors = listOf("Saved PDF is empty."))
        }
        val scanLen = minOf(bytes.size, 1024)
        val headerValid = bytes.copyOfRange(0, scanLen).decodeToString(throwOnInvalidSequence = false).contains("%PDF-")
        if (!headerValid) {
            errors.add("Saved PDF is missing a valid %PDF- header within the first 1024 bytes.")
        }
        val reopenedCount = try {
            reopenPageCountProvider(bytes)
        } catch (err: Throwable) {
            errors.add("Reopen validation failed: ${err.message ?: err::class.simpleName}")
            0
        }
        if (reopenedCount <= 0) {
            errors.add("Saved PDF contains zero readable pages.")
        } else if (reopenedCount != expectedPageCount) {
            errors.add("Page count mismatch: expected $expectedPageCount, reopened $reopenedCount.")
        }
        return EditValidationResult(
            ok = errors.isEmpty(),
            headerValid = headerValid,
            reopenedPageCount = reopenedCount,
            byteLength = bytes.size.toLong(),
            errors = errors,
        )
    }

    fun isRecoveryFresh(snapshot: EditRecoverySnapshot, nowEpochMs: Long): Boolean {
        val age = nowEpochMs - snapshot.savedAtEpochMs
        return age in 0..RECOVERY_MAX_AGE_MS && snapshot.serializedPlan.isNotBlank()
    }
}
