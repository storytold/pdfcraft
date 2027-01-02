package com.pdfcraft.feature.convert

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ConversionPipelinePolicyTest {
    @Test
    fun supportsAllElevenInputFormats() {
        assertEquals(11, ConversionPipelinePolicy.SUPPORTED_INPUT_FORMATS.size)
        for (fmt in ConversionPipelinePolicy.SUPPORTED_INPUT_FORMATS) {
            val targets = ConversionPipelinePolicy.allowedTargets(fmt)
            assertTrue("$fmt must allow pdf", targets.contains("pdf"))
            assertTrue("$fmt must allow original", targets.contains("original"))
        }
    }

    @Test
    fun parsesAndRejectsInvalidPageRanges() {
        val ok = ConversionPipelinePolicy.parsePageRange("1-2, 4, 2", 5)
        assertTrue(ok.isSuccess)
        assertEquals(listOf(0, 1, 3), ok.getOrNull())
        assertTrue(ConversionPipelinePolicy.parsePageRange("3-1", 5).isFailure)
        assertTrue(ConversionPipelinePolicy.parsePageRange("1-8", 5).isFailure)
        assertTrue(ConversionPipelinePolicy.parsePageRange("foo", 5).isFailure)
    }

    @Test
    fun clampsQualityAndMargins() {
        assertEquals(0.1, ConversionPipelinePolicy.sanitizeQuality(0.0), 0.001)
        assertEquals(1.0, ConversionPipelinePolicy.sanitizeQuality(2.5), 0.001)
        assertEquals(0, ConversionPipelinePolicy.sanitizeMarginsPt(-10))
        assertEquals(144, ConversionPipelinePolicy.sanitizeMarginsPt(300))
    }
}
