package com.pdfcraft.feature.convert

/**
 * Pure Kotlin policy mirror for PC-017 Universal Offline Document Conversion.
 *
 * NOTE: JDK / Gradle are unavailable in this container; this module and its
 * companion JUnit test must be compiled and verified on an Android CI host.
 */
object ConversionPipelinePolicy {
    val SUPPORTED_INPUT_FORMATS = setOf(
        "docx", "xlsx", "pptx", "rtf", "odt", "ods", "odp", "epub",
        "txt", "csv", "tsv", "markdown", "html", "xml", "json", "jpg", "png", "webp", "pdf"
    )

    const val NEVER_PERFECT_DISCLAIMER =
        "Offline conversion preserves supported content and structure but does not guarantee " +
            "pixel-identical layout across Microsoft Office, LibreOffice, or Adobe Acrobat."

    fun allowedTargets(sourceFormat: String): List<String> = when (sourceFormat.lowercase()) {
        "docx", "pptx", "rtf", "odt", "odp", "epub", "txt", "markdown", "xml" -> listOf("pdf", "txt", "original")
        "xlsx", "ods", "csv", "tsv", "json", "html" -> listOf("pdf", "csv", "txt", "original")
        "jpg" -> listOf("pdf", "png", "webp", "original")
        "png" -> listOf("pdf", "jpg", "webp", "original")
        "webp" -> listOf("pdf", "png", "jpg", "original")
        "pdf" -> listOf("pdf", "png", "jpg", "webp", "txt", "original")
        else -> listOf("original")
    }

    fun parsePageRange(raw: String?, totalUnits: Int): Result<List<Int>> {
        val safeTotal = totalUnits.coerceAtLeast(0)
        if (raw.isNullOrBlank()) return Result.success((0 until safeTotal).toList())
        if (safeTotal == 0) {
            return Result.failure(IllegalArgumentException("Document has no pages or units."))
        }
        val out = LinkedHashSet<Int>()
        for (token in raw.split(',').map { it.trim() }.filter { it.isNotEmpty() }) {
            val parts = token.split('-').map { it.trim() }
            if (parts.size !in 1..2 || parts.any { p -> p.isEmpty() || p.any { !it.isDigit() } }) {
                return Result.failure(IllegalArgumentException("Invalid page range token: $token"))
            }
            val start = parts[0].toIntOrNull() ?: return Result.failure(IllegalArgumentException("Invalid page: $token"))
            val end = if (parts.size == 2) parts[1].toIntOrNull() ?: start else start
            if (start < 1 || end < start || end > safeTotal) {
                return Result.failure(IllegalArgumentException("Range out of bounds: $token (1..$safeTotal)"))
            }
            for (p in start..end) out.add(p - 1)
        }
        return Result.success(out.toList())
    }

    fun sanitizeQuality(quality: Double): Double = quality.coerceIn(0.1, 1.0)
    fun sanitizeMarginsPt(marginsPt: Int): Int = marginsPt.coerceIn(0, 144)
}
