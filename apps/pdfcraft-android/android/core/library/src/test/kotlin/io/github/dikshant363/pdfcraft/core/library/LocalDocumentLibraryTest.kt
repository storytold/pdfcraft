package io.github.dikshant363.pdfcraft.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * JVM unit tests for PC-006 Local Document Library.
 * NOTE: Not executed in the Node.js/Bun web container (no JDK/Gradle/Android SDK).
 */
class LocalDocumentLibraryTest {
    private fun doc(id: String, name: String, uri: String = "content://com.android.externalstorage/doc/$id") =
        LibraryDocumentRecord(
            id = id,
            contentUri = uri,
            displayName = name,
            mimeType = "application/pdf",
            format = "pdf",
            sizeBytes = 2048L,
            pageCount = 3,
            collection = "Work",
            localFolder = "General",
            tags = setOf("Important"),
            createdAtMs = 1000L,
            updatedAtMs = 1000L,
            openedAtMs = 1000L,
        )

    @Test
    fun rejectsRawFilesystemPathsAndAcceptsSafContentUris() {
        assertTrue(SafUriValidator.validate("/sdcard/Download/a.pdf") is SafAccessResult.InvalidSource)
        assertTrue(SafUriValidator.validate("file:///storage/emulated/0/a.pdf") is SafAccessResult.InvalidSource)
        assertTrue(SafUriValidator.validate("C:\\Users\\demo\\a.pdf") is SafAccessResult.InvalidSource)
        assertTrue(SafUriValidator.validate("content://com.android.externalstorage/doc/%2e%2e/secret.pdf") is SafAccessResult.InvalidSource)
        assertTrue(SafUriValidator.validate("content://com.android.externalstorage/doc/a\\b.pdf") is SafAccessResult.InvalidSource)
        assertTrue(SafUriValidator.validate("content://com.android.externalstorage/doc/42") is SafAccessResult.Ok)
    }

    @Test
    fun handlesPermissionRevocationAndRecovery() {
        val lib = LocalDocumentLibrary()
        assertTrue(lib.upsertFromSaf(doc("1", "Lease.pdf")) is SafAccessResult.Ok)
        assertTrue(lib.requireAccess("1") is SafAccessResult.Ok)

        lib.markPermissionRevoked("1")
        assertTrue(lib.requireAccess("1") is SafAccessResult.PermissionRevoked)

        val restored = lib.restorePermission("1", "content://com.android.externalstorage/doc/99")
        assertTrue(restored is SafAccessResult.Ok)
        assertTrue(lib.requireAccess("1") is SafAccessResult.Ok)
    }

    @Test
    fun preventsAccidentalOverwriteAndRecoversFromTrash() {
        val lib = LocalDocumentLibrary(trashRetentionDays = 30)
        lib.upsertFromSaf(doc("1", "Report.pdf"))
        assertEquals("Report (copy).pdf", lib.resolveConflictFreeName("Report.pdf", "Work", "General"))
        lib.upsertFromSaf(doc("2", "Report (copy).pdf"))
        assertEquals("Report (copy 2).pdf", lib.resolveConflictFreeName("Report.pdf", "Work", "General"))

        val now = 100L * 24L * 60L * 60L * 1000L
        lib.moveToTrash(listOf("1"), nowMs = now - 5L * 24L * 60L * 60L * 1000L)
        assertEquals(0, lib.listActive().size)
        assertEquals(1, lib.listTrash().size)

        lib.restoreFromTrash(listOf("1"), nowMs = now)
        assertEquals(1, lib.listActive().size)
    }

    @Test
    fun privacyControlsGateContentSearchAndPurge() {
        val lib = LocalDocumentLibrary()
        lib.upsertFromSaf(doc("1", "Notes.pdf"))
        lib.indexDocument("1", extractedContent = "alpha confidential milestone")
        assertEquals(0, lib.search("confidential").size)

        lib.updatePrivacy(SearchPrivacyConfig(indexMetadata = true, indexContent = true))
        lib.indexDocument("1", extractedContent = "alpha confidential milestone")
        assertEquals(1, lib.search("confidential").size)

        lib.purgeContentIndex()
        assertEquals(0, lib.search("confidential").size)
    }
}
