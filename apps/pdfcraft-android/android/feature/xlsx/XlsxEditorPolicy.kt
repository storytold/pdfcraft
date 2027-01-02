package ai.storyteller.pdfcraft.feature.xlsx

/**
 * Pure Kotlin policy mirror for native offline XLSX spreadsheet editing (PC-014).
 *
 * Mirrors `src/xlsx/xlsxModel.ts`, `src/xlsx/formulaEngine.ts`, and
 * `src/xlsx/xlsxCodec.ts` for future Compose + UniFFI `crates/office`
 * integration without claiming runtime parity here.
 */
enum class XlsxWarningSeverity { INFO, WARNING, ERROR }

data class XlsxCompatibilityWarning(
    val code: String,
    val severity: XlsxWarningSeverity,
    val feature: String,
    val message: String,
)

data class XlsxAutosaveMeta(
    val docId: String,
    val savedAtEpochMs: Long,
    val sourceModifiedAtEpochMs: Long,
    val cellCount: Int,
)

object XlsxEditorPolicy {
    const val MAX_HISTORY_STEPS = 25
    const val MAX_VERSIONS_PER_DOC = 8
    const val MAX_RECOVERY_CELLS = 15_000
    const val MAX_ENTRY_BYTES = 24L * 1024 * 1024
    const val MAX_TOTAL_BYTES = 96L * 1024 * 1024
    const val MAX_COMPRESSION_RATIO = 120.0

    val SUPPORTED_FUNCTIONS: Set<String> = setOf(
        "SUM", "AVERAGE", "AVG", "MIN", "MAX", "COUNT", "COUNTA", "COUNTIF", "SUMIF",
        "IF", "AND", "OR", "NOT", "IFERROR", "ISBLANK", "ISNUMBER", "ISTEXT",
        "ABS", "ROUND", "ROUNDUP", "ROUNDDOWN", "INT", "MOD", "SQRT", "POWER", "FLOOR", "CEIL",
        "LEN", "LOWER", "UPPER", "TRIM", "LEFT", "RIGHT", "MID", "CONCAT", "CONCATENATE",
        "TRUE", "FALSE", "PI", "VLOOKUP", "INDEX", "MATCH",
    )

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

    fun isFunctionSupported(name: String): Boolean = SUPPORTED_FUNCTIONS.contains(name.uppercase())

    fun shouldOfferAutosaveRecovery(meta: XlsxAutosaveMeta?): Boolean {
        if (meta == null) return false
        return meta.savedAtEpochMs > meta.sourceModifiedAtEpochMs && meta.cellCount <= MAX_RECOVERY_CELLS
    }

    fun canOverwriteSource(isOverwriteSelected: Boolean, userConfirmedOverwrite: Boolean): Boolean {
        return !isOverwriteSelected || userConfirmedOverwrite
    }

    fun safeCopyFileName(originalName: String): String {
        val trimmed = originalName.trim().ifEmpty { "Workbook.xlsx" }
        return if (trimmed.lowercase().endsWith(".xlsx")) {
            trimmed.dropLast(5) + " (edited).xlsx"
        } else {
            "$trimmed (edited).xlsx"
        }
    }

    fun requiresExternalFallback(warnings: List<XlsxCompatibilityWarning>): Boolean {
        val criticalCodes = setOf(
            "PIVOT_TABLE",
            "SLICER",
            "ENCRYPTED_OOXML",
            "EMBEDDED_OLE",
            "ARRAY_FORMULA",
            "EXTERNAL_LINK",
        )
        return warnings.any { it.code in criticalCodes }
    }
}
