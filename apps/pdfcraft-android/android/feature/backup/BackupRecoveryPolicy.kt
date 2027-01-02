package io.github.dikshant363.pdfcraft.feature.backup

/**
 * Pure Kotlin policy mirror for PC-025 Backup & Recovery (Android 12+ / API 31+).
 * Enforces SAF destination permissions, non-destructive restore conflict defaults,
 * explicit model-file opt-in, path traversal guards, and hard secret/executable exclusions.
 */
object BackupRecoveryPolicy {
    const val BACKUP_FORMAT_ID = "pdfcraft-backup-v1"
    const val MIN_PASSWORD_LENGTH = 8
    const val DEFAULT_PBKDF2_ITERATIONS = 200_000
    const val MIN_PBKDF2_ITERATIONS = 10_000
    const val MAX_PBKDF2_ITERATIONS = 600_000

    private val BLOCKED_EXTENSIONS = setOf(
        ".p12", ".pfx", ".pem", ".key", ".jks", ".keystore", ".pcvault",
        ".exe", ".dll", ".so", ".dylib", ".apk", ".dex", ".sh", ".bat", ".ps1", ".cmd", ".js", ".mjs"
    )

    private val ALLOWED_MODEL_EXTENSIONS = setOf(
        ".gguf", ".ggml", ".rten", ".traineddata", ".pcocr", ".onnx", ".bin"
    )

    enum class PermissionState { GRANTED, REVOKED, NEEDS_REGRANT, UNAVAILABLE }
    enum class ConflictAction { KEEP_BOTH, SKIP, REPLACE }

    fun isDestinationWritable(state: PermissionState): Boolean = state == PermissionState.GRANTED

    fun isBlockedFromBackup(fileName: String): Boolean {
        val base = fileName.substringAfterLast('/').lowercase()
        val dot = base.lastIndexOf('.')
        if (dot < 0) return false
        return base.substring(dot) in BLOCKED_EXTENSIONS
    }

    fun isAllowedModelFile(fileName: String, explicitModelFilesOptIn: Boolean): Boolean {
        if (!explicitModelFilesOptIn) return false
        if (isBlockedFromBackup(fileName)) return false
        val base = fileName.substringAfterLast('/').lowercase()
        val dot = base.lastIndexOf('.')
        if (dot < 0) return false
        return base.substring(dot) in ALLOWED_MODEL_EXTENSIONS
    }

    fun isValidEntryPath(rawPath: String): Boolean {
        if (rawPath.isBlank()) return false
        if (rawPath.any { it.code < 0x20 || it.code == 0x7f }) return false
        if (rawPath.startsWith('/') || rawPath.endsWith('/') || rawPath.contains('\\')) return false
        if (rawPath.length >= 2 && rawPath[0].isLetter() && rawPath[1] == ':') return false
        return rawPath.split('/').none { it.isEmpty() || it == "." || it == ".." }
    }

    fun isValidKdfIterations(iterations: Int): Boolean =
        iterations in MIN_PBKDF2_ITERATIONS..MAX_PBKDF2_ITERATIONS

    fun canRestoreItem(
        corrupted: Boolean,
        hasConflict: Boolean,
        action: ConflictAction,
        explicitOverwriteConfirmed: Boolean
    ): Boolean {
        if (corrupted) return false
        if (action == ConflictAction.SKIP) return true
        if (hasConflict && action == ConflictAction.REPLACE) {
            return explicitOverwriteConfirmed
        }
        return true
    }

    fun isValidModelStorageKey(storageKey: String): Boolean {
        if (!isValidEntryPath(storageKey)) return false
        if (!storageKey.startsWith("models/")) return false
        return storageKey.split('/').size >= 2
    }

    fun canRestoreModelFile(
        storageKey: String,
        fileName: String,
        corrupted: Boolean,
        hasConflict: Boolean,
        action: ConflictAction,
        explicitOverwriteConfirmed: Boolean
    ): Boolean {
        if (!isValidModelStorageKey(storageKey)) return false
        if (!isAllowedModelFile(fileName, explicitModelFilesOptIn = true)) return false
        return canRestoreItem(corrupted, hasConflict, action, explicitOverwriteConfirmed)
    }

    fun defaultConflictAction(isSettings: Boolean, hasConflict: Boolean): ConflictAction =
        when {
            isSettings && hasConflict -> ConflictAction.SKIP
            else -> ConflictAction.KEEP_BOTH
        }
}
