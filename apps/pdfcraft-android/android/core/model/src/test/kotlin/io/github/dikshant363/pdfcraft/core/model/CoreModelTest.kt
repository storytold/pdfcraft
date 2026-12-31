package io.github.dikshant363.pdfcraft.core.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CoreModelTest {
    @Test
    fun documentKeyValidatesSha256AndNormalizesCase() {
        val upper = "A".repeat(64)
        val key = DocumentKey(upper).normalized()
        assertEquals("a".repeat(64), key.contentSha256)
    }

    @Test(expected = IllegalArgumentException::class)
    fun documentKeyRejectsShortDigest() {
        DocumentKey("abcd1234")
    }

    @Test
    fun formatDetectionResolvesMimeAndExtensions() {
        assertEquals(DocumentFormat.PDF, DocumentFormat.fromMimeOrExtension("application/pdf", null))
        assertEquals(DocumentFormat.DOCX, DocumentFormat.fromMimeOrExtension(null, "report.DOCX"))
        assertEquals(DocumentFormat.MARKDOWN, DocumentFormat.fromMimeOrExtension("text/x-markdown", "a.bin"))
        assertEquals(DocumentFormat.JPG, DocumentFormat.fromMimeOrExtension("image/jpg", "photo.bin"))
        assertNull(DocumentFormat.fromMimeOrExtension("application/octet-stream", "unknown.xyz"))
    }

    @Test
    fun capabilityCatalogReportsHonestNonUniformCapabilities() {
        val pdf = CapabilityCatalog.forFormat(DocumentFormat.PDF)
        val docx = CapabilityCatalog.forFormat(DocumentFormat.DOCX)
        val webp = CapabilityCatalog.forFormat(DocumentFormat.WEBP)

        assertEquals(SupportLevel.FULL, pdf.annotations)
        assertFalse(CapabilityCatalog.canConvert(DocumentFormat.PDF, DocumentFormat.XLSX))
        assertEquals(SupportLevel.NONE, docx.nativeEditing)
        assertEquals(SupportLevel.NONE, docx.pdfConversion)
        assertFalse(CapabilityCatalog.canConvert(DocumentFormat.DOCX, DocumentFormat.PDF))
        assertEquals(SupportLevel.PARTIAL, webp.pdfConversion)
        assertTrue(CapabilityCatalog.canConvert(DocumentFormat.TXT, DocumentFormat.PDF))
    }

    @Test
    fun appResultFoldsAndMapsCleanly() {
        val ok: AppResult<Int> = AppResult.Ok(21)
        assertEquals(42, ok.map { it * 2 }.getOrNull())

        val err: AppResult<Int> = AppResult.Err(PdfCraftError.PasswordRequired())
        assertTrue(err.errorOrNull() is PdfCraftError.PasswordRequired)
        assertEquals("pw", err.fold(onOk = { "ok" }, onErr = { "pw" }))
    }
}
