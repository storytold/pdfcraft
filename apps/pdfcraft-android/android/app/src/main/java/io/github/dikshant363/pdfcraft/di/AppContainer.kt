package io.github.dikshant363.pdfcraft.di

import android.content.Context
import io.github.dikshant363.pdfcraft.core.bridge.PdfBridgeGateway
import io.github.dikshant363.pdfcraft.core.bridge.PdfEngineFacade
import io.github.dikshant363.pdfcraft.core.common.AppDispatchers
import io.github.dikshant363.pdfcraft.core.common.BackgroundTaskScheduler
import io.github.dikshant363.pdfcraft.core.common.DefaultAppDispatchers
import io.github.dikshant363.pdfcraft.core.database.InMemoryPreferencesRepository
import io.github.dikshant363.pdfcraft.core.database.PdfCraftDatabase
import io.github.dikshant363.pdfcraft.core.database.PreferencesRepository
import io.github.dikshant363.pdfcraft.core.security.LinkRouter
import io.github.dikshant363.pdfcraft.core.security.PathGuard
import io.github.dikshant363.pdfcraft.core.security.TempFileVault
import io.github.dikshant363.pdfcraft.core.storage.SafStorageManager
import io.github.dikshant363.pdfcraft.work.WorkManagerTaskScheduler
import java.io.File

/**
 * Manual constructor-based Dependency Injection container aligned with existing
 * `PdfcraftApplication` — zero Hilt/Koin/Dagger dependency bloat or reflection overhead.
 *
 * Swap implementations directly in unit/instrumentation tests via a fake [AppContainer].
 */
interface AppContainer {
    val dispatchers: AppDispatchers
    val pathGuard: PathGuard
    val linkRouter: LinkRouter
    val tempFileVault: TempFileVault
    val safStorage: SafStorageManager
    val database: PdfCraftDatabase
    val preferences: PreferencesRepository
    val pdfEngine: PdfEngineFacade
    val taskScheduler: BackgroundTaskScheduler
}

class DefaultAppContainer(
    context: Context,
    pdfGateway: PdfBridgeGateway,
    override val preferences: PreferencesRepository = InMemoryPreferencesRepository(),
) : AppContainer {
    private val appContext = context.applicationContext

    override val dispatchers: AppDispatchers = DefaultAppDispatchers()
    override val pathGuard: PathGuard = PathGuard()
    override val linkRouter: LinkRouter = LinkRouter()
    override val tempFileVault: TempFileVault = TempFileVault(appContext.cacheDir, pathGuard)
    override val safStorage: SafStorageManager = SafStorageManager(
        contentResolver = appContext.contentResolver,
        workspaceDir = File(appContext.filesDir, "workspace"),
        pathGuard = pathGuard,
    )
    override val database: PdfCraftDatabase by lazy { PdfCraftDatabase.create(appContext) }
    override val pdfEngine: PdfEngineFacade = PdfEngineFacade(pdfGateway, dispatchers)
    override val taskScheduler: BackgroundTaskScheduler = WorkManagerTaskScheduler(appContext)
}
