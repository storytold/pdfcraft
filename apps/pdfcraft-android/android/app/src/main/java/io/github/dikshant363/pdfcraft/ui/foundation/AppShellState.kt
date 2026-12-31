package io.github.dikshant363.pdfcraft.ui.foundation

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import io.github.dikshant363.pdfcraft.core.common.BackgroundTaskKind
import io.github.dikshant363.pdfcraft.core.common.BackgroundTaskRequest
import io.github.dikshant363.pdfcraft.core.common.BackgroundTaskScheduler
import io.github.dikshant363.pdfcraft.core.common.CancellationController
import io.github.dikshant363.pdfcraft.core.common.JobProgress
import io.github.dikshant363.pdfcraft.core.database.PreferencesRepository
import io.github.dikshant363.pdfcraft.core.model.AppResult
import io.github.dikshant363.pdfcraft.core.model.DocumentFormat
import io.github.dikshant363.pdfcraft.core.model.DocumentKey
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import io.github.dikshant363.pdfcraft.core.model.ThemeMode
import io.github.dikshant363.pdfcraft.core.security.LinkRouter
import io.github.dikshant363.pdfcraft.navigation.AppRoute
import io.github.dikshant363.pdfcraft.navigation.NavigationController
import io.github.dikshant363.pdfcraft.navigation.NavigationState
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class ActiveJobUi(
    val id: String,
    val title: String,
    val progress: JobProgress,
)

data class AppShellUiState(
    val navigation: NavigationState = NavigationState(),
    val themeMode: ThemeMode = ThemeMode.SYSTEM,
    val useDynamicColor: Boolean = false,
    val activeError: PdfCraftError? = null,
    val activeJob: ActiveJobUi? = null,
    val inspectorOpen: Boolean = false,
)

sealed interface AppShellIntent {
    data class SelectTab(val tabId: String) : AppShellIntent
    data class OpenDocument(
        val key: DocumentKey,
        val displayName: String,
        val format: DocumentFormat,
        val sourceUri: String?,
        val initialPage: Int = 0,
    ) : AppShellIntent
    data object OpenSettings : AppShellIntent
    data object NavigateBack : AppShellIntent
    data class SetThemeMode(val mode: ThemeMode) : AppShellIntent
    data class SetDynamicColor(val enabled: Boolean) : AppShellIntent
    data class ToggleInspector(val open: Boolean) : AppShellIntent
    data class OpenExternalLink(val rawUri: String) : AppShellIntent
    data class EnqueueTask(val request: BackgroundTaskRequest) : AppShellIntent
    data object CancelActiveJob : AppShellIntent
    data class ReportError(val error: PdfCraftError) : AppShellIntent
    data object DismissError : AppShellIntent
}

sealed interface AppShellEffect {
    data class ShowExternalLinkConfirmation(val uri: String, val scheme: String) : AppShellEffect
    data class ShowSnackbar(val message: String) : AppShellEffect
    data object LaunchSafOpenPicker : AppShellEffect
}

/**
 * Thin UDF root ViewModel orchestrating navigation, theme preferences, errors,
 * link allowlist checks, and cancellable background jobs via `StateFlow` + `Channel`.
 * Heavy PDF/Office/AI/Sync logic stays in dedicated controllers & repositories (ADR-007).
 */
class AppShellViewModel(
    private val preferences: PreferencesRepository,
    private val linkRouter: LinkRouter,
    private val taskScheduler: BackgroundTaskScheduler,
    private val navigationController: NavigationController = NavigationController(),
) : ViewModel() {
    private val _uiState = MutableStateFlow(AppShellUiState(navigation = navigationController.state.value))
    val uiState: StateFlow<AppShellUiState> = _uiState.asStateFlow()

    private val _effects = Channel<AppShellEffect>(capacity = Channel.BUFFERED)
    val effects: Flow<AppShellEffect> = _effects.receiveAsFlow()

    private var activeCancellation: CancellationController? = null

    init {
        viewModelScope.launch {
            preferences.preferences.collect { prefs ->
                _uiState.update {
                    it.copy(
                        themeMode = prefs.themeMode,
                        useDynamicColor = prefs.useDynamicColor,
                    )
                }
            }
        }
        viewModelScope.launch {
            navigationController.state.collect { nav ->
                _uiState.update { it.copy(navigation = nav) }
            }
        }
    }

    fun dispatch(intent: AppShellIntent) {
        when (intent) {
            is AppShellIntent.SelectTab -> {
                navigationController.selectTab(intent.tabId)
                viewModelScope.launch { preferences.setLastNavTab(intent.tabId) }
            }
            is AppShellIntent.OpenDocument -> {
                navigationController.navigate(
                    AppRoute.DocumentViewer(
                        key = intent.key,
                        displayName = intent.displayName,
                        format = intent.format,
                        sourceUri = intent.sourceUri,
                        initialPage = intent.initialPage,
                    )
                )
            }
            AppShellIntent.OpenSettings -> navigationController.navigate(AppRoute.Settings)
            AppShellIntent.NavigateBack -> {
                navigationController.pop()
            }
            is AppShellIntent.SetThemeMode -> {
                viewModelScope.launch { preferences.setThemeMode(intent.mode) }
            }
            is AppShellIntent.SetDynamicColor -> {
                viewModelScope.launch { preferences.setUseDynamicColor(intent.enabled) }
            }
            is AppShellIntent.ToggleInspector -> {
                _uiState.update { it.copy(inspectorOpen = intent.open) }
            }
            is AppShellIntent.OpenExternalLink -> handleExternalLink(intent.rawUri)
            is AppShellIntent.EnqueueTask -> enqueueTask(intent.request)
            AppShellIntent.CancelActiveJob -> cancelActiveJob()
            is AppShellIntent.ReportError -> {
                _uiState.update { it.copy(activeError = intent.error) }
            }
            AppShellIntent.DismissError -> {
                _uiState.update { it.copy(activeError = null) }
            }
        }
    }

    private fun handleExternalLink(rawUri: String) {
        when (val decision = linkRouter.classify(rawUri)) {
            is LinkRouter.Decision.ConfirmWithUser -> {
                _effects.trySend(AppShellEffect.ShowExternalLinkConfirmation(decision.normalizedUri, decision.scheme))
            }
            is LinkRouter.Decision.Blocked -> {
                _uiState.update {
                    it.copy(
                        activeError = PdfCraftError.PermissionDenied(
                            permission = "external_link_scheme",
                            causeDetail = decision.reason,
                        )
                    )
                }
            }
        }
    }

    private fun enqueueTask(request: BackgroundTaskRequest) {
        when (val res = taskScheduler.enqueue(request)) {
            is AppResult.Ok -> {
                activeCancellation = CancellationController()
                _uiState.update {
                    it.copy(
                        activeJob = ActiveJobUi(
                            id = res.value,
                            title = request.title,
                            progress = JobProgress(fraction = 0f, stageLabel = "Queued"),
                        )
                    )
                }
                if (request.kind == BackgroundTaskKind.OCR) {
                    _effects.trySend(AppShellEffect.ShowSnackbar("OCR task queued locally."))
                }
            }
            is AppResult.Err -> _uiState.update { it.copy(activeError = res.error) }
        }
    }

    private fun cancelActiveJob() {
        val job = _uiState.value.activeJob ?: return
        activeCancellation?.cancel("Cancelled by user.")
        activeCancellation = null
        taskScheduler.cancel(job.id)
        _uiState.update { it.copy(activeJob = null) }
        _effects.trySend(AppShellEffect.ShowSnackbar("Cancelled ${job.title}."))
    }
}
