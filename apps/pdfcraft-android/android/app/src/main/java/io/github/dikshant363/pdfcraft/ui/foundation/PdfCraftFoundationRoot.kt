package io.github.dikshant363.pdfcraft.ui.foundation

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import io.github.dikshant363.pdfcraft.core.designsystem.AdaptiveNavDestination
import io.github.dikshant363.pdfcraft.core.designsystem.AdaptiveScaffoldShell
import io.github.dikshant363.pdfcraft.core.designsystem.PdfCraftErrorBanner
import io.github.dikshant363.pdfcraft.core.designsystem.PdfCraftIcon
import io.github.dikshant363.pdfcraft.core.designsystem.PdfCraftProgressCard
import io.github.dikshant363.pdfcraft.core.designsystem.PdfCraftSpacing
import io.github.dikshant363.pdfcraft.core.designsystem.PdfCraftTheme
import io.github.dikshant363.pdfcraft.core.designsystem.PdfCraftTopBar
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import io.github.dikshant363.pdfcraft.core.model.WindowBucket
import io.github.dikshant363.pdfcraft.navigation.AppRoute

/**
 * Classifies current screen width into Compact / Medium / Expanded buckets
 * without requiring an extra `material3-window-size-class` dependency.
 */
fun computeWindowBucket(widthDp: Float): WindowBucket = when {
    widthDp >= PdfCraftSpacing.expandedBreakpoint.value -> WindowBucket.EXPANDED
    widthDp >= PdfCraftSpacing.mediumBreakpoint.value -> WindowBucket.MEDIUM
    else -> WindowBucket.COMPACT
}

private val PRIMARY_DESTINATIONS = listOf(
    AdaptiveNavDestination(id = "home", label = "Home", icon = PdfCraftIcon.HOME),
    AdaptiveNavDestination(id = "files", label = "Files", icon = PdfCraftIcon.FILES),
    AdaptiveNavDestination(id = "tools", label = "Tools", icon = PdfCraftIcon.TOOLS),
    AdaptiveNavDestination(id = "search", label = "Search", icon = PdfCraftIcon.SEARCH),
)

/**
 * Responsive Material 3 Expressive root shell bridging [AppShellViewModel] to
 * existing PdfCraft screens during incremental Strangler-Fig migration (ADR-016).
 */
@Composable
fun PdfCraftFoundationRoot(
    viewModel: AppShellViewModel,
    renderIcon: @Composable (PdfCraftIcon, Boolean) -> Unit,
    resolveErrorMessage: (PdfCraftError) -> String,
    routeContent: @Composable (AppRoute, WindowBucket) -> Unit,
    modifier: Modifier = Modifier,
    bodyFontFamily: FontFamily = FontFamily.SansSerif,
    inspectorPane: (@Composable () -> Unit)? = null,
    floatingActionButton: (@Composable () -> Unit)? = null,
) {
    val state by viewModel.uiState.collectAsState()

    PdfCraftTheme(
        themeMode = state.themeMode,
        useDynamicColor = state.useDynamicColor,
        bodyFontFamily = bodyFontFamily,
    ) {
        BoxWithConstraints(modifier = modifier.fillMaxSize()) {
            val windowBucket = computeWindowBucket(maxWidth.value)
            val currentRoute = state.navigation.current
            val showTopBar = currentRoute !is AppRoute.DocumentViewer

            AdaptiveScaffoldShell(
                windowBucket = windowBucket,
                destinations = PRIMARY_DESTINATIONS,
                selectedId = state.navigation.selectedTabId,
                onSelect = { tabId -> viewModel.dispatch(AppShellIntent.SelectTab(tabId)) },
                renderIcon = renderIcon,
                floatingActionButton = floatingActionButton,
                inspectorPane = if (state.inspectorOpen) inspectorPane else null,
                topBar = if (showTopBar) {
                    {
                        PdfCraftTopBar(
                            title = when (currentRoute) {
                                AppRoute.Home -> "PdfCraft"
                                AppRoute.Files -> "Files"
                                AppRoute.Tools -> "Tools"
                                AppRoute.Search -> "Search"
                                AppRoute.Settings -> "Settings"
                                is AppRoute.DocumentViewer -> currentRoute.displayName
                            },
                        )
                    }
                } else null,
            ) {
                Column(modifier = Modifier.fillMaxSize()) {
                    PdfCraftErrorBanner(
                        error = state.activeError,
                        resolvedMessage = state.activeError?.let(resolveErrorMessage).orEmpty(),
                        onDismiss = { viewModel.dispatch(AppShellIntent.DismissError) },
                    )
                    state.activeJob?.let { job ->
                        Box(modifier = Modifier.padding(PdfCraftSpacing.lg)) {
                            PdfCraftProgressCard(
                                title = job.title,
                                progress = job.progress,
                                onCancel = { viewModel.dispatch(AppShellIntent.CancelActiveJob) },
                            )
                        }
                    }
                    Box(modifier = Modifier.weight(1f)) {
                        routeContent(currentRoute, windowBucket)
                    }
                }
            }
        }
    }
}
