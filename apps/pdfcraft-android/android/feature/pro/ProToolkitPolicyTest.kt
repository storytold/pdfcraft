package io.github.dikshant363.pdfcraft.feature.pro

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ProToolkitPolicyTest {

    @Test
    fun rejectsUnsafeAndReservedBatchRenameFilenames() {
        assertTrue(ProToolkitPolicy.isSafeFileName("report-2027.pdf"))
        assertFalse(ProToolkitPolicy.isSafeFileName("../escape.pdf"))
        assertFalse(ProToolkitPolicy.isSafeFileName("CON.pdf"))
        assertFalse(ProToolkitPolicy.isSafeFileName("bad:name.pdf"))
        assertFalse(ProToolkitPolicy.isSafeFileName("bad\u0000.pdf"))
    }

    @Test
    fun enforcesExplicitConfirmationForRedactionAndDestructiveTools() {
        assertFalse(ProToolkitPolicy.canExecuteDestructiveTool(false))
        assertTrue(ProToolkitPolicy.canExecuteDestructiveTool(true))

        assertFalse(
            ProToolkitPolicy.canExecuteRedaction(
                mode = ProToolkitPolicy.RedactionMode.CONTENT_SCRUB,
                hasTermsOrPatterns = true,
                hasRasterizedPages = false,
                confirmedIrreversible = false
            )
        )
        assertTrue(
            ProToolkitPolicy.canExecuteRedaction(
                mode = ProToolkitPolicy.RedactionMode.CONTENT_SCRUB,
                hasTermsOrPatterns = true,
                hasRasterizedPages = false,
                confirmedIrreversible = true
            )
        )
        assertFalse(
            ProToolkitPolicy.canExecuteRedaction(
                mode = ProToolkitPolicy.RedactionMode.RASTERIZE_PAGES,
                hasTermsOrPatterns = false,
                hasRasterizedPages = false,
                confirmedIrreversible = true
            )
        )
    }

    @Test
    fun enforcesHonestPdfAStatusAndAccessibilityScoring() {
        assertEquals(
            ProToolkitPolicy.PdfAStatus.NON_COMPLIANT,
            ProToolkitPolicy.evaluatePdfAStatus(
                encrypted = false,
                hasJavaScriptOrLaunch = false,
                hasPdfAIdXmp = true,
                allFontsEmbedded = false,
                hasOutputIntent = true
            )
        )
        assertEquals(
            ProToolkitPolicy.PdfAStatus.PARTIAL_UNVERIFIED,
            ProToolkitPolicy.evaluatePdfAStatus(
                encrypted = false,
                hasJavaScriptOrLaunch = false,
                hasPdfAIdXmp = true,
                allFontsEmbedded = true,
                hasOutputIntent = true
            )
        )

        val bareScore = ProToolkitPolicy.computeAccessibilityScore(
            isTagged = false, hasLang = false, hasTitle = false,
            hasDisplayDocTitle = false, scannedPageCount = 1, missingAnnotLabels = 2
        )
        val taggedScore = ProToolkitPolicy.computeAccessibilityScore(
            isTagged = true, hasLang = true, hasTitle = true,
            hasDisplayDocTitle = true, scannedPageCount = 0, missingAnnotLabels = 0
        )
        assertTrue(taggedScore > bareScore)
        assertEquals(100, taggedScore)
    }
}
