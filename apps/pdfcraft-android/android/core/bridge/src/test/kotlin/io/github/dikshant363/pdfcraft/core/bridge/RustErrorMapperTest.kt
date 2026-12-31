package io.github.dikshant363.pdfcraft.core.bridge

import io.github.dikshant363.pdfcraft.core.common.JobCancelledException
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import io.github.dikshant363.pdfcraft.core.model.SessionHandle
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * JVM unit tests for PC-004 / PC-007 Rust Bridge hardening.
 * NOTE: Not executed in the Node.js/Bun container (no JDK/Gradle/Android SDK).
 */
class RustErrorMapperTest {
    @Test
    fun mapsNativeErrorMessagesToTypedPdfCraftErrors() {
        assertTrue(RustErrorMapper.mapMessage("PasswordRequired") is PdfCraftError.PasswordRequired)
        assertTrue(RustErrorMapper.mapMessage("Document is encrypted") is PdfCraftError.PasswordRequired)
        assertTrue(RustErrorMapper.mapMessage("Wrong password supplied") is PdfCraftError.InvalidPassword)
        assertTrue(RustErrorMapper.mapMessage("Operation cancelled by token") is PdfCraftError.Cancelled)
        assertTrue(RustErrorMapper.mapMessage("Malformed PDF xref table") is PdfCraftError.CorruptedInput)
        assertTrue(RustErrorMapper.mapMessage("Unexpected EOF in object stream") is PdfCraftError.CorruptedInput)
        assertTrue(RustErrorMapper.mapMessage("Recursion depth exceeded") is PdfCraftError.ResourceLimitExceeded)
        assertTrue(RustErrorMapper.mapMessage("Operation deadline timeout") is PdfCraftError.ResourceLimitExceeded)
        assertTrue(RustErrorMapper.mapMessage("Internal panic recovered") is PdfCraftError.NativePanic)
        assertTrue(RustErrorMapper.mapMessage("ENOSPC while writing") is PdfCraftError.InsufficientStorage)
        assertTrue(RustErrorMapper.mapThrowable(JobCancelledException("stop")) is PdfCraftError.Cancelled)
        assertTrue(RustErrorMapper.mapThrowable(SecurityException("denied")) is PdfCraftError.PermissionDenied)
        assertTrue(RustErrorMapper.mapThrowable(OutOfMemoryError("oom")) is PdfCraftError.ResourceLimitExceeded)
    }

    @Test
    fun validatesNativeAbiAnd16KbPageSizeAlignment() {
        val valid = NativeBuildInfo("arm64-v8a", "1.95.0", "0.18.0", 16_384L, panicGuardEnabled = true)
        assertTrue(NativeAbiPolicy.validate(valid).valid)

        val badAlign = valid.copy(elfLoadAlignBytes = 4_096L)
        assertFalse(NativeAbiPolicy.validate(badAlign).valid)

        val badAbi = valid.copy(abi = "mips")
        assertFalse(NativeAbiPolicy.validate(badAbi).valid)

        val noPanicGuard = valid.copy(panicGuardEnabled = false)
        assertFalse(NativeAbiPolicy.validate(noPanicGuard).valid)
    }

    @Test
    fun guardsNativeInputsAndSanitizesScale() {
        assertNotNull(NativeInputGuard.validateOpenPath(""))
        assertNotNull(NativeInputGuard.validateOpenPath("/data/../secret.pdf"))
        assertNotNull(NativeInputGuard.validateOpenPath("content://doc/%2e%2e/a.pdf"))
        assertNull(NativeInputGuard.validateOpenPath("/data/user/0/pdfcraft/cache/doc.pdf"))

        assertNotNull(NativeInputGuard.validateToolCall("", "{}"))
        assertNull(NativeInputGuard.validateToolCall("doc_save", "{}"))

        assertEquals(1.0f, NativeInputGuard.sanitizeScale(Float.NaN), 0.001f)
        assertEquals(NativeLimits.MIN_RENDER_SCALE, NativeInputGuard.sanitizeScale(-2f), 0.001f)
        assertEquals(NativeLimits.MAX_RENDER_SCALE, NativeInputGuard.sanitizeScale(99f), 0.001f)
    }

    @Test
    fun enforcesSessionLifecycleAndPreventsDoubleClose() {
        val registry = NativeSessionRegistry(maxSessions = 2)
        val h1 = SessionHandle(1L)
        val h2 = SessionHandle(2L)
        val h3 = SessionHandle(3L)

        assertTrue(registry.tryRegister(h1))
        assertTrue(registry.tryRegister(h2))
        assertFalse(registry.tryRegister(h3))
        assertTrue(registry.isOpen(h1))

        assertTrue(registry.markClosed(h1))
        assertFalse(registry.markClosed(h1)) // Double-close safely prevented
        assertFalse(registry.isOpen(h1))

        val drained = registry.drainAll()
        assertEquals(listOf(h2), drained)
        assertEquals(0, registry.size)
    }
}
