package io.github.dikshant363.pdfcraft.core.library

import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import java.util.UUID

/**
 * PC-006 Local Document Library domain layer (Android SAF + Room contract).
 *
 * Security invariants:
 * - Never accepts raw OS filesystem paths (`/sdcard/...`, `/storage/...`, `file://...`).
 * - Persists read/write grants solely through SAF `takePersistableUriPermission`.
 * - Soft-deletes into Recently Deleted with configurable retention to prevent accidental data loss.
 * - Keeps content search indexing strictly opt-in with per-folder/collection exclusions and purge.
 */
enum class SafPermissionState {
    GRANTED,
    REVOKED,
    NEEDS_REGRANT,
    UNAVAILABLE,
}

enum class LibraryAction {
    IMPORTED,
    OPENED,
    RENAMED,
    DUPLICATED,
    MOVED,
    COPIED,
    TAGGED,
    PINNED,
    FAVORITED,
    EXPORTED,
    SHARED,
    TRASHED,
    RESTORED,
    DELETED_PERMANENTLY,
    PERMISSION_REVOKED,
    PERMISSION_RESTORED,
    INDEXED,
    INDEX_PURGED,
}

data class LibraryDocumentRecord(
    val id: String,
    val contentUri: String,
    val displayName: String,
    val mimeType: String,
    val format: String,
    val sizeBytes: Long,
    val pageCount: Int,
    val collection: String,
    val localFolder: String,
    val tags: Set<String> = emptySet(),
    val pinned: Boolean = false,
    val favorite: Boolean = false,
    val author: String = "",
    val subject: String = "",
    val createdAtMs: Long,
    val updatedAtMs: Long,
    val openedAtMs: Long,
    val deletedAtMs: Long? = null,
    val originalCollection: String? = null,
    val originalFolder: String? = null,
    val permissionState: SafPermissionState = SafPermissionState.GRANTED,
    val version: Int = 1,
)

data class LibraryHistoryEvent(
    val id: String = UUID.randomUUID().toString(),
    val docId: String,
    val docName: String,
    val action: LibraryAction,
    val detail: String = "",
    val timestampMs: Long = System.currentTimeMillis(),
)

data class SearchPrivacyConfig(
    val indexMetadata: Boolean = true,
    val indexContent: Boolean = false, // Opt-in only
    val excludedFolders: Set<String> = emptySet(),
    val excludedCollections: Set<String> = emptySet(),
)

data class IndexedDocumentTokens(
    val docId: String,
    val filenameText: String,
    val metadataText: String,
    val contentText: String,
    val indexedAtMs: Long,
)

sealed interface SafAccessResult<out T> {
    data class Ok<T>(val value: T) : SafAccessResult<T>
    data class PermissionRevoked(val uri: String, val recoveryHint: String) : SafAccessResult<Nothing>
    data class InvalidSource(val reason: String) : SafAccessResult<Nothing>
}

object SafUriValidator {
    fun validate(rawUri: String): SafAccessResult<String> {
        val trimmed = rawUri.trim()
        if (trimmed.isEmpty()) return SafAccessResult.InvalidSource("URI is blank.")
        if (trimmed.startsWith("file://", ignoreCase = true)) {
            return SafAccessResult.InvalidSource("file:// URIs are forbidden; pick documents through SAF.")
        }
        if (trimmed.startsWith("/sdcard") ||
            trimmed.startsWith("/storage") ||
            trimmed.startsWith("/data") ||
            trimmed.contains("..") ||
            trimmed.contains("%2e%2e", ignoreCase = true) ||
            trimmed.contains('\\') ||
            Regex("^[a-zA-Z]:\\\\").containsMatchIn(trimmed)
        ) {
            return SafAccessResult.InvalidSource("Arbitrary filesystem paths are disallowed.")
        }
        if (!trimmed.startsWith("content://", ignoreCase = true)) {
            return SafAccessResult.InvalidSource("Only opaque content:// SAF URIs are accepted.")
        }
        return SafAccessResult.Ok(trimmed)
    }
}

interface SafPermissionStore {
    fun persistGrant(uri: Uri, flags: Int): Boolean
    fun hasGrant(uri: Uri, requireWrite: Boolean = false): Boolean
    fun releaseGrant(uri: Uri)
}

