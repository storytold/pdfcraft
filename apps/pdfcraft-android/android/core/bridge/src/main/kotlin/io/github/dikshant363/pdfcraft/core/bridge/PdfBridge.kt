package io.github.dikshant363.pdfcraft.core.bridge

import io.github.dikshant363.pdfcraft.core.common.AppDispatchers
import io.github.dikshant363.pdfcraft.core.common.JobCancelledException
import io.github.dikshant363.pdfcraft.core.common.JobToken
import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import io.github.dikshant363.pdfcraft.core.model.SessionHandle
import kotlinx.coroutines.withContext

/**
 * Sole isolation boundary around the existing Rust UniFFI engine (`io.github.dikshant363.pdfcraft.core`).
 * Feature and UI modules must NEVER import generated UniFFI classes directly (PC-002 / ADR-002).
 *
 * Existing upstream `apps/pdfcraft-android/src/lib.rs` exports `MobileSession` with:
 * `open`, `close`, `render_page`, `outline`, `links`, `comments`, `attachments`,
 * `widgets`, `word_at`, `find_in_page`, `execute`, `release_memory`.
 */
data class PdfOpenInfo(
    val handle: SessionHandle,
    val pageCount: Int,
    val title: String,
    val encrypted: Boolean,
)

interface PdfBridgeGateway {
    fun open(path: String, password: String?): PdfOpenInfo
    fun close(handle: SessionHandle)
    fun execute(handle: SessionHandle, toolName: String, argsJson: String): String
    fun renderPage(handle: SessionHandle, pageIndex: Int, scale: Float): ByteArray
    fun releaseMemory(handle: SessionHandle)
}

/**
 * Pure Kotlin mapper turning Rust/UniFFI error details and exceptions into typed [PdfCraftError].
 */
object RustErrorMapper {
    fun mapThrowable(t: Throwable): PdfCraftError = when (t) {
        is JobCancelledException -> PdfCraftError.Cancelled(causeDetail = t.message)
        is SecurityException -> PdfCraftError.PermissionDenied("native_file_access", causeDetail = t.message)
        else -> mapMessage(t.message ?: t::class.java.simpleName)
    }

    fun mapMessage(raw: String): PdfCraftError {
        val lower = raw.lowercase()
        return when {
            "password required" in lower || "passwordrequired" in lower ->
                PdfCraftError.PasswordRequired(causeDetail = raw)
            "invalid password" in lower || "invalidpassword" in lower || "wrong password" in lower ->
                PdfCraftError.InvalidPassword(causeDetail = raw)
            "cancelled" in lower || "canceled" in lower ->
                PdfCraftError.Cancelled(causeDetail = raw)
            "unsupported" in lower ->
                PdfCraftError.UnsupportedFormat(mimeOrExt = "unknown", causeDetail = raw)
            "limit" in lower || "too large" in lower || "out of memory" in lower ->
                PdfCraftError.ResourceLimitExceeded(limitName = "native_limit", causeDetail = raw)
            "corrupt" in lower || "malformed" in lower || "invalid pdf" in lower ->
                PdfCraftError.CorruptedInput(causeDetail = raw)
            "permission" in lower ->
                PdfCraftError.PermissionDenied("native_io", causeDetail = raw)
            "no space" in lower || "enospc" in lower ->
                PdfCraftError.InsufficientStorage(requiredBytes = 0L, availableBytes = 0L, causeDetail = raw)
            "panic" in lower ->
                PdfCraftError.NativePanic(causeDetail = raw)
            else ->
                PdfCraftError.IoFailure(causeDetail = raw)
        }
    }
}

/**
 * Thread-safe coroutine facade enforcing PC-002 dispatcher pools and panic-recovery guards.
 */
class PdfEngineFacade(
    private val gateway: PdfBridgeGateway,
    private val dispatchers: AppDispatchers,
) {
    suspend fun open(path: String, password: String? = null, job: JobToken? = null): AppResult<PdfOpenInfo> =
        withContext(dispatchers.commands) {
            runGuarded(job) { gateway.open(path, password) }
        }

    suspend fun close(handle: SessionHandle): AppResult<Unit> =
        withContext(dispatchers.commands) {
            runGuarded(null) { gateway.close(handle) }
        }

    suspend fun executeCommand(
        handle: SessionHandle,
        toolName: String,
        argsJson: String,
        job: JobToken? = null,
    ): AppResult<String> = withContext(dispatchers.commands) {
        runGuarded(job) { gateway.execute(handle, toolName, argsJson) }
    }

    suspend fun renderPage(
        handle: SessionHandle,
        pageIndex: Int,
        scale: Float,
        job: JobToken? = null,
    ): AppResult<ByteArray> = withContext(dispatchers.renders) {
        runGuarded(job) { gateway.renderPage(handle, pageIndex, scale) }
    }

    suspend fun runHeavyTool(
        handle: SessionHandle,
        toolName: String,
        argsJson: String,
        job: JobToken? = null,
    ): AppResult<String> = withContext(dispatchers.heavyWork) {
        runGuarded(job) { gateway.execute(handle, toolName, argsJson) }
    }

    fun releaseMemory(handle: SessionHandle) {
        runCatching { gateway.releaseMemory(handle) }
    }

    private inline fun <T> runGuarded(job: JobToken?, block: () -> T): AppResult<T> = try {
        job?.throwIfCancelled()
        AppResult.Ok(block())
    } catch (t: Throwable) {
        if (t is Error && t !is OutOfMemoryError) throw t
        AppResult.Err(RustErrorMapper.mapThrowable(t))
    }
}
