package io.github.dikshant363.pdfcraft.feature.sync

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Unit tests mirroring `tests/documentSync.test.ts` for Android Gradle CI.
 * NOTE: Java/Gradle is absent in this Web container; execute via `./gradlew :feature:sync:test`.
 */
class SyncEnginePolicyTest {

    @Test
    fun blocksAiModelsKeysAndTraversal() {
        assertTrue(SyncEnginePolicy.isForbiddenForSync("models/qwen3.gguf"))
        assertTrue(SyncEnginePolicy.isForbiddenForSync("ocr/hin.traineddata"))
        assertTrue(SyncEnginePolicy.isForbiddenForSync("certs/user.p12"))
        assertTrue(SyncEnginePolicy.isForbiddenForSync("vault.pcvault"))
        assertFalse(SyncEnginePolicy.isForbiddenForSync("contracts/lease.pdf"))
        assertNull(SyncEnginePolicy.sanitizeRelativePath("../etc/passwd"))
        assertNull(SyncEnginePolicy.sanitizeRelativePath("dir\\evil.pdf"))
        assertEquals("work/report.pdf", SyncEnginePolicy.sanitizeRelativePath("work/report.pdf"))
    }

    @Test
    fun enforcesHttpsAndBlocksSsrf() {
        assertTrue(SyncEnginePolicy.validateRemoteEndpointUrl("https://cloud.example.org/dav"))
        assertFalse(SyncEnginePolicy.validateRemoteEndpointUrl("http://cloud.example.org/dav"))
        assertFalse(SyncEnginePolicy.validateRemoteEndpointUrl("http://169.254.169.254/latest/meta-data"))
        assertFalse(SyncEnginePolicy.validateRemoteEndpointUrl("https://user:pass@cloud.example.org/dav"))
        assertFalse(SyncEnginePolicy.validateRemoteEndpointUrl("http://localhost:8080/dav", allowSelfHostedLan = false))
        assertTrue(SyncEnginePolicy.validateRemoteEndpointUrl("http://localhost:8080/dav", allowSelfHostedLan = true))
    }

    @Test
    fun detectsConflictsConservativelyAndRedactsSecrets() {
        assertEquals(SyncEnginePolicy.PlanAction.UPLOAD, SyncEnginePolicy.planAction("h2", "h1", "h1"))
        assertEquals(SyncEnginePolicy.PlanAction.DOWNLOAD, SyncEnginePolicy.planAction("h1", "h2", "h1"))
        assertEquals(SyncEnginePolicy.PlanAction.CONFLICT, SyncEnginePolicy.planAction("h2", "h3", "h1"))
        assertEquals(SyncEnginePolicy.PlanAction.CONFLICT, SyncEnginePolicy.planAction("h2", "h3", null))
        assertFalse(SyncEnginePolicy.redactSecrets("Authorization: Basic dXNlcjpwYXNz").contains("dXNlcjpwYXNz"))
        assertTrue(SyncEnginePolicy.containsUnsafeXml("<!DOCTYPE foo [<!ENTITY xxe SYSTEM 'file:///etc/passwd'>]>"))
    }
}
