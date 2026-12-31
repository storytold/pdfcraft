package io.github.dikshant363.pdfcraft.core.storage

import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import io.github.dikshant363.pdfcraft.core.common.JobToken
import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.model.DocumentFormat
import io.github.dikshant363.pdfcraft.core.model.DocumentKey
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import io.github.dikshant363.pdfcraft.core.security.PathGuard
import io.github.dikshant363.pdfcraft.core.security.Sha256Hasher
import java.io.File
import java.io.FileOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

data class SafDocumentMetadata(
    val uri: Uri,
    val displayName: String,
    val mimeType: String?,
    val sizeBytes: Long?,
    val detectedFormat: DocumentFormat?,
    val canWrite: Boolean,
)

data class IngestedDocument(
    val key: DocumentKey,
    val localFile: File,
    val byteLength: Long,
    val metadata: SafDocumentMetadata,
)

/**
 * Pure Kotlin helper shared across SAF sync and conflict-copy save flows.
 */
object StorageNaming {
    fun buildConflictCopyName(
        displayName: String,
        timestampMs: Long,
        deviceTag: String = "android",
    ): String {
        val safeDevice = deviceTag.filter { it.isLetterOrDigit() || it == '_' || it == '-' }
            .take(16)
            .ifEmpty { "device" }
        val fmt = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).apply {
            timeZone = TimeZone.getTimeZone("UTC")
        }
        val stamp = fmt.format(Date(timestampMs))
        val dot = displayName.lastIndexOf('.')
        return if (dot > 0 && dot < displayName.length - 1) {
            "${displayName.substring(0, dot)} (conflict $stamp $safeDevice)${displayName.substring(dot)}"
        } else {
            "$displayName (conflict $stamp $safeDevice)"
        }
    }
}

/**
 * Android Storage Access Framework (SAF) manager.
 * Zero broad storage permissions (`MANAGE_EXTERNAL_STORAGE` is never requested).
 * Streams files atomically via `.part` temp files and computes SHA-256 `DocumentKey`.
 */
