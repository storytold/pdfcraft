package io.github.dikshant363.pdfcraft.feature.backup

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class BackupRecoveryPolicyTest {

    @Test
    fun blocksSecretsAndExecutablesAndRequiresModelOptIn() {
        assertTrue(BackupRecoveryPolicy.isBlockedFromBackup("signing.p12"))
        assertTrue(BackupRecoveryPolicy.isBlockedFromBackup("vault.pcvault"))
        assertTrue(BackupRecoveryPolicy.isBlockedFromBackup("payload.apk"))
        assertFalse(BackupRecoveryPolicy.isBlockedFromBackup("report.pdf"))

        assertFalse(BackupRecoveryPolicy.isAllowedModelFile("qwen.gguf", explicitModelFilesOptIn = false))
        assertTrue(BackupRecoveryPolicy.isAllowedModelFile("qwen.gguf", explicitModelFilesOptIn = true))
        assertFalse(BackupRecoveryPolicy.isAllowedModelFile("bad.exe", explicitModelFilesOptIn = true))
    }

    @Test
    fun rejectsTraversalAndUnsafePaths() {
        assertTrue(BackupRecoveryPolicy.isValidEntryPath("documents/doc1/report.pdf"))
        assertFalse(BackupRecoveryPolicy.isValidEntryPath("../secret.pdf"))
        assertFalse(BackupRecoveryPolicy.isValidEntryPath("/etc/passwd"))
        assertFalse(BackupRecoveryPolicy.isValidEntryPath("C:\\Windows\\system32"))
        assertFalse(BackupRecoveryPolicy.isValidEntryPath("documents/bad\u0000.pdf"))
    }

    @Test
    fun enforcesPermissionsAndNonDestructiveRestore() {
        assertTrue(BackupRecoveryPolicy.isDestinationWritable(BackupRecoveryPolicy.PermissionState.GRANTED))
        assertFalse(BackupRecoveryPolicy.isDestinationWritable(BackupRecoveryPolicy.PermissionState.REVOKED))
        assertFalse(BackupRecoveryPolicy.isDestinationWritable(BackupRecoveryPolicy.PermissionState.NEEDS_REGRANT))

        assertEquals(
            BackupRecoveryPolicy.ConflictAction.KEEP_BOTH,
            BackupRecoveryPolicy.defaultConflictAction(isSettings = false, hasConflict = true)
        )
        assertFalse(
            BackupRecoveryPolicy.canRestoreItem(
                corrupted = true,
                hasConflict = false,
                action = BackupRecoveryPolicy.ConflictAction.KEEP_BOTH,
                explicitOverwriteConfirmed = true
            )
        )
        assertFalse(
            BackupRecoveryPolicy.canRestoreItem(
                corrupted = false,
                hasConflict = true,
                action = BackupRecoveryPolicy.ConflictAction.REPLACE,
                explicitOverwriteConfirmed = false
            )
        )
        assertTrue(
            BackupRecoveryPolicy.canRestoreItem(
                corrupted = false,
                hasConflict = true,
                action = BackupRecoveryPolicy.ConflictAction.REPLACE,
                explicitOverwriteConfirmed = true
            )
        )
    }

    @Test
    fun enforcesModelStorageKeyAndOverwriteGuard() {
        assertTrue(BackupRecoveryPolicy.isValidModelStorageKey("models/qwen-2b.gguf"))
        assertFalse(BackupRecoveryPolicy.isValidModelStorageKey("../models/qwen-2b.gguf"))
        assertFalse(BackupRecoveryPolicy.isValidModelStorageKey("documents/qwen-2b.gguf"))
        assertFalse(BackupRecoveryPolicy.isValidModelStorageKey("models/../evil.gguf"))

        assertFalse(
            BackupRecoveryPolicy.canRestoreModelFile(
                storageKey = "models/../evil.gguf",
                fileName = "evil.gguf",
                corrupted = false,
                hasConflict = false,
                action = BackupRecoveryPolicy.ConflictAction.KEEP_BOTH,
                explicitOverwriteConfirmed = true
            )
        )
        assertFalse(
            BackupRecoveryPolicy.canRestoreModelFile(
                storageKey = "models/qwen-2b.gguf",
                fileName = "qwen-2b.gguf",
                corrupted = false,
                hasConflict = true,
                action = BackupRecoveryPolicy.ConflictAction.REPLACE,
                explicitOverwriteConfirmed = false
            )
        )
        assertTrue(
            BackupRecoveryPolicy.canRestoreModelFile(
                storageKey = "models/qwen-2b.gguf",
                fileName = "qwen-2b.gguf",
                corrupted = false,
                hasConflict = true,
                action = BackupRecoveryPolicy.ConflictAction.REPLACE,
                explicitOverwriteConfirmed = true
            )
        )
    }
}
