package io.github.dikshant363.pdfcraft.ai.models

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Unit tests mirroring `tests/aiModelManager.test.ts` for Android CI/Gradle verification.
 * NOTE: Java/Gradle is not installed in the web container; execute via `./gradlew :core:ai-models:test`.
 */
class AiModelManagerPolicyTest {

    @Test
    fun rejectsTraversalAndUnsafeExtensions() {
        assertFalse(AiModelManagerPolicy.validateFileName("../evil.gguf").ok)
        assertFalse(AiModelManagerPolicy.validateFileName("model.pt").ok)
        assertFalse(AiModelManagerPolicy.validateFileName("payload.so").ok)
        assertFalse(AiModelManagerPolicy.validateFileName("weights.pkl").ok)
        assertTrue(AiModelManagerPolicy.validateFileName("Qwen3-1.7B-Q4_K_M.gguf").ok)
    }

    @Test
    fun rejectsExecutableAndArchiveMagicHeaders() {
        assertFalse(AiModelManagerPolicy.validateMagicBytes(byteArrayOf(0x7f, 0x45, 0x4c, 0x46, 0, 0)).ok)
        assertFalse(AiModelManagerPolicy.validateMagicBytes(byteArrayOf(0x4d, 0x5a, 0, 0)).ok)
        assertFalse(AiModelManagerPolicy.validateMagicBytes(byteArrayOf(0x64, 0x65, 0x78, 0x0a)).ok)
        assertFalse(AiModelManagerPolicy.validateMagicBytes(byteArrayOf(0x50, 0x4b, 0x03, 0x04)).ok)
        assertFalse(AiModelManagerPolicy.validateMagicBytes(byteArrayOf(0x80.toByte(), 0x04)).ok)
    }

    @Test
    fun acceptsValidGgufV3HeaderPrefix() {
        val header = ByteArray(24)
        // "GGUF"
        header[0] = 0x47; header[1] = 0x47; header[2] = 0x55; header[3] = 0x46
        // version = 3
        header[4] = 3
        assertTrue(AiModelManagerPolicy.validateMagicBytes(header).ok)
    }

    @Test
    fun enforcesOfflineFirstAndHttpsAllowlist() {
        val hfUrl = "https://huggingface.co/Qwen/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf"
        assertFalse(AiModelManagerPolicy.validateDownloadUrl(hfUrl, networkDiscoveryEnabled = false).ok)
        assertTrue(AiModelManagerPolicy.validateDownloadUrl(hfUrl, networkDiscoveryEnabled = true).ok)
        assertFalse(
            AiModelManagerPolicy.validateDownloadUrl(
                "http://huggingface.co/file.gguf",
                networkDiscoveryEnabled = true,
            ).ok
        )
        assertFalse(
            AiModelManagerPolicy.validateDownloadUrl(
                "https://127.0.0.1/model.gguf",
                networkDiscoveryEnabled = true,
            ).ok
        )
        assertFalse(
            AiModelManagerPolicy.validateDownloadUrl(
                "https://untrusted.example.com/model.gguf",
                networkDiscoveryEnabled = true,
            ).ok
        )
    }

    @Test
    fun blocksActivationOfCorruptOrUnsupportedModels() {
        assertFalse(
            AiModelManagerPolicy.canActivate(
                AiModelManagerPolicy.CompatibilityState.INVALID_OR_CORRUPTED,
                healthOk = true,
                architecture = "qwen3",
            )
        )
        assertFalse(
            AiModelManagerPolicy.canActivate(
                AiModelManagerPolicy.CompatibilityState.COMPATIBLE,
                healthOk = false,
                architecture = "qwen3",
            )
        )
        assertFalse(
            AiModelManagerPolicy.canActivate(
                AiModelManagerPolicy.CompatibilityState.COMPATIBLE,
                healthOk = true,
                architecture = "unknown-future-arch",
            )
        )
        assertTrue(
            AiModelManagerPolicy.canActivate(
                AiModelManagerPolicy.CompatibilityState.COMPATIBLE,
                healthOk = true,
                architecture = "qwen3",
            )
        )
    }

    @Test
    fun buildsContentAddressedStorageKey() {
        val sha = "a".repeat(64)
        assertEquals("models/llm/$sha/model.gguf", AiModelManagerPolicy.storageKeyFor("LLM", sha))
    }
}
