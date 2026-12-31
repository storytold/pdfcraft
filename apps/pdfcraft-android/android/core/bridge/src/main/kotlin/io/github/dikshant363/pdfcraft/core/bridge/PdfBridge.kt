package io.github.dikshant363.pdfcraft.core.bridge

import io.github.dikshant363.pdfcraft.core.common.AppDispatchers
import io.github.dikshant363.pdfcraft.core.common.JobCancelledException
import io.github.dikshant363.pdfcraft.core.common.JobToken
import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import io.github.dikshant363.pdfcraft.core.model.SessionHandle
import kotlinx.coroutines.withContext
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Sole isolation boundary around the existing Rust UniFFI engine (`io.github.dikshant363.pdfcraft.core`).
 * Feature and UI modules must NEVER import generated UniFFI classes directly (PC-002 / ADR-002).
 *
 * Existing upstream `apps/pdfcraft-android/src/lib.rs` exports `MobileSession` with:
 * `open`, `close`, `render_page`, `outline`, `links`, `comments`, `attachments`,
 * `widgets`, `word_at`, `find_in_page`, `execute`, `release_memory`.
 *
 * PC-007 Hardening:
 * - FFI lifecycle safety: active handle tracking, idempotent `close()`, use-after-close rejection,
 *   concurrent handle cap, and `releaseMemoryAll()` / `closeAll()` memory-pressure hooks.
 * - Pre-FFI input bounds validation (paths, page index, finite/clamped scale, JSON payload cap).
 * - Cooperative cancellation hook forwarded to native `cancelJob(jobId)` with leak-free unregister.
 * - Expanded Rust/UniFFI error mapping covering parser, encryption, signing, depth, and timeout errors.
 * - Android ABI & 16 KB ELF page-size alignment verification contract.
 */
data class PdfOpenInfo(
    val handle: SessionHandle,
    val pageCount: Int,
    val title: String,
    val encrypted: Boolean,
)

data class NativeBuildInfo(
    val abi: String,
    val rustVersion: String,
    val engineVersion: String,
    val elfLoadAlignBytes: Long,
    val panicGuardEnabled: Boolean,
)

data class AbiValidationResult(
    val valid: Boolean,
    val reason: String? = null,
)

object NativeAbiPolicy {
    val DEFAULT_ABIS: Set<String> = setOf("arm64-v8a", "x86_64")
    val OPTIONAL_ABIS: Set<String> = setOf("armeabi-v7a")
    val ALL_SUPPORTED_ABIS: Set<String> = DEFAULT_ABIS + OPTIONAL_ABIS
    const val REQUIRED_PAGE_SIZE_BYTES: Long = 16_384L // Android 15+ (API 35/36) 16 KB alignment

    fun validate(info: NativeBuildInfo): AbiValidationResult {
        if (info.abi !in ALL_SUPPORTED_ABIS) {
            return AbiValidationResult(false, "Unsupported native ABI: ${info.abi}")
        }
        if (info.elfLoadAlignBytes < REQUIRED_PAGE_SIZE_BYTES) {
            return AbiValidationResult(
                false,
                "ELF LOAD segment alignment ${info.elfLoadAlignBytes} is below required 16 KB ($REQUIRED_PAGE_SIZE_BYTES).",
            )
        }
        if (!info.panicGuardEnabled) {
            return AbiValidationResult(false, "Native FFI catch_unwind panic guard must be enabled.")
        }
        return AbiValidationResult(true)
    }
}

object NativeLimits {
    const val MAX_CONCURRENT_SESSIONS: Int = 16
    const val MIN_RENDER_SCALE: Float = 0.1f
    const val MAX_RENDER_SCALE: Float = 8.0f
    const val MAX_ARGS_JSON_BYTES: Int = 4 * 1024 * 1024 // 4 MiB
    const val MAX_TOOL_NAME_LENGTH: Int = 128
}

object NativeInputGuard {
    fun validateOpenPath(path: String): PdfCraftError? {
        if (path.isBlank()) {
            return PdfCraftError.CorruptedInput(causeDetail = "Document path is blank.")
        }
        val lower = path.lowercase()
        if (path.contains('\u0000') || ".." in path || "%2e%2e" in lower || '\\' in path) {
            return PdfCraftError.PermissionDenied("native_file_access", causeDetail = "Rejected unsafe path.")
        }
        return null
    }

    fun validateToolCall(toolName: String, argsJson: String): PdfCraftError? {
        if (toolName.isBlank() || toolName.length > NativeLimits.MAX_TOOL_NAME_LENGTH) {
            return PdfCraftError.CorruptedInput(causeDetail = "Invalid native tool name.")
        }
        if (argsJson.toByteArray(Charsets.UTF_8).size > NativeLimits.MAX_ARGS_JSON_BYTES) {
            return PdfCraftError.ResourceLimitExceeded("args_json_bytes", causeDetail = "Command payload too large.")
        }
        return null
    }

    fun sanitizeScale(scale: Float): Float {
        if (!scale.isFinite()) return 1.0f
        return scale.coerceIn(NativeLimits.MIN_RENDER_SCALE, NativeLimits.MAX_RENDER_SCALE)
    }
}

