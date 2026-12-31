package io.github.dikshant363.pdfcraft.feature.reader

/**
 * PC-008 PdfCraft PDF Reader State & Policy Model (Android drop-in).
 * Designed for `SavedStateHandle` persistence across rotation, process recreation,
 * and `ComponentCallbacks2.onTrimMemory` low-memory callbacks.
 *
 * NOTE: Not compiled or executed in this Node.js/Bun container (no JDK/Gradle/Android SDK).
 */
enum class ReaderViewMode {
    CONTINUOUS,
    SINGLE,
    TWO_PAGE,
}

data class ReaderBookmark(
    val id: String,
    val pageIndex: Int,
    val label: String,
    val createdAtMs: Long,
)

data class ReaderUiState(
    val docKeySha256: String,
    val pageCount: Int,
    val currentPage: Int = 0,
    val zoom: Float = 1.0f,
    val rotationDeg: Int = 0,
    val viewMode: ReaderViewMode = ReaderViewMode.CONTINUOUS,
    val darkReadingMode: Boolean = false,
    val reflowReadingMode: Boolean = false,
    val ttsActive: Boolean = false,
    val lowMemoryMode: Boolean = false,
    val bookmarks: List<ReaderBookmark> = emptyList(),
) {
    val readingProgress: Float
        get() = when {
            pageCount <= 0 -> 0f
            pageCount == 1 -> 1f
            else -> ((currentPage.coerceIn(0, pageCount - 1) + 1).toFloat() / pageCount.toFloat()).coerceIn(0f, 1f)
        }

    fun visiblePages(): List<Int> {
        if (pageCount <= 0) return emptyList()
        val safe = currentPage.coerceIn(0, pageCount - 1)
        return when (viewMode) {
            ReaderViewMode.CONTINUOUS -> (0 until pageCount).toList()
            ReaderViewMode.SINGLE -> listOf(safe)
            ReaderViewMode.TWO_PAGE -> {
                val start = if (safe % 2 == 0) safe else safe - 1
                if (start + 1 < pageCount) listOf(start, start + 1) else listOf(start)
            }
        }
    }

    fun shouldCachePageBitmap(pageIndex: Int): Boolean {
        if (viewMode != ReaderViewMode.CONTINUOUS) return true
        val radius = if (lowMemoryMode) 1 else 2
        return kotlin.math.abs(pageIndex - currentPage) <= radius
    }

    fun stepPage(delta: Int): ReaderUiState {
        if (pageCount <= 0) return this
        val multiplier = if (viewMode == ReaderViewMode.TWO_PAGE) 2 else 1
        val next = (currentPage + delta * multiplier).coerceIn(0, pageCount - 1)
        return copy(currentPage = next)
    }

    fun setZoomClamped(nextZoom: Float): ReaderUiState {
        val safe = if (nextZoom.isFinite()) nextZoom.coerceIn(0.5f, 3.0f) else 1.0f
        return copy(zoom = safe)
    }

    fun rotateClockwise(): ReaderUiState = copy(rotationDeg = (rotationDeg + 90) % 360)

    fun toggleBookmark(id: String, label: String = "Page ${currentPage + 1}", nowMs: Long = System.currentTimeMillis()): ReaderUiState {
        val existing = bookmarks.firstOrNull { it.pageIndex == currentPage }
        val updated = if (existing != null) {
            bookmarks.filterNot { it.pageIndex == currentPage }
        } else {
            (bookmarks + ReaderBookmark(id, currentPage, label.trim().take(80), nowMs)).sortedBy { it.pageIndex }
        }
        return copy(bookmarks = updated)
    }

    /** Serializable snapshot suitable for Android `SavedStateHandle` / Room persistence. */
    fun toSnapshotMap(): Map<String, Any> = mapOf(
        "docKeySha256" to docKeySha256,
        "pageCount" to pageCount,
        "currentPage" to currentPage,
        "zoom" to zoom,
        "rotationDeg" to rotationDeg,
        "viewMode" to viewMode.name,
        "darkReadingMode" to darkReadingMode,
    )

    companion object {
        fun restoreFromSnapshot(map: Map<String, Any?>, fallbackKey: String, pageCount: Int): ReaderUiState {
            val rawMode = map["viewMode"] as? String
            val mode = ReaderViewMode.entries.firstOrNull { it.name == rawMode } ?: ReaderViewMode.CONTINUOUS
            val rawPage = (map["currentPage"] as? Number)?.toInt() ?: 0
            val rawZoom = (map["zoom"] as? Number)?.toFloat() ?: 1.0f
            val rawRot = (map["rotationDeg"] as? Number)?.toInt() ?: 0
            val rot = (((rawRot / 90) * 90) % 360 + 360) % 360
            return ReaderUiState(
                docKeySha256 = (map["docKeySha256"] as? String) ?: fallbackKey,
                pageCount = pageCount,
                currentPage = if (pageCount > 0) rawPage.coerceIn(0, pageCount - 1) else 0,
                zoom = if (rawZoom.isFinite()) rawZoom.coerceIn(0.5f, 3.0f) else 1.0f,
                rotationDeg = rot,
                viewMode = mode,
                darkReadingMode = (map["darkReadingMode"] as? Boolean) ?: false,
            )
        }
    }
}
