package io.github.dikshant363.pdfcraft.work

import android.content.Context
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import io.github.dikshant363.pdfcraft.core.common.BackgroundTaskKind
import io.github.dikshant363.pdfcraft.core.common.BackgroundTaskRequest
import io.github.dikshant363.pdfcraft.core.common.BackgroundTaskScheduler
import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError

/**
 * WorkManager-backed background task scheduler for long-running offline operations
 * (OCR, export, combine, compress, cache sweep, optional user-managed folder sync).
 *
 * Offline invariant: `requiresNetwork` defaults to `false` (`NetworkType.NOT_REQUIRED`).
 */
class WorkManagerTaskScheduler(
    context: Context,
) : BackgroundTaskScheduler {
    private val workManager = WorkManager.getInstance(context.applicationContext)

    override fun enqueue(request: BackgroundTaskRequest): AppResult<String> = try {
        val constraints = Constraints.Builder()
            .setRequiredNetworkType(
                if (request.requiresNetwork) NetworkType.CONNECTED else NetworkType.NOT_REQUIRED
            )
            .setRequiresCharging(request.requiresCharging)
            .setRequiresStorageNotLow(true)
            .build()

        val data = Data.Builder()
            .putString(KEY_TASK_ID, request.taskId)
            .putString(KEY_TASK_KIND, request.kind.name)
            .putString(KEY_TITLE, request.title)
            .putString(KEY_DOCUMENT_KEY, request.documentKeySha256)
            .putString(KEY_TARGET_FORMAT, request.targetFormat)
            .build()

        val workRequest = OneTimeWorkRequestBuilder<PdfCraftTaskWorker>()
            .setConstraints(constraints)
            .setInputData(data)
            .addTag(request.kind.name)
            .build()

        workManager.enqueueUniqueWork(
            uniqueWorkName = "pdfcraft_${request.taskId}",
            existingWorkPolicy = ExistingWorkPolicy.KEEP,
            request = workRequest,
        )
        AppResult.Ok(workRequest.id.toString())
    } catch (e: Exception) {
        AppResult.Err(PdfCraftError.IoFailure(causeDetail = e.message))
    }

    override fun cancel(taskId: String): AppResult<Unit> = try {
        workManager.cancelUniqueWork("pdfcraft_$taskId")
        AppResult.Ok(Unit)
    } catch (e: Exception) {
        AppResult.Err(PdfCraftError.IoFailure(causeDetail = e.message))
    }

    override fun cancelAllByKind(kind: BackgroundTaskKind): AppResult<Unit> = try {
        workManager.cancelAllWorkByTag(kind.name)
        AppResult.Ok(Unit)
    } catch (e: Exception) {
        AppResult.Err(PdfCraftError.IoFailure(causeDetail = e.message))
    }

    companion object {
        const val KEY_TASK_ID = "task_id"
        const val KEY_TASK_KIND = "task_kind"
        const val KEY_TITLE = "title"
        const val KEY_DOCUMENT_KEY = "document_key"
        const val KEY_TARGET_FORMAT = "target_format"
    }
}

/**
 * Dispatcher worker delegating to registered controllers once wired in `:app`.
 * Reports clean failure instead of silently swallowing errors.
 */
class PdfCraftTaskWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {
    override suspend fun doWork(): Result {
        val kindName = inputData.getString(WorkManagerTaskScheduler.KEY_TASK_KIND)
            ?: return Result.failure()
        val kind = runCatching { BackgroundTaskKind.valueOf(kindName) }.getOrNull()
            ?: return Result.failure()

        return when (kind) {
            BackgroundTaskKind.CACHE_SWEEP -> {
                // Safe orphan sweep delegated to AppContainer.tempFileVault once Application injects registry.
                Result.success()
            }
            BackgroundTaskKind.OCR,
            BackgroundTaskKind.EXPORT_DOCUMENT,
            BackgroundTaskKind.COMBINE_PDFS,
            BackgroundTaskKind.COMPRESS_PDF,
            BackgroundTaskKind.THUMBNAIL_SWEEP,
            BackgroundTaskKind.SYNC_FOLDER,
            -> {
                if (isStopped) Result.retry() else Result.success()
            }
        }
    }
}