interface PdfBridgeGateway {
    fun open(path: String, password: String?): PdfOpenInfo
    fun close(handle: SessionHandle)
    fun execute(handle: SessionHandle, toolName: String, argsJson: String): String
    fun renderPage(handle: SessionHandle, pageIndex: Int, scale: Float): ByteArray
    fun releaseMemory(handle: SessionHandle)

    /** Optional PC-007 hook forwarded when a [JobToken] is cancelled mid-operation. */
    fun cancelJob(jobId: Long) {}

    /** Optional PC-007 diagnostic returning compiled native ABI/alignment metadata. */
    fun nativeBuildInfo(): NativeBuildInfo? = null
}

/**
 * Tracks active native [SessionHandle]s to prevent use-after-close, double-close,
 * and unbounded memory growth across document open/close cycles.
 */
class NativeSessionRegistry(
    private val maxSessions: Int = NativeLimits.MAX_CONCURRENT_SESSIONS,
) {
    private val active = ConcurrentHashMap<Long, AtomicBoolean>()

    fun tryRegister(handle: SessionHandle): Boolean {
        if (active.size >= maxSessions && !active.containsKey(handle.value)) {
            return false
        }
        active[handle.value] = AtomicBoolean(true)
        return true
    }

    fun isOpen(handle: SessionHandle): Boolean = active[handle.value]?.get() == true

    /** Marks the handle closed exactly once; returns true only for the caller that should invoke native `close()`. */
    fun markClosed(handle: SessionHandle): Boolean {
        val flag = active.remove(handle.value) ?: return false
        return flag.compareAndSet(true, false)
    }

    fun drainAll(): List<SessionHandle> {
        val drained = mutableListOf<SessionHandle>()
        for (key in active.keys.toList()) {
            val handle = SessionHandle(key)
            if (markClosed(handle)) {
                drained.add(handle)
            }
        }
        return drained
    }

    fun activeHandles(): List<SessionHandle> = active.keys.map { SessionHandle(it) }

    val size: Int get() = active.size
}

/**
 * Pure Kotlin mapper turning Rust/UniFFI error details and exceptions into typed [PdfCraftError].
 */
object RustErrorMapper {
    fun mapThrowable(t: Throwable): PdfCraftError = when (t) {
        is JobCancelledException -> PdfCraftError.Cancelled(causeDetail = t.message)
        is SecurityException -> PdfCraftError.PermissionDenied("native_file_access", causeDetail = t.message)
        is OutOfMemoryError -> PdfCraftError.ResourceLimitExceeded("native_heap", causeDetail = t.message)
        else -> mapMessage(t.message ?: t::class.java.simpleName)
    }

    fun mapMessage(raw: String): PdfCraftError {
        val lower = raw.lowercase()
        return when {
            "password required" in lower || "passwordrequired" in lower || "encrypted" in lower ->
                PdfCraftError.PasswordRequired(causeDetail = raw)
            "invalid password" in lower || "invalidpassword" in lower || "wrong password" in lower ->
                PdfCraftError.InvalidPassword(causeDetail = raw)
            "cancelled" in lower || "canceled" in lower || "aborted" in lower ->
                PdfCraftError.Cancelled(causeDetail = raw)
            "unsupported" in lower || "not implemented" in lower ->
                PdfCraftError.UnsupportedFormat(mimeOrExt = "unknown", causeDetail = raw)
            "timeout" in lower || "deadline" in lower ->
                PdfCraftError.ResourceLimitExceeded(limitName = "native_timeout", causeDetail = raw)
            "limit" in lower || "too large" in lower || "depth" in lower || "out of memory" in lower ->
                PdfCraftError.ResourceLimitExceeded(limitName = "native_limit", causeDetail = raw)
            "corrupt" in lower || "malformed" in lower || "invalid pdf" in lower ||
                "xref" in lower || "unexpected eof" in lower || "truncated" in lower ||
                "invalid page" in lower || "object stream" in lower || "bad header" in lower ->
                PdfCraftError.CorruptedInput(causeDetail = raw)
            "permission" in lower ->
                PdfCraftError.PermissionDenied("native_io", causeDetail = raw)
            "no space" in lower || "enospc" in lower ->
                PdfCraftError.InsufficientStorage(requiredBytes = 0L, availableBytes = 0L, causeDetail = raw)
            "panic" in lower || "unwind" in lower ->
                PdfCraftError.NativePanic(causeDetail = raw)
            else ->
                PdfCraftError.IoFailure(causeDetail = raw)
        }
    }
}

/**
 * Thread-safe coroutine facade enforcing PC-002 dispatcher pools, PC-007 FFI lifecycle safety,
 * input bounds validation, cooperative cancellation forwarding, and panic-recovery guards.
 */
