package io.github.dikshant363.pdfcraft.core.security

import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.model.DocumentKey
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import java.io.File
import java.io.InputStream
import java.io.RandomAccessFile
import java.net.URI
import java.security.MessageDigest
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

/**
 * Canonical path confinement guard fixing PC-001 findings in `DocumentFiles.kt:37`
 * and `DigitalIds.kt:60` (requires `File.separator` boundary check to block sibling prefix escapes).
 */
class PathGuard {
    fun requireInside(root: File, candidate: File): AppResult<File> = try {
        val canonicalRoot = root.canonicalFile
        val canonicalCandidate = candidate.canonicalFile
        val rootPath = canonicalRoot.path
        val candidatePath = canonicalCandidate.path
        val inside = candidatePath == rootPath || candidatePath.startsWith(rootPath + File.separator)
        if (inside) {
            AppResult.Ok(canonicalCandidate)
        } else {
            AppResult.Err(
                PdfCraftError.PermissionDenied(
                    permission = "path_traversal_blocked",
                    causeDetail = "Candidate escapes allowed directory boundary.",
                )
            )
        }
    } catch (e: Exception) {
        AppResult.Err(PdfCraftError.IoFailure(causeDetail = e.message))
    }

    fun sanitizeFileName(rawName: String, fallback: String = "document"): String {
        val stripped = rawName
            .substringAfterLast('/')
            .substringAfterLast('\\')
            .replace(Regex("""[<>:"/\\|?*\u0000-\u001f]"""), "_")
            .replace("..", "_")
            .trim()
        return stripped.take(160).ifEmpty { fallback }
    }
}

/**
 * Explicit external link allowlist addressing PC-001 finding in `AppViewModel.kt:471-488`.
 * Blocks dangerous schemes (`intent:`, `file:`, `content:`, `javascript:`, `data:`).
 */
class LinkRouter(
    private val allowedExternalSchemes: Set<String> = DEFAULT_ALLOWED_SCHEMES,
) {
    sealed interface Decision {
        data class ConfirmWithUser(val normalizedUri: String, val scheme: String) : Decision
        data class Blocked(val scheme: String, val reason: String) : Decision
    }

    fun classify(rawUri: String): Decision {
        val trimmed = rawUri.trim()
        if (trimmed.isEmpty()) return Decision.Blocked(scheme = "", reason = "Empty URI.")
        val parsed = try {
            URI(trimmed)
        } catch (_: Exception) {
            return Decision.Blocked(scheme = "invalid", reason = "Malformed URI syntax.")
        }
        val scheme = parsed.scheme?.lowercase() ?: ""
        if (scheme !in allowedExternalSchemes) {
            return Decision.Blocked(scheme = scheme, reason = "Scheme \"$scheme\" is not allowed.")
        }
        return Decision.ConfirmWithUser(normalizedUri = trimmed, scheme = scheme)
    }

    companion object {
        val DEFAULT_ALLOWED_SCHEMES = setOf("http", "https", "mailto", "tel")
    }
}

/**
 * Confined temporary file vault for sensitive staging artifacts (e.g., decrypted print copies).
 * Addresses PC-001 `unlockedCopy` temp-file leak by tracking ownership, overwriting sensitive
 * bytes before deletion, and sweeping stale orphans on startup.
 */
class TempFileVault(
    private val cacheRoot: File,
    private val pathGuard: PathGuard = PathGuard(),
) {
    private val vaultDir: File = File(cacheRoot, "pdfcraft_vault")
    private val active = ConcurrentHashMap<String, Entry>()

    data class Entry(
        val file: File,
        val sensitive: Boolean,
        val sessionTag: String?,
        val createdAtMs: Long,
    )

    fun createTemp(
        prefix: String,
        extension: String,
        sensitive: Boolean,
        sessionTag: String? = null,
    ): AppResult<File> {
        if (!vaultDir.exists() && !vaultDir.mkdirs()) {
            return AppResult.Err(PdfCraftError.IoFailure(causeDetail = "Could not create temp vault directory."))
        }
        val safePrefix = pathGuard.sanitizeFileName(prefix, fallback = "tmp")
        val safeExt = extension.filter { it.isLetterOrDigit() }.lowercase().ifEmpty { "bin" }
        val candidate = File(vaultDir, "${safePrefix}-${UUID.randomUUID()}.$safeExt")
        return when (val checked = pathGuard.requireInside(vaultDir, candidate)) {
            is AppResult.Ok -> {
                active[checked.value.absolutePath] = Entry(
                    file = checked.value,
                    sensitive = sensitive,
                    sessionTag = sessionTag,
                    createdAtMs = System.currentTimeMillis(),
                )
                checked
            }
            is AppResult.Err -> checked
        }
    }

    fun release(file: File): Boolean {
        val entry = active.remove(file.absolutePath)
        val target = entry?.file ?: file
        if (pathGuard.requireInside(vaultDir, target) !is AppResult.Ok) return false
        if (entry?.sensitive == true && target.exists() && target.isFile) {
            scrubFile(target)
        }
        return !target.exists() || target.delete()
    }

    fun releaseAllForSession(sessionTag: String): Int {
        var count = 0
        val matches = active.values.filter { it.sessionTag == sessionTag }
        for (entry in matches) {
            if (release(entry.file)) count++
        }
        return count
    }

    fun sweepOrphans(maxAgeMs: Long = 60L * 60L * 1000L, nowMs: Long = System.currentTimeMillis()): Int {
        if (!vaultDir.exists()) return 0
        var removed = 0
        val children = vaultDir.listFiles() ?: return 0
        for (child in children) {
            val tracked = active[child.absolutePath]
            val age = nowMs - (tracked?.createdAtMs ?: child.lastModified())
            if (age >= maxAgeMs && release(child)) {
                removed++
            }
        }
        return removed
    }

    private fun scrubFile(file: File) {
        runCatching {
            val length = file.length()
            if (length <= 0L) return
            val zeros = ByteArray(minOf(length, 64L * 1024L).toInt())
            RandomAccessFile(file, "rw").use { raf ->
                var remaining = length
                while (remaining > 0L) {
                    val chunk = minOf(remaining, zeros.size.toLong()).toInt()
                    raf.write(zeros, 0, chunk)
                    remaining -= chunk
                }
                raf.fd.sync()
            }
        }
    }
}

/**
 * Streaming SHA-256 digester used for canonical `DocumentKey` identity
 * (replaces legacy `SHA-1` thumbnail keys in `LocalFiles.kt:194`).
 */
object Sha256Hasher {
    fun digestStream(input: InputStream, bufferSize: Int = 64 * 1024): DocumentKey {
        val md = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(bufferSize)
        while (true) {
            val read = input.read(buffer)
            if (read <= 0) break
            md.update(buffer, 0, read)
        }
        return DocumentKey(md.digest().toHexLower())
    }

    fun digestBytes(bytes: ByteArray): DocumentKey {
        val md = MessageDigest.getInstance("SHA-256")
        return DocumentKey(md.digest(bytes).toHexLower())
    }

    private fun ByteArray.toHexLower(): String {
        val hex = "0123456789abcdef"
        val out = CharArray(size * 2)
        for (i in indices) {
            val v = this[i].toInt() and 0xff
            out[i * 2] = hex[v ushr 4]
            out[i * 2 + 1] = hex[v and 0x0f]
        }
        return String(out)
    }
}
