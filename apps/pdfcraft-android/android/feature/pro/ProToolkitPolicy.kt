package io.github.dikshant363.pdfcraft.feature.pro

/**
 * Pure Kotlin policy mirror for PC-026 Professional PdfCraft Tools (Android 12+ / API 31+).
 * Enforces safe filenames on batch rename, explicit confirmation on destructive operations,
 * honest PDF/A-2b compliance reporting, and irreversible redaction verification gates.
 */
object ProToolkitPolicy {
    private val RESERVED_WIN_NAMES = setOf(
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"
    )

    enum class PdfAStatus { COMPLIANT_STRUCTURE, PARTIAL_UNVERIFIED, NON_COMPLIANT }
    enum class RedactionMode { CONTENT_SCRUB, RASTERIZE_PAGES }

    fun isSafeFileName(fileName: String): Boolean {
        val trimmed = fileName.trim()
        if (trimmed.isEmpty() || trimmed.length > 180) return false
        if (trimmed.any { it.code < 0x20 || it.code == 0x7f }) return false
        if (trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..")) return false
        if (trimmed.any { it in ":\"*?<>|" }) return false
        val dot = trimmed.lastIndexOf('.')
        val stem = if (dot > 0) trimmed.substring(0, dot) else trimmed
        return stem.trim().uppercase() !in RESERVED_WIN_NAMES
    }

    fun canExecuteDestructiveTool(confirmedDestructive: Boolean): Boolean = confirmedDestructive

    fun canExecuteRedaction(
        mode: RedactionMode,
        hasTermsOrPatterns: Boolean,
        hasRasterizedPages: Boolean,
        confirmedIrreversible: Boolean
    ): Boolean {
        if (!confirmedIrreversible) return false
        return when (mode) {
            RedactionMode.CONTENT_SCRUB -> hasTermsOrPatterns
            RedactionMode.RASTERIZE_PAGES -> hasRasterizedPages
        }
    }

    fun evaluatePdfAStatus(
        encrypted: Boolean,
        hasJavaScriptOrLaunch: Boolean,
        hasPdfAIdXmp: Boolean,
        allFontsEmbedded: Boolean,
        hasOutputIntent: Boolean
    ): PdfAStatus {
        if (encrypted || hasJavaScriptOrLaunch || !hasPdfAIdXmp || !allFontsEmbedded) {
            return PdfAStatus.NON_COMPLIANT
        }
        return if (hasOutputIntent) PdfAStatus.PARTIAL_UNVERIFIED else PdfAStatus.NON_COMPLIANT
    }

    fun computeAccessibilityScore(
        isTagged: Boolean,
        hasLang: Boolean,
        hasTitle: Boolean,
        hasDisplayDocTitle: Boolean,
        scannedPageCount: Int,
        missingAnnotLabels: Int
    ): Int {
        var earned = 0
        val possible = 90
        if (isTagged) earned += 30
        if (hasLang) earned += 20
        earned += if (hasTitle && hasDisplayDocTitle) 15 else if (hasTitle) 8 else 0
        if (scannedPageCount == 0) earned += 20
        if (missingAnnotLabels == 0) earned += 5
        return ((earned.toDouble() / possible) * 100.0).toInt().coerceIn(0, 100)
    }
}
