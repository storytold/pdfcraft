package io.github.dikshant363.pdfcraft.feature.reader

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * JVM unit tests for PC-008 PDF Reader state, spreads, low-memory eviction, and state restoration.
 * NOTE: Not executed in this Node.js/Bun sandbox (no JDK/Gradle/Android SDK).
 */
class PdfReaderStateTest {
    @Test
    fun computesTwoPageSpreadsAndReadingProgress() {
        val state = ReaderUiState("sha256-a", pageCount = 5, currentPage = 3, viewMode = ReaderViewMode.TWO_PAGE)
        assertEquals(listOf(2, 3), state.visiblePages())
        assertEquals(0.8f, state.readingProgress, 0.001f)

        val end = state.stepPage(1)
        assertEquals(4, end.currentPage)
        assertEquals(listOf(4), end.visiblePages())
    }

    @Test
    fun narrowsCacheWindowUnderLowMemoryPressure() {
        val normal = ReaderUiState("sha256-b", pageCount = 100, currentPage = 50, lowMemoryMode = false)
        assertTrue(normal.shouldCachePageBitmap(52))
        assertFalse(normal.shouldCachePageBitmap(55))

        val tight = normal.copy(lowMemoryMode = true)
        assertTrue(tight.shouldCachePageBitmap(51))
        assertFalse(tight.shouldCachePageBitmap(52))
    }

    @Test
    fun survivesRotationAndProcessRecreationSnapshotRestore() {
        val original = ReaderUiState("sha256-c", pageCount = 20, currentPage = 11, zoom = 1.8f, darkReadingMode = true)
            .rotateClockwise()
            .toggleBookmark("bm-1", "Key clause", 100L)
        val snap = original.toSnapshotMap()
        val restored = ReaderUiState.restoreFromSnapshot(snap, "fallback", pageCount = 20)
        assertEquals(11, restored.currentPage)
        assertEquals(1.8f, restored.zoom, 0.001f)
        assertEquals(90, restored.rotationDeg)
        assertTrue(restored.darkReadingMode)
        assertEquals(1, original.bookmarks.size)
    }
}