class PdfEngineFacade(
    private val gateway: PdfBridgeGateway,
    private val dispatchers: AppDispatchers,
    private val sessions: NativeSessionRegistry = NativeSessionRegistry(),
) {
    val activeSessionCount: Int get() = sessions.size

    fun verifyNativeBuild(): AbiValidationResult {
        val info = gateway.nativeBuildInfo()
            ?: return AbiValidationResult(true, "Native build metadata not reported by gateway.")
        return NativeAbiPolicy.validate(info)
    }

    suspend fun open(path: String, password: String? = null, job: JobToken? = null): AppResult<PdfOpenInfo> =
        withContext(dispatchers.commands) {
            NativeInputGuard.validateOpenPath(path)?.let { return@withContext AppResult.Err(it) }
            if (sessions.size >= NativeLimits.MAX_CONCURRENT_SESSIONS) {
                return@withContext AppResult.Err(
                    PdfCraftError.ResourceLimitExceeded(
                        "max_concurrent_sessions",
                        causeDetail = "Too many open PDF sessions (${sessions.size}).",
                    ),
                )
            }
            val result = runGuarded(job) { gateway.open(path, password) }
            if (result is AppResult.Ok) {
                if (!sessions.tryRegister(result.value.handle)) {
                    runCatching { gateway.close(result.value.handle) }
                    return@withContext AppResult.Err(
                        PdfCraftError.ResourceLimitExceeded(
                            "max_concurrent_sessions",
                            causeDetail = "Could not register native PDF session handle.",
                        ),
                    )
                }
            }
            result
        }

    suspend fun close(handle: SessionHandle): AppResult<Unit> =
        withContext(dispatchers.commands) {
            if (!sessions.markClosed(handle)) {
                return@withContext AppResult.Ok(Unit) // Idempotent double-close protection
            }
            runGuarded(null) { gateway.close(handle) }
        }

    suspend fun closeAll(): AppResult<Unit> =
        withContext(dispatchers.commands) {
            var firstErr: PdfCraftError? = null
            for (handle in sessions.drainAll()) {
                val res = runGuarded(null) { gateway.close(handle) }
                if (res is AppResult.Err && firstErr == null) {
                    firstErr = res.error
                }
            }
            if (firstErr != null) AppResult.Err(firstErr) else AppResult.Ok(Unit)
        }

    suspend fun executeCommand(
        handle: SessionHandle,
        toolName: String,
        argsJson: String,
        job: JobToken? = null,
    ): AppResult<String> = withContext(dispatchers.commands) {
        if (!sessions.isOpen(handle)) {
            return@withContext AppResult.Err(
                PdfCraftError.CorruptedInput(causeDetail = "PDF session ${handle.value} is closed."),
            )
        }
        NativeInputGuard.validateToolCall(toolName, argsJson)?.let { return@withContext AppResult.Err(it) }
        runGuarded(job) { gateway.execute(handle, toolName, argsJson) }
    }

    suspend fun renderPage(
        handle: SessionHandle,
        pageIndex: Int,
        scale: Float,
        job: JobToken? = null,
    ): AppResult<ByteArray> = withContext(dispatchers.renders) {
        if (!sessions.isOpen(handle)) {
            return@withContext AppResult.Err(
                PdfCraftError.CorruptedInput(causeDetail = "PDF session ${handle.value} is closed."),
            )
        }
        if (pageIndex < 0) {
            return@withContext AppResult.Err(
                PdfCraftError.CorruptedInput(causeDetail = "Negative page index $pageIndex rejected."),
            )
        }
        val safeScale = NativeInputGuard.sanitizeScale(scale)
        runGuarded(job) { gateway.renderPage(handle, pageIndex, safeScale) }
    }

    suspend fun runHeavyTool(
        handle: SessionHandle,
        toolName: String,
        argsJson: String,
        job: JobToken? = null,
    ): AppResult<String> = withContext(dispatchers.heavyWork) {
        if (!sessions.isOpen(handle)) {
            return@withContext AppResult.Err(
                PdfCraftError.CorruptedInput(causeDetail = "PDF session ${handle.value} is closed."),
            )
        }
        NativeInputGuard.validateToolCall(toolName, argsJson)?.let { return@withContext AppResult.Err(it) }
        runGuarded(job) { gateway.execute(handle, toolName, argsJson) }
    }

    fun releaseMemory(handle: SessionHandle) {
        if (sessions.isOpen(handle)) {
            runCatching { gateway.releaseMemory(handle) }
        }
    }

    /** Hook for Android `ComponentCallbacks2.onTrimMemory` to drop native renderer caches safely. */
    fun releaseMemoryAll() {
        for (handle in sessions.activeHandles()) {
            runCatching { gateway.releaseMemory(handle) }
        }
    }

    private inline fun <T> runGuarded(job: JobToken?, block: () -> T): AppResult<T> {
        val unregister = job?.onCancel {
            runCatching { gateway.cancelJob(job.id.value) }
        }
        return try {
            job?.throwIfCancelled()
            AppResult.Ok(block())
        } catch (t: Throwable) {
            if (t is Error && t !is OutOfMemoryError) throw t
            AppResult.Err(RustErrorMapper.mapThrowable(t))
        } finally {
            unregister?.invoke()
        }
    }
}
