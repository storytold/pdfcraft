package io.github.dikshant363.pdfcraft.core.bridge

import io.github.dikshant363.pdfcraft.core.common.JobCancelledException
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import org.junit.Assert.assertTrue
import org.junit.Test

class RustErrorMapperTest {
    @Test
    fun mapsNativeErrorMessagesToTypedPdfCraftErrors() {
        assertTrue(RustErrorMapper.mapMessage("PasswordRequired") is PdfCraftError.PasswordRequired)
        assertTrue(RustErrorMapper.mapMessage("Wrong password supplied") is PdfCraftError.InvalidPassword)
        assertTrue(RustErrorMapper.mapMessage("Operation cancelled by token") is PdfCraftError.Cancelled)
        assertTrue(RustErrorMapper.mapMessage("Malformed PDF xref table") is PdfCraftError.CorruptedInput)
        assertTrue(RustErrorMapper.mapMessage("Internal panic recovered") is PdfCraftError.NativePanic)
        assertTrue(RustErrorMapper.mapMessage("ENOSPC while writing") is PdfCraftError.InsufficientStorage)
        assertTrue(RustErrorMapper.mapThrowable(JobCancelledException("stop")) is PdfCraftError.Cancelled)
        assertTrue(RustErrorMapper.mapThrowable(SecurityException("denied")) is PdfCraftError.PermissionDenied)
    }
}
