package ai.storyteller.pdfcraft.feature.docx

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DocxEditorPolicyTest {
    @Test
    fun rejectsUnsafeArchivePaths() {
        assertTrue(DocxEditorPolicy.isSafeEntryPath("word/document.xml"))
        assertFalse(DocxEditorPolicy.isSafeEntryPath("../evil.xml"))
        assertFalse(DocxEditorPolicy.isSafeEntryPath("/etc/passwd"))
        assertFalse(DocxEditorPolicy.isSafeEntryPath("word\\evil.xml"))
        assertFalse(DocxEditorPolicy.isSafeEntryPath("C:/temp/x.xml"))
    }

    @Test
    fun detectsMacroParts() {
        assertTrue(DocxEditorPolicy.isMacroPart("word/vbaProject.bin"))
        assertTrue(DocxEditorPolicy.isMacroPart("word/vbaData.xml"))
        assertFalse(DocxEditorPolicy.isMacroPart("word/document.xml"))
    }

    @Test
    fun protectsSourceFromSilentOverwrite() {
        assertTrue(DocxEditorPolicy.canOverwriteSource(isOverwriteSelected = false, userConfirmedOverwrite = false))
        assertFalse(DocxEditorPolicy.canOverwriteSource(isOverwriteSelected = true, userConfirmedOverwrite = false))
        assertTrue(DocxEditorPolicy.canOverwriteSource(isOverwriteSelected = true, userConfirmedOverwrite = true))
        assertEquals("Report (edited).docx", DocxEditorPolicy.safeCopyFileName("Report.docx"))
    }

    @Test
    fun checksRecoveryFreshnessAndFallback() {
        val fresh = DocxAutosaveMeta("id-1", savedAtEpochMs = 2000L, sourceModifiedAtEpochMs = 1000L, wordCount = 42)
        val stale = DocxAutosaveMeta("id-1", savedAtEpochMs = 500L, sourceModifiedAtEpochMs = 1000L, wordCount = 42)
        assertTrue(DocxEditorPolicy.shouldOfferAutosaveRecovery(fresh))
        assertFalse(DocxEditorPolicy.shouldOfferAutosaveRecovery(stale))

        val warn = DocxCompatibilityWarning("TRACK_CHANGES", DocxWarningSeverity.WARNING, "Track Changes", "Flattened")
        assertTrue(DocxEditorPolicy.requiresExternalFallback(listOf(warn)))
        assertFalse(DocxEditorPolicy.requiresExternalFallback(emptyList()))
    }
}