class SafStorageManager(
    private val contentResolver: ContentResolver,
    private val workspaceDir: File,
    private val pathGuard: PathGuard = PathGuard(),
    private val maxIngestBytes: Long = 250L * 1024L * 1024L,
) {
    fun takePersistableReadWrite(uri: Uri, requestWrite: Boolean): AppResult<Boolean> = try {
        val readFlag = Intent.FLAG_GRANT_READ_URI_PERMISSION
        val flags = if (requestWrite) readFlag or Intent.FLAG_GRANT_WRITE_URI_PERMISSION else readFlag
        contentResolver.takePersistableUriPermission(uri, flags)
        AppResult.Ok(true)
    } catch (_: SecurityException) {
        // Fallback to read-only if provider denies persistable write access.
        if (requestWrite) {
            runCatching {
                contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }.fold(
                onSuccess = { AppResult.Ok(false) },
                onFailure = { AppResult.Err(PdfCraftError.PermissionDenied("saf_read")) },
            )
        } else {
            AppResult.Err(PdfCraftError.PermissionDenied("saf_read"))
        }
    }

    fun releasePersistable(uri: Uri, hadWrite: Boolean) {
        val flags = if (hadWrite) {
            Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        } else {
            Intent.FLAG_GRANT_READ_URI_PERMISSION
        }
        runCatching { contentResolver.releasePersistableUriPermission(uri, flags) }
    }

    fun queryMetadata(uri: Uri): AppResult<SafDocumentMetadata> = try {
        var displayName = "document"
        var sizeBytes: Long? = null
        contentResolver.query(
            uri,
            arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
            null,
            null,
            null,
        )?.use { cursor ->
            if (cursor.moveToFirst()) {
                val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIdx >= 0 && !cursor.isNull(nameIdx)) {
                    displayName = pathGuard.sanitizeFileName(cursor.getString(nameIdx))
                }
                val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                    sizeBytes = cursor.getLong(sizeIdx).takeIf { it >= 0L }
                }
            }
        }
        val mime = contentResolver.getType(uri)
        val canWrite = contentResolver.persistedUriPermissions.any {
            it.uri == uri && it.isWritePermission
        }
        AppResult.Ok(
            SafDocumentMetadata(
                uri = uri,
                displayName = displayName,
                mimeType = mime,
                sizeBytes = sizeBytes,
                detectedFormat = DocumentFormat.fromMimeOrExtension(mime, displayName),
                canWrite = canWrite,
            )
        )
    } catch (e: SecurityException) {
        AppResult.Err(PdfCraftError.PermissionDenied("saf_query", causeDetail = e.message))
    } catch (e: Exception) {
        AppResult.Err(PdfCraftError.IoFailure(causeDetail = e.message))
    }

    /**
     * Streams a SAF URI into app-private confined storage atomically (`.part` → rename),
     * computing its canonical SHA-256 `DocumentKey` while enforcing [maxIngestBytes] and [job].
     */
    fun ingestToWorkspace(uri: Uri, job: JobToken? = null): AppResult<IngestedDocument> {
        val metaResult = queryMetadata(uri)
        val meta = when (metaResult) {
            is AppResult.Ok -> metaResult.value
            is AppResult.Err -> return metaResult
        }
        if (meta.sizeBytes != null && meta.sizeBytes > maxIngestBytes) {
            return AppResult.Err(
                PdfCraftError.ResourceLimitExceeded(
                    limitName = "max_ingest_bytes",
                    causeDetail = "${meta.sizeBytes} exceeds $maxIngestBytes bytes.",
                )
            )
        }
        if (!workspaceDir.exists() && !workspaceDir.mkdirs()) {
            return AppResult.Err(PdfCraftError.IoFailure(causeDetail = "Unable to create workspace directory."))
        }
        val partFile = File(workspaceDir, "${System.nanoTime()}-${meta.displayName}.part")
        val checkedPart = when (val guard = pathGuard.requireInside(workspaceDir, partFile)) {
            is AppResult.Ok -> guard.value
            is AppResult.Err -> return guard
        }

        return try {
            val stream = contentResolver.openInputStream(uri)
                ?: return AppResult.Err(PdfCraftError.IoFailure(causeDetail = "ContentResolver returned null InputStream."))
            var totalBytes = 0L
            stream.use { input ->
                FileOutputStream(checkedPart).use { output ->
                    val buffer = ByteArray(64 * 1024)
                    while (true) {
                        job?.throwIfCancelled()
                        val read = input.read(buffer)
                        if (read <= 0) break
                        totalBytes += read
                        if (totalBytes > maxIngestBytes) {
                            checkedPart.delete()
                            return AppResult.Err(
                                PdfCraftError.ResourceLimitExceeded(
                                    limitName = "max_ingest_bytes",
                                    causeDetail = "Stream exceeded $maxIngestBytes bytes.",
                                )
                            )
                        }
                        output.write(buffer, 0, read)
                    }
                    output.fd.sync()
                }
            }
            val key = checkedPart.inputStream().use { Sha256Hasher.digestStream(it) }
            val ext = meta.detectedFormat?.extension ?: "bin"
            val finalFile = File(workspaceDir, "${key.contentSha256}.$ext")
            val checkedFinal = when (val guard = pathGuard.requireInside(workspaceDir, finalFile)) {
                is AppResult.Ok -> guard.value
                is AppResult.Err -> {
                    checkedPart.delete()
                    return guard
                }
            }
            if (checkedFinal.exists()) {
                checkedPart.delete()
            } else if (!checkedPart.renameTo(checkedFinal)) {
                checkedPart.copyTo(checkedFinal, overwrite = false)
                checkedPart.delete()
            }
            AppResult.Ok(
                IngestedDocument(
                    key = key,
                    localFile = checkedFinal,
                    byteLength = totalBytes,
                    metadata = meta,
                )
            )
        } catch (e: io.github.dikshant363.pdfcraft.core.common.JobCancelledException) {
            checkedPart.delete()
            AppResult.Err(PdfCraftError.Cancelled(causeDetail = e.message))
        } catch (e: SecurityException) {
            checkedPart.delete()
            AppResult.Err(PdfCraftError.PermissionDenied("saf_read", causeDetail = e.message))
        } catch (e: Exception) {
            checkedPart.delete()
            AppResult.Err(PdfCraftError.IoFailure(causeDetail = e.message))
        }
    }

    /**
     * Writes bytes from [sourceFile] back to a SAF target URI atomically with cancellation support.
     */
    fun writeToUri(targetUri: Uri, sourceFile: File, job: JobToken? = null): AppResult<Long> = try {
        val output = contentResolver.openOutputStream(targetUri, "wt")
            ?: return AppResult.Err(PdfCraftError.PermissionDenied("saf_write", causeDetail = "OutputStream was null."))
        var written = 0L
        output.use { out ->
            sourceFile.inputStream().use { input ->
                val buffer = ByteArray(64 * 1024)
                while (true) {
                    job?.throwIfCancelled()
                    val read = input.read(buffer)
                    if (read <= 0) break
                    out.write(buffer, 0, read)
                    written += read
                }
                out.flush()
            }
        }
        AppResult.Ok(written)
    } catch (e: io.github.dikshant363.pdfcraft.core.common.JobCancelledException) {
        AppResult.Err(PdfCraftError.Cancelled(causeDetail = e.message))
    } catch (e: SecurityException) {
        AppResult.Err(PdfCraftError.PermissionDenied("saf_write", causeDetail = e.message))
    } catch (e: Exception) {
        AppResult.Err(PdfCraftError.IoFailure(causeDetail = e.message))
    }
}
