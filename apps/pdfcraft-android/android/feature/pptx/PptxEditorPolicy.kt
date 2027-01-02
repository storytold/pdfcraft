package com.pdfcraft.feature.pptx

/**
 * Pure Kotlin policy mirror for native PPTX presentation editing (PC-015).
 *
 * NOTE: This container has no JDK/Gradle/Android SDK installed, so this module
 * is maintained as a pure-logic contract mirror (`NOT RUNNABLE` here) ready for
 * CI / Android Studio verification.
 */
object PptxEditorPolicy {
    const val MAX_ENTRIES: Int = 600
    const val MAX_ENTRY_BYTES: Long = 24L * 1024L * 1024L
    const val MAX_TOTAL_BYTES: Long = 96L * 1024L * 1024L
    const val MAX_COMPRESSION_RATIO: Double = 120.0

    val SUPPORTED_LAYOUTS = setOf("title", "titleContent", "sectionHeader", "twoColumn", "blank")
    val SUPPORTED_SHAPES = setOf("rect", "roundRect", "ellipse", "triangle", "diamond", "rightArrow", "line", "chevron")
    val SUPPORTED_TRANSITIONS = setOf("none", "fade", "push", "wipe", "cut")

    fun isSafeArchivePath(path: String): Boolean {
        if (path.isBlank() || path.contains('\u0000') || path.contains('\\') || path.startsWith('/')) {
            return false
        }
        if (Regex("^[a-zA-Z]:").containsMatchIn(path)) return false
        return path.split('/').none { it == ".." }
    }

    fun isMacroPart(path: String): Boolean {
        val lower = path.lowercase()
        return lower.endsWith("vbaproject.bin") ||
            lower.endsWith("vbadata.xml") ||
            lower.contains("/macros/") ||
            (lower.endsWith(".bin") && lower.contains("vba"))
    }

    fun containsForbiddenXmlDeclaration(xml: String): Boolean {
        return Regex("<!\\s*(DOCTYPE|ENTITY)\\b", RegexOption.IGNORE_CASE).containsMatchIn(xml)
    }

    fun canOverwriteOriginal(userExplicitlyConfirmed: Boolean, validationPassed: Boolean): Boolean {
        return userExplicitlyConfirmed && validationPassed
    }

    fun shouldStripMacroOnSave(entryName: String): Boolean = isMacroPart(entryName)

    fun isSupportedTransition(kind: String): Boolean = kind in SUPPORTED_TRANSITIONS
}
