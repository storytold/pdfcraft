package io.github.dikshant363.pdfcraft.feature.editor

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * JVM unit tests for PC-009 transactional PDF editing invariants.
 * NOT RUNNABLE in the Node/Bun web container — run on an Android CI host:
 *   ./gradlew :feature:editor:testDebugUnitTest
 */
class PdfEditTransactionTest {

    @Test(expected = IllegalStateException::class)
    fun overwriteWithoutExplicitConfirmationThrows() {
        PdfEditTransactionPolicy.resolveSaveTarget(
            EditSaveRequest(
                mode = EditSaveMode.OVERWRITE_SOURCE,
                sourceDisplayName = "contract.pdf",
                overwriteConfirmed = false,
            )
        )
    }

    @Test
    fun overwriteWithConfirmationAndSaveCopyWorkSafely() {
        assertEquals(
            "contract.pdf",
            PdfEditTransactionPolicy.resolveSaveTarget(
                EditSaveRequest(
                    mode = EditSaveMode.OVERWRITE_SOURCE,
                    sourceDisplayName = "contract.pdf",
                    overwriteConfirmed = true,
                )
            )
        )
        assertEquals(
            "contract (edited).pdf",
            PdfEditTransactionPolicy.resolveSaveTarget(
                EditSaveRequest(
                    mode = EditSaveMode.SAVE_COPY,
                    sourceDisplayName = "contract.pdf",
                )
            )
        )
    }

    @Test
    fun parsePageRangesValidatesBoundsAndOrdering() {
        val ok = PdfEditTransactionPolicy.parsePageRanges("1-2, 4", 5).getOrThrow()
        assertEquals(2, ok.size)
        assertEquals(listOf(0, 1), ok[0].pageIndices)
        assertEquals(listOf(3), ok[1].pageIndices)

        assertTrue(PdfEditTransactionPolicy.parsePageRanges("4-2", 5).isFailure)
        assertTrue(PdfEditTransactionPolicy.parsePageRanges("1-9", 5).isFailure)
        assertTrue(PdfEditTransactionPolicy.parsePageRanges("", 5).isFailure)
    }

    @Test
    fun validateOutputChecksHeaderAndPageCount() {
        val valid = "%PDF-1.7\n1 0 obj << >> endobj\n%%EOF".toByteArray()
        val ok = PdfEditTransactionPolicy.validateOutput(valid, expectedPageCount = 3) { 3 }
        assertTrue(ok.ok)
        assertTrue(ok.headerValid)
        assertEquals(3, ok.reopenedPageCount)

        val mismatch = PdfEditTransactionPolicy.validateOutput(valid, expectedPageCount = 3) { 2 }
        assertFalse(mismatch.ok)

        val badHeader = "NOT_A_PDF".toByteArray()
        assertFalse(PdfEditTransactionPolicy.validateOutput(badHeader, expectedPageCount = 1) { 1 }.ok)
    }
}
