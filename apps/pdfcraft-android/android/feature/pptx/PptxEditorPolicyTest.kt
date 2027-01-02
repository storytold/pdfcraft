package com.pdfcraft.feature.pptx

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Unit tests for [PptxEditorPolicy] (PC-015).
 * Executed in Android/Gradle CI; NOT RUNNABLE in this Linux web container.
 */
class PptxEditorPolicyTest {
    @Test
    fun rejectsUnsafeArchivePaths() {
        assertTrue(PptxEditorPolicy.isSafeArchivePath("ppt/slides/slide1.xml"))
        assertFalse(PptxEditorPolicy.isSafeArchivePath("../evil.xml"))
        assertFalse(PptxEditorPolicy.isSafeArchivePath("/etc/passwd"))
        assertFalse(PptxEditorPolicy.isSafeArchivePath("ppt\\slides\\slide1.xml"))
        assertFalse(PptxEditorPolicy.isSafeArchivePath("C:/secret.xml"))
    }

    @Test
    fun detectsAndStripsMacroPayloads() {
        assertTrue(PptxEditorPolicy.isMacroPart("ppt/vbaProject.bin"))
        assertTrue(PptxEditorPolicy.shouldStripMacroOnSave("ppt/vbaData.xml"))
        assertFalse(PptxEditorPolicy.isMacroPart("ppt/presentation.xml"))
    }

    @Test
    fun blocksForbiddenXmlEntities() {
        assertTrue(PptxEditorPolicy.containsForbiddenXmlDeclaration("<!DOCTYPE x [<!ENTITY a SYSTEM 'file:///a'>]>"))
        assertFalse(PptxEditorPolicy.containsForbiddenXmlDeclaration("<p:sld/>"))
    }

    @Test
    fun requiresExplicitConfirmationAndValidationToOverwrite() {
        assertFalse(PptxEditorPolicy.canOverwriteOriginal(false, true))
        assertFalse(PptxEditorPolicy.canOverwriteOriginal(true, false))
        assertTrue(PptxEditorPolicy.canOverwriteOriginal(true, true))
    }

    @Test
    fun validatesSupportedTransitions() {
        assertTrue(PptxEditorPolicy.isSupportedTransition("fade"))
        assertTrue(PptxEditorPolicy.isSupportedTransition("push"))
        assertFalse(PptxEditorPolicy.isSupportedTransition("morph3d"))
    }
}
