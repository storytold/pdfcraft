package ai.storyteller.pdfcraft.feature.docx

/**
 * Pure Kotlin policy mirror for native offline DOCX editing (PC-013).
 *
 * Mirrors `src/docx/docxModel.ts` and `src/docx/docxCodec.ts` for future
 * Compose + UniFFI `crates/office` integration without claiming runtime parity here.
 */
enum class DocxWarningSeverity { INFO, WARNING, ERROR }

data class DocxCompatibilityWarning(
    val code: String,
    val severity: DocxWarningSeverity,
    val feature: String,
    val message: String,
)

data class DocxAutosaveMeta(
    val docId: String,
    val savedAtEpochMs: Long,
    val sourceModifiedAtEpochMs: Long,
    val wordCount: Int,
)

object DocxEditorPolicy {
    const val MAX_HISTORY_STEPS = 50
    const val MAX_VERSIONS_PER_DOC = 12
    const val MAX_ENTRY_BYTES = 24L * 1024 * 1024
    const val MAX_TOTAL_BYTES = 96L * 1024 * 1024
    const val MAX_COMPRESSION_RATIO = 120.0

    fun isSafeEntryPath(name: String): Boolean {
        if (name.isBlank() || name.contains('\u0000') || name.contains('\\') || name.startsWith("/")) {
            return false
        }
        if (Regex("^[a-zA-Z]:").containsMatchIn(name)) return false
        return name.split('/').none { it == ".." }
    }

    fun isMacroPart(name: String): Boolean {
        val lower = name.lowercase()
        return lower.endsWith("vbaproject.bin") ||
            lower.endsWith("vbadata.xml") ||
            lower.contains("/macros/") ||
            (lower.endsWith(".bin") && lower.contains("vba"))
    }

    fun shouldOfferAutosaveRecovery(meta: DocxAutosaveMeta?): Boolean {
        if (meta == null) return false
        return meta.savedAtEpochMs > meta.sourceModifiedAtEpochMs
    }

    fun canOverwriteSource(isOverwriteSelected: Boolean, userConfirmedOverwrite: Boolean): Boolean {
        return !isOverwriteSelected || userConfirmedOverwrite
    }

    fun safeCopyFileName(originalName: String): String {
        val trimmed = originalName.trim().ifEmpty { "Document.docx" }
        return if (trimmed.lowercase().endsWith(".docx")) {
            trimmed.dropLast(5) + " (edited).docx"
        } else {
            "$trimmed (edited).docx"
        }
    }

    fun requiresExternalFallback(warnings: List<DocxCompatibilityWarning>): Boolean {
        val criticalCodes = setOf(
            "TRACK_CHANGES",
            "OMML_MATH",
            "DRAWING_SHAPES",
            "CHARTS",
            "EMBEDDED_OLE",
            "ENCRYPTED_OOXML",
        )
        return warnings.any { it.code in criticalCodes }
    }
}
