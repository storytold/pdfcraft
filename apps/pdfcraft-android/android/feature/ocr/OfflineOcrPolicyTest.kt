package com.pdfcraft.feature.ocr

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OfflineOcrPolicyTest {
    @Test
    fun enforcesExplicitPackGatingAndZeroSilentDownloads() {
        assertFalse(OfflineOcrPolicy.ALLOW_SILENT_DOWNLOADS)
        val byCode = OfflineOcrPolicy.priorityLanguages.associateBy { it.code }
        assertTrue(OfflineOcrPolicy.canRecognize(byCode["eng"]))
        assertFalse(OfflineOcrPolicy.canRecognize(byCode["hin"]))
        assertFalse(OfflineOcrPolicy.canRecognize(byCode["guj"]))
    }

    @Test
    fun enforcesMemoryBudgetsAndPageRanges() {
        assertEquals(1400, OfflineOcrPolicy.computeMemoryBudget(2).maxDimensionPx)
        assertEquals(2200, OfflineOcrPolicy.computeMemoryBudget(8).maxDimensionPx)
        assertEquals(listOf(1, 2, 3, 5), OfflineOcrPolicy.parsePageRange("1-3, 5", 6))
        assertTrue(OfflineOcrPolicy.isUncertainWord(55))
        assertFalse(OfflineOcrPolicy.isUncertainWord(82))
    }
}
