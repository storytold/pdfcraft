package io.github.dikshant363.pdfcraft.core.security

import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.storage.StorageNaming
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.file.Files

class SecurityAndStorageTest {
    @Test
    fun pathGuardBlocksSiblingPrefixEscapeAndTraversal() {
        val tempRoot = Files.createTempDirectory("pc004_root").toFile()
        val sibling = File(tempRoot.parentFile, tempRoot.name + "_evil")
        sibling.mkdirs()
        try {
            val guard = PathGuard()
            val inside = File(tempRoot, "sub/doc.pdf")
            assertTrue(guard.requireInside(tempRoot, inside) is AppResult.Ok)

            val siblingEscape = File(sibling, "leak.pdf")
            assertTrue(guard.requireInside(tempRoot, siblingEscape) is AppResult.Err)

            val dotDot = File(tempRoot, "../${sibling.name}/leak.pdf")
            assertTrue(guard.requireInside(tempRoot, dotDot) is AppResult.Err)
        } finally {
            tempRoot.deleteRecursively()
            sibling.deleteRecursively()
        }
    }

    @Test
    fun linkRouterEnforcesExplicitSchemeAllowlist() {
        val router = LinkRouter()
        assertTrue(router.classify("https://example.org/doc") is LinkRouter.Decision.ConfirmWithUser)
        assertTrue(router.classify("mailto:team@example.org") is LinkRouter.Decision.ConfirmWithUser)
        assertTrue(router.classify("tel:+15551234567") is LinkRouter.Decision.ConfirmWithUser)

        assertTrue(router.classify("intent://scan/#Intent;end") is LinkRouter.Decision.Blocked)
        assertTrue(router.classify("file:///etc/passwd") is LinkRouter.Decision.Blocked)
        assertTrue(router.classify("javascript:alert(1)") is LinkRouter.Decision.Blocked)
        assertTrue(router.classify("content://com.example/secret") is LinkRouter.Decision.Blocked)
    }

    @Test
    fun tempFileVaultScrubsAndDeletesSensitiveFiles() {
        val cache = Files.createTempDirectory("pc004_cache").toFile()
        try {
            val vault = TempFileVault(cache)
            val created = vault.createTemp("unlocked", "pdf", sensitive = true, sessionTag = "s1")
            assertTrue(created is AppResult.Ok)
            val file = (created as AppResult.Ok).value
            file.writeBytes(byteArrayOf(1, 2, 3, 4, 5))
            assertTrue(file.exists())

            assertTrue(vault.release(file))
            assertFalse(file.exists())

            val orphan = vault.createTemp("orphan", "tmp", sensitive = false, sessionTag = "s2")
            val orphanFile = (orphan as AppResult.Ok).value
            orphanFile.writeText("stale")
            assertEquals(1, vault.sweepOrphans(maxAgeMs = 0L))
            assertFalse(orphanFile.exists())
        } finally {
            cache.deleteRecursively()
        }
    }

    @Test
    fun sha256HasherAndConflictNamingAreDeterministic() {
        val key = Sha256Hasher.digestBytes("pdfcraft".toByteArray())
        assertEquals(64, key.contentSha256.length)
        assertEquals(
            "report (conflict 20261231_000000 pixel8).pdf",
            StorageNaming.buildConflictCopyName("report.pdf", 1798675200000L, "pixel8"),
        )
    }
}