class AndroidSafPermissionStore(
    private val resolver: ContentResolver,
) : SafPermissionStore {
    override fun persistGrant(uri: Uri, flags: Int): Boolean {
        val takeFlags = flags and (
            Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            )
        return try {
            resolver.takePersistableUriPermission(uri, takeFlags)
            true
        } catch (_: SecurityException) {
            false
        }
    }

    override fun hasGrant(uri: Uri, requireWrite: Boolean): Boolean {
        return resolver.persistedUriPermissions.any { grant ->
            grant.uri == uri && grant.isReadPermission && (!requireWrite || grant.isWritePermission)
        }
    }

    override fun releaseGrant(uri: Uri) {
        try {
            resolver.releasePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
            )
        } catch (_: SecurityException) {
            // Grant may already have been revoked by the provider or system
        }
    }
}

/**
 * Pure Kotlin metadata repository + permission recovery + privacy-controlled search index
 * usable directly by Room DAOs, ViewModels, and JVM unit tests.
 */
class LocalDocumentLibrary(
    private val maxHistoryEvents: Int = 500,
    private val trashRetentionDays: Int = 30,
) {
    private val records = LinkedHashMap<String, LibraryDocumentRecord>()
    private val searchIndex = LinkedHashMap<String, IndexedDocumentTokens>()
    private val history = ArrayDeque<LibraryHistoryEvent>()

    var privacyConfig: SearchPrivacyConfig = SearchPrivacyConfig()
        private set

    fun updatePrivacy(config: SearchPrivacyConfig) {
        privacyConfig = config
        if (!config.indexContent) {
            purgeContentIndex()
        }
    }

    fun upsertFromSaf(record: LibraryDocumentRecord): SafAccessResult<LibraryDocumentRecord> {
        val validated = SafUriValidator.validate(record.contentUri)
        if (validated is SafAccessResult.InvalidSource) return validated
        records[record.id] = record
        appendHistory(record.id, record.displayName, LibraryAction.IMPORTED)
        return SafAccessResult.Ok(record)
    }

    fun get(id: String): LibraryDocumentRecord? = records[id]

    fun listActive(page: Int = 0, pageSize: Int = 40): List<LibraryDocumentRecord> {
        val active = records.values
            .filter { it.deletedAtMs == null }
            .sortedByDescending { it.openedAtMs }
        val from = (page * pageSize).coerceAtLeast(0)
        if (from >= active.size) return emptyList()
        return active.subList(from, (from + pageSize).coerceAtMost(active.size))
    }

    fun listTrash(): List<LibraryDocumentRecord> =
        records.values.filter { it.deletedAtMs != null }.sortedByDescending { it.deletedAtMs ?: 0L }

    fun markPermissionRevoked(id: String): LibraryDocumentRecord? {
        val current = records[id] ?: return null
        val updated = current.copy(permissionState = SafPermissionState.REVOKED)
        records[id] = updated
        appendHistory(id, updated.displayName, LibraryAction.PERMISSION_REVOKED, "Re-grant required")
        return updated
    }

    fun restorePermission(id: String, newContentUri: String): SafAccessResult<LibraryDocumentRecord> {
        val current = records[id] ?: return SafAccessResult.InvalidSource("Document not found.")
        val valid = SafUriValidator.validate(newContentUri)
        if (valid is SafAccessResult.InvalidSource) return valid
        val restored = current.copy(
            contentUri = newContentUri.trim(),
            permissionState = SafPermissionState.GRANTED,
            updatedAtMs = System.currentTimeMillis(),
        )
        records[id] = restored
        appendHistory(id, restored.displayName, LibraryAction.PERMISSION_RESTORED)
        return SafAccessResult.Ok(restored)
    }

    fun requireAccess(id: String): SafAccessResult<LibraryDocumentRecord> {
        val current = records[id] ?: return SafAccessResult.InvalidSource("Document not found.")
        if (current.permissionState != SafPermissionState.GRANTED) {
            return SafAccessResult.PermissionRevoked(
                uri = current.contentUri,
                recoveryHint = "Open the document picker to restore access to ${current.displayName}.",
            )
        }
        return SafAccessResult.Ok(current)
    }

    /**
     * Overwrite-safe rename/copy name suggestion within the same collection + local folder.
     */
    fun resolveConflictFreeName(
        candidateName: String,
        collection: String,
        localFolder: String,
        excludeId: String? = null,
    ): String {
        val existing = records.values
            .filter {
                it.deletedAtMs == null &&
                    it.id != excludeId &&
                    it.collection == collection &&
                    it.localFolder == localFolder
            }
            .map { it.displayName.lowercase() }
            .toSet()

        if (candidateName.lowercase() !in existing) return candidateName
        val dot = candidateName.lastIndexOf('.')
        val base = if (dot > 0) candidateName.substring(0, dot) else candidateName
        val ext = if (dot > 0) candidateName.substring(dot) else ""
        val firstCopy = "$base (copy)$ext"
        if (firstCopy.lowercase() !in existing) return firstCopy
        var i = 2
        while (i < 500) {
            val attempt = "$base (copy $i)$ext"
            if (attempt.lowercase() !in existing) return attempt
            i++
        }
        return "$base (${System.currentTimeMillis()})$ext"
    }

    fun moveToTrash(ids: Collection<String>, nowMs: Long = System.currentTimeMillis()) {
        for (id in ids) {
            val cur = records[id] ?: continue
            if (cur.deletedAtMs != null) continue
            records[id] = cur.copy(
                deletedAtMs = nowMs,
                originalCollection = cur.collection,
                originalFolder = cur.localFolder,
            )
            appendHistory(id, cur.displayName, LibraryAction.TRASHED)
        }
    }

    fun restoreFromTrash(ids: Collection<String>, nowMs: Long = System.currentTimeMillis()) {
        for (id in ids) {
            val cur = records[id] ?: continue
            if (cur.deletedAtMs == null) continue
            records[id] = cur.copy(
                deletedAtMs = null,
                collection = cur.originalCollection ?: cur.collection,
                localFolder = cur.originalFolder ?: cur.localFolder,
                updatedAtMs = nowMs,
            )
            appendHistory(id, cur.displayName, LibraryAction.RESTORED)
        }
    }

    fun sweepExpiredTrash(nowMs: Long = System.currentTimeMillis()): List<String> {
        val cutoff = nowMs - trashRetentionDays * 24L * 60L * 60L * 1000L
        val expired = records.values
            .filter { (it.deletedAtMs ?: Long.MAX_VALUE) < cutoff }
            .map { it.id }
        for (id in expired) {
            val removed = records.remove(id)
            searchIndex.remove(id)
            if (removed != null) {
                appendHistory(id, removed.displayName, LibraryAction.DELETED_PERMANENTLY, "Retention expired")
            }
        }
        return expired
    }

    fun indexDocument(docId: String, extractedContent: String = "", nowMs: Long = System.currentTimeMillis()) {
        val doc = records[docId] ?: return
        if (doc.deletedAtMs != null) return
        val allowContent = privacyConfig.indexContent &&
            doc.localFolder !in privacyConfig.excludedFolders &&
            doc.collection !in privacyConfig.excludedCollections

        searchIndex[docId] = IndexedDocumentTokens(
            docId = docId,
            filenameText = doc.displayName.lowercase(),
            metadataText = if (privacyConfig.indexMetadata) {
                listOf(doc.collection, doc.localFolder, doc.author, doc.subject, doc.tags.joinToString(" "))
                    .joinToString(" ")
                    .lowercase()
            } else {
                ""
            },
            contentText = if (allowContent) extractedContent.lowercase() else "",
            indexedAtMs = nowMs,
        )
        if (allowContent && extractedContent.isNotBlank()) {
            appendHistory(docId, doc.displayName, LibraryAction.INDEXED)
        }
    }

    fun purgeContentIndex() {
        for ((id, entry) in searchIndex.entries.toList()) {
            searchIndex[id] = entry.copy(contentText = "")
        }
        appendHistory("library", "Local library", LibraryAction.INDEX_PURGED)
    }

    fun search(query: String, formatFilter: String? = null): List<LibraryDocumentRecord> {
        val q = query.trim().lowercase()
        return records.values.filter { doc ->
            if (doc.deletedAtMs != null) return@filter false
            if (formatFilter != null && !doc.format.equals(formatFilter, ignoreCase = true)) return@filter false
            if (q.isEmpty()) return@filter true
            val entry = searchIndex[doc.id]
            doc.displayName.lowercase().contains(q) ||
                (privacyConfig.indexMetadata && entry?.metadataText?.contains(q) == true) ||
                (privacyConfig.indexContent && entry?.contentText?.contains(q) == true)
        }.sortedByDescending { it.openedAtMs }
    }

    fun historyFor(docId: String? = null): List<LibraryHistoryEvent> =
        if (docId == null) history.toList() else history.filter { it.docId == docId }

    private fun appendHistory(docId: String, docName: String, action: LibraryAction, detail: String = "") {
        history.addFirst(LibraryHistoryEvent(docId = docId, docName = docName, action = action, detail = detail))
        while (history.size > maxHistoryEvents) {
            history.removeLast()
        }
    }

    companion object {
        fun buildSafOpenDocumentIntent(): Intent =
            Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                addFlags(
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or
                        Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                        Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
                )
            }

        fun buildSafTreeIntent(initialUri: Uri? = null): Intent =
            Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                addFlags(
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or
                        Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                        Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
                )
                if (initialUri != null) {
                    putExtra(DocumentsContract.EXTRA_INITIAL_URI, initialUri)
                }
            }
    }
}
