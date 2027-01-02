package ai.storyteller.pdfcraft.feature.xlsx

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure JVM policy test mirror for PC-014 XLSX editor invariants.
 * NOT RUNNABLE in this container (java/gradle toolchain absent).
 */
class XlsxEditorPolicyTest {
    @Test
    fun rejectsTraversalAndFlagsMacros() {
        assertFalse(XlsxEditorPolicy.isSafeEntryPath("../xl/workbook.xml"))
        assertFalse(XlsxEditorPolicy.isSafeEntryPath("/xl/workbook.xml"))
        assertTrue(XlsxEditorPolicy.isSafeEntryPath("xl/worksheets/sheet1.xml"))
        assertTrue(XlsxEditorPolicy.isMacroPart("xl/vbaProject.bin"))
        assertFalse(XlsxEditorPolicy.isMacroPart("xl/styles.xml"))
    }

    @Test
    fun guardsOverwriteAndReportsUnsupportedFunctions() {
        assertTrue(XlsxEditorPolicy.canOverwriteSource(false, false))
        assertFalse(XlsxEditorPolicy.canOverwriteSource(true, false))
        assertTrue(XlsxEditorPolicy.canOverwriteSource(true, true))
        assertTrue(XlsxEditorPolicy.isFunctionSupported("SUM"))
        assertTrue(XlsxEditorPolicy.isFunctionSupported("vlookup"))
        assertFalse(XlsxEditorPolicy.isFunctionSupported("XLOOKUP"))
        assertEquals("Budget (edited).xlsx", XlsxEditorPolicy.safeCopyFileName("Budget.xlsx"))
    }

    @Test
    fun checksAutosaveBoundsAndFallbackWarnings() {
        val ok = XlsxAutosaveMeta("id-1", 200L, 100L, 500)
        val tooLarge = XlsxAutosaveMeta("id-2", 200L, 100L, 25_000)
        assertTrue(XlsxEditorPolicy.shouldOfferAutosaveRecovery(ok))
        assertFalse(XlsxEditorPolicy.shouldOfferAutosaveRecovery(tooLarge))
        assertTrue(
            XlsxEditorPolicy.requiresExternalFallback(
                listOf(XlsxCompatibilityWarning("PIVOT_TABLE", XlsxWarningSeverity.WARNING, "Pivot", "Unsupported"))
            )
        )
    }
}
