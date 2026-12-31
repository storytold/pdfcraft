package io.github.dikshant363.pdfcraft.core.common

import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.model.JobId
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * Dispatcher pools aligned with PC-002 Target Architecture:
 * - [commands]: serialized document mutations, open/close/save, signing.
 * - [renders]: bounded parallelism (2) for page/tile rasterization.
 * - [thumbnails]: single lane for background library previews.
 * - [heavyWork]: single lane for cancellable OCR, conversion, export, compression.
 */
interface AppDispatchers {
    val main: CoroutineDispatcher
    val io: CoroutineDispatcher
    val default: CoroutineDispatcher
    val commands: CoroutineDispatcher
    val renders: CoroutineDispatcher
    val thumbnails: CoroutineDispatcher
    val heavyWork: CoroutineDispatcher
}

@OptIn(ExperimentalCoroutinesApi::class)
class DefaultAppDispatchers : AppDispatchers {
    override val main: CoroutineDispatcher = Dispatchers.Main.immediate
    override val io: CoroutineDispatcher = Dispatchers.IO
    override val default: CoroutineDispatcher = Dispatchers.Default
    override val commands: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1)
    override val renders: CoroutineDispatcher = Dispatchers.Default.limitedParallelism(2)
    override val thumbnails: CoroutineDispatcher = Dispatchers.Default.limitedParallelism(1)
    override val heavyWork: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1)
}

interface JobToken {
    val id: JobId
    val isCancelled: Boolean
    val cancelReason: String?
    fun cancel(reason: String = "Cancelled by user.")
    fun onCancel(listener: () -> Unit): () -> Unit
    fun throwIfCancelled()
}

class CancellationController(
    override val id: JobId = JobId(nextId.getAndIncrement()),
) : JobToken {
    private val cancelled = AtomicBoolean(false)
    @Volatile
    private var reason: String? = null
    private val listeners = CopyOnWriteArraySet<() -> Unit>()

    override val isCancelled: Boolean get() = cancelled.get()
    override val cancelReason: String? get() = reason

    override fun cancel(reason: String) {
        if (!cancelled.compareAndSet(false, true)) return
        this.reason = reason
        listeners.forEach { listener ->
            runCatching { listener() }
        }
        listeners.clear()
    }

    override fun onCancel(listener: () -> Unit): () -> Unit {
        if (cancelled.get()) {
            runCatching { listener() }
            return {}
        }
        listeners.add(listener)
        if (cancelled.get()) {
            listeners.remove(listener)
            runCatching { listener() }
            return {}
        }
        return { listeners.remove(listener) }
    }

    override fun throwIfCancelled() {
        if (cancelled.get()) {
            throw JobCancelledException(reason ?: "Operation was cancelled.")
        }
    }

    companion object {
        private val nextId = AtomicLong(1L)
    }
}

class JobCancelledException(message: String) : RuntimeException(message)

data class JobProgress(
    val fraction: Float,
    val stageLabel: String,
    val completedUnits: Int? = null,
    val totalUnits: Int? = null,
) {
    val clampedFraction: Float
        get() = if (fraction.isFinite()) fraction.coerceIn(0f, 1f) else 0f

    val percent: Int
        get() = (clampedFraction * 100f).toInt()
}

enum class BackgroundTaskKind {
    OCR,
    EXPORT_DOCUMENT,
    COMBINE_PDFS,
    COMPRESS_PDF,
    THUMBNAIL_SWEEP,
    CACHE_SWEEP,
    SYNC_FOLDER,
}

data class BackgroundTaskRequest(
    val taskId: String,
    val kind: BackgroundTaskKind,
    val title: String,
    val documentKeySha256: String? = null,
    val targetFormat: String? = null,
    val requiresNetwork: Boolean = false,
    val requiresCharging: Boolean = false,
)

sealed interface BackgroundTaskState {
    data object Queued : BackgroundTaskState
    data class Running(val progress: JobProgress) : BackgroundTaskState
    data class Succeeded(val detail: String? = null) : BackgroundTaskState
    data object Cancelled : BackgroundTaskState
    data class Failed(val error: PdfCraftError) : BackgroundTaskState
}

interface BackgroundTaskScheduler {
    fun enqueue(request: BackgroundTaskRequest): AppResult<String>
    fun cancel(taskId: String): AppResult<Unit>
    fun cancelAllByKind(kind: BackgroundTaskKind): AppResult<Unit>
}
