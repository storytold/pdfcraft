package com.pdfcraft.feature.ocr

/**
 * PC-020: Pure Kotlin policy mirror for fully offline OCR on Android.
 *
 * Enforces:
 * - Zero silent model downloads (packs must be bundled or explicitly imported).
 * - Honest availability gating for English (`eng`), Hindi (`hin`), Gujarati (`guj`).
 * - Low-memory sequential processing budgets.
 * - Page-range validation and confidence thresholds.
 */
enum class OcrLanguageAvailability {
    BUNDLED_READY,
    IMPORTED_VERIFIED,
    PACK_REQUIRED,
}

data class OcrLanguagePack(
    val code: String,
    val name: String,
    val script: String,
    val expectedAsset: String,
    val availability: OcrLanguageAvailability,
)

data class OcrMemoryBudget(
    val maxDimensionPx: Int,
    val peakBufferMb: Int,
    val releaseAfterEachPage: Boolean = true,
)

object OfflineOcrPolicy {
    const val UNCERTAIN_CONFIDENCE_THRESHOLD = 68
    const val MAX_TRAINEDDATA_BYTES = 64L * 1024L * 1024L
    const val ALLOW_SILENT_DOWNLOADS = false

    /**
     * Target Android priority catalog once native `tessdata_fast` assets are packaged.
     * In the current repository state, no `.traineddata` binaries are committed yet;
     * `eng` becomes `BUNDLED_READY` only in builds that bundle verified `eng.traineddata`.
     */
    val priorityLanguages: List<OcrLanguagePack> = listOf(
        OcrLanguagePack("eng", "English", "Latin", "eng.traineddata", OcrLanguageAvailability.BUNDLED_READY),
        OcrLanguagePack("hin", "Hindi", "Devanagari", "hin.traineddata", OcrLanguageAvailability.PACK_REQUIRED),
        OcrLanguagePack("guj", "Gujarati", "Gujarati", "guj.traineddata", OcrLanguageAvailability.PACK_REQUIRED),
    )

    fun canRecognize(pack: OcrLanguagePack?): Boolean =
        pack != null && pack.availability != OcrLanguageAvailability.PACK_REQUIRED

    fun computeMemoryBudget(ramGb: Int): OcrMemoryBudget = when {
        ramGb <= 2 -> OcrMemoryBudget(maxDimensionPx = 1400, peakBufferMb = 18)
        ramGb >= 8 -> OcrMemoryBudget(maxDimensionPx = 2200, peakBufferMb = 42)
        else -> OcrMemoryBudget(maxDimensionPx = 1800, peakBufferMb = 28)
    }

    fun isValidTraineddataSize(bytesLength: Long): Boolean =
        bytesLength in 32L..MAX_TRAINEDDATA_BYTES

    fun isUncertainWord(confidence: Int): Boolean = confidence < UNCERTAIN_CONFIDENCE_THRESHOLD

    fun parsePageRange(spec: String, totalPages: Int): List<Int> {
        require(totalPages >= 1) { "Document has no pages." }
        val trimmed = spec.trim()
        if (trimmed.isEmpty() || trimmed.equals("all", ignoreCase = true)) {
            return (1..totalPages).toList()
        }
        val out = sortedSetOf<Int>()
        for (rawPart in trimmed.split(",")) {
            val part = rawPart.trim()
            if (part.isEmpty()) continue
            val range = Regex("^(\\d+)\\s*-\\s*(\\d+)$").matchEntire(part)
            if (range != null) {
                val start = range.groupValues[1].toIntOrNull()
                    ?: throw IllegalArgumentException("Invalid page range start: $part")
                val end = range.groupValues[2].toIntOrNull()
                    ?: throw IllegalArgumentException("Invalid page range end: $part")
                require(start in 1..totalPages && end in start..totalPages) {
                    "Invalid page range: $part"
                }
                for (p in start..end) out.add(p)
            } else {
                val single = part.toIntOrNull()
                    ?: throw IllegalArgumentException("Invalid page token: $part")
                require(single in 1..totalPages) { "Page $single out of bounds." }
                out.add(single)
            }
        }
        require(out.isNotEmpty()) { "Select at least one page." }
        return out.toList()
    }
}
