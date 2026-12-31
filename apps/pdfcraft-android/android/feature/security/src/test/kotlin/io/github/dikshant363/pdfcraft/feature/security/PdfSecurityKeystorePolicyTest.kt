package io.github.dikshant363.pdfcraft.feature.security

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Unit tests for [PdfSecurityKeystorePolicy].
 * NOT RUNNABLE in this web container (no JDK / Gradle / Android SDK installed).
 */
class PdfSecurityKeystorePolicyTest {

    @Test
    fun permissionsRoundTripPreservesFlags() {
        val original = PdfSecurityKeystorePolicy.PdfPermissions(
            printLowRes = true,
            printHighRes = false,
            modifyContent = false,
            copyTextAndGraphics = true,
            modifyAnnotationsAndForms = true,
            fillFormFields = true,
            extractForAccessibility = true,
            assembleDocument = false,
        )
        val encoded = PdfSecurityKeystorePolicy.encodePermissions(original)
        val decoded = PdfSecurityKeystorePolicy.decodePermissions(encoded)
        assertEquals(original, decoded)
    }

    @Test
    fun warnsWhenPdfContainsSignatureDictionary() {
        val signed = "%PDF-1.7\n4 0 obj << /Type /Sig /ByteRange [0 10 20 30] /Contents <AA> >> endobj".toByteArray()
        assertNotNull(PdfSecurityKeystorePolicy.modificationWarningIfSigned(signed))

        val plain = "%PDF-1.7\n1 0 obj << /Type /Catalog >> endobj".toByteArray()
        assertNull(PdfSecurityKeystorePolicy.modificationWarningIfSigned(plain))
    }

    @Test
    fun passwordStrengthPolicyChecksLengthAndComplexity() {
        assertFalse(PdfSecurityKeystorePolicy.isStrongPassword("12345"))
        assertFalse(PdfSecurityKeystorePolicy.isStrongPassword("abcdef"))
        assertTrue(PdfSecurityKeystorePolicy.isStrongPassword("Safe2026!"))
    }
}
