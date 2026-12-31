package io.github.dikshant363.pdfcraft.core.designsystem

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.dikshant363.pdfcraft.core.common.JobProgress
import io.github.dikshant363.pdfcraft.core.model.PdfCraftError
import io.github.dikshant363.pdfcraft.core.model.WindowBucket

data class AdaptiveNavDestination(
    val id: String,
    val label: String,
    val icon: PdfCraftIcon,
    val contentDescription: String = label,
)

/**
 * Responsive phone / foldable / tablet scaffold shell:
 * - [WindowBucket.COMPACT]: Bottom `NavigationBar`.
 * - [WindowBucket.MEDIUM]: `NavigationRail` + single content pane.
 * - [WindowBucket.EXPANDED]: Persistent `NavigationRail` + main pane + optional docked inspector pane.
 */
@Composable
fun AdaptiveScaffoldShell(
    windowBucket: WindowBucket,
    destinations: List<AdaptiveNavDestination>,
    selectedId: String,
    onSelect: (String) -> Unit,
    renderIcon: @Composable (PdfCraftIcon, Boolean) -> Unit,
    modifier: Modifier = Modifier,
    topBar: (@Composable () -> Unit)? = null,
    floatingActionButton: (@Composable () -> Unit)? = null,
    inspectorPane: (@Composable () -> Unit)? = null,
    content: @Composable () -> Unit,
) {
    Surface(
        modifier = modifier
            .fillMaxSize()
            .windowInsetsPadding(WindowInsets.safeDrawing),
        color = MaterialTheme.colorScheme.background,
    ) {
        when (windowBucket) {
            WindowBucket.COMPACT -> {
                Column(modifier = Modifier.fillMaxSize()) {
                    topBar?.invoke()
                    Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
                        content()
                        if (floatingActionButton != null) {
                            Box(
                                modifier = Modifier
                                    .align(Alignment.BottomEnd)
                                    .padding(PdfCraftSpacing.lg),
                            ) {
                                floatingActionButton()
                            }
                        }
                    }
                    NavigationBar(containerColor = MaterialTheme.colorScheme.surface) {
                        destinations.forEach { dest ->
                            val selected = dest.id == selectedId
                            NavigationBarItem(
                                selected = selected,
                                onClick = { onSelect(dest.id) },
                                icon = { renderIcon(dest.icon, selected) },
                                label = {
                                    Text(
                                        text = dest.label,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                },
                                modifier = Modifier.semantics {
                                    contentDescription = dest.contentDescription
                                },
                            )
                        }
                    }
                }
            }

            WindowBucket.MEDIUM, WindowBucket.EXPANDED -> {
                Row(modifier = Modifier.fillMaxSize()) {
                    NavigationRail(
                        modifier = Modifier.widthIn(min = PdfCraftSpacing.railWidth),
                        containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
                        header = floatingActionButton?.let { fab -> { Box(Modifier.padding(vertical = PdfCraftSpacing.sm)) { fab() } } },
                    ) {
                        Spacer(Modifier.height(PdfCraftSpacing.sm))
                        destinations.forEach { dest ->
                            val selected = dest.id == selectedId
                            NavigationRailItem(
                                selected = selected,
                                onClick = { onSelect(dest.id) },
                                icon = { renderIcon(dest.icon, selected) },
                                label = {
                                    Text(
                                        text = dest.label,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                },
                                modifier = Modifier.semantics {
                                    contentDescription = dest.contentDescription
                                },
                            )
                        }
                    }
                    VerticalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                    Column(modifier = Modifier.weight(1f).fillMaxHeight()) {
                        topBar?.invoke()
                        Row(modifier = Modifier.weight(1f).fillMaxWidth()) {
                            Box(modifier = Modifier.weight(1f).fillMaxHeight()) {
                                content()
                            }
                            if (windowBucket == WindowBucket.EXPANDED && inspectorPane != null) {
                                VerticalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                                Surface(
                                    modifier = Modifier
                                        .width(PdfCraftSpacing.inspectorPaneWidth)
                                        .fillMaxHeight(),
                                    color = MaterialTheme.colorScheme.surfaceContainerLow,
                                ) {
                                    inspectorPane()
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PdfCraftTopBar(
    title: String,
    modifier: Modifier = Modifier,
    navigationIcon: (@Composable () -> Unit)? = null,
    actions: (@Composable () -> Unit)? = null,
) {
    TopAppBar(
        title = {
            Text(
                text = title,
                style = MaterialTheme.typography.titleLarge,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.semantics { heading() },
            )
        },
        navigationIcon = { navigationIcon?.invoke() },
        actions = { actions?.invoke() },
        colors = TopAppBarDefaults.topAppBarColors(
            containerColor = MaterialTheme.colorScheme.surface,
            titleContentColor = MaterialTheme.colorScheme.onSurface,
        ),
        modifier = modifier,
    )
}

@Composable
fun PdfCraftSectionHeader(
    title: String,
    modifier: Modifier = Modifier,
    trailingAction: (@Composable () -> Unit)? = null,
) {
    Row(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = PdfCraftSpacing.lg, vertical = PdfCraftSpacing.sm),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.semantics { heading() },
        )
        trailingAction?.invoke()
    }
}

@Composable
fun PdfCraftToolTile(
    label: String,
    accentHue: Color,
    icon: @Composable () -> Unit,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    enabled: Boolean = true,
) {
    val isDark = PdfCraftThemeTokens.extended.isDark
    val tint = PdfCraftToolHues.tileTint(accentHue, isDark)
    Surface(
        modifier = modifier
            .heightIn(min = 76.dp)
            .clip(MaterialTheme.shapes.large)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick),
        shape = MaterialTheme.shapes.large,
        color = if (enabled) tint else MaterialTheme.colorScheme.surfaceContainer,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f)),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = PdfCraftSpacing.md, vertical = PdfCraftSpacing.md),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(PdfCraftSpacing.md),
        ) {
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .background(accentHue.copy(alpha = if (enabled) 0.18f else 0.08f), MaterialTheme.shapes.medium),
                contentAlignment = Alignment.Center,
            ) {
                icon()
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = label,
                    style = MaterialTheme.typography.titleSmall,
                    color = if (enabled) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (!subtitle.isNullOrBlank()) {
                    Text(
                        text = subtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
fun PdfCraftErrorBanner(
    error: PdfCraftError?,
    resolvedMessage: String,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    onRetry: (() -> Unit)? = null,
) {
    val reducedMotion = PdfCraftThemeTokens.extended.reducedMotion
    AnimatedVisibility(
        visible = error != null,
        enter = fadeIn(PdfCraftMotion.expressiveEffects(reducedMotion)),
        exit = fadeOut(PdfCraftMotion.expressiveEffects(reducedMotion)),
        modifier = modifier,
    ) {
        if (error != null) {
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PdfCraftSpacing.lg, vertical = PdfCraftSpacing.sm)
                    .semantics { liveRegion = LiveRegionMode.Polite },
                color = MaterialTheme.colorScheme.errorContainer,
                shape = MaterialTheme.shapes.medium,
            ) {
                Column(modifier = Modifier.padding(PdfCraftSpacing.md)) {
                    Text(
                        text = resolvedMessage,
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onErrorContainer,
                    )
                    if (!error.causeDetail.isNullOrBlank()) {
                        Spacer(Modifier.height(PdfCraftSpacing.xs))
                        Text(
                            text = error.causeDetail!!,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onErrorContainer.copy(alpha = 0.8f),
                        )
                    }
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(top = PdfCraftSpacing.xs),
                        horizontalArrangement = Arrangement.End,
                    ) {
                        if (onRetry != null && error.recoverable) {
                            TextButton(
                                onClick = onRetry,
                                modifier = Modifier.heightIn(min = PdfCraftSpacing.minTouchTarget),
                            ) {
                                Text("Retry", color = MaterialTheme.colorScheme.onErrorContainer)
                            }
                        }
                        TextButton(
                            onClick = onDismiss,
                            modifier = Modifier.heightIn(min = PdfCraftSpacing.minTouchTarget),
                        ) {
                            Text("Dismiss", color = MaterialTheme.colorScheme.onErrorContainer)
                        }
                    }
                }
            }
        }
    }
}

@Composable
fun PdfCraftEmptyState(
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    icon: (@Composable () -> Unit)? = null,
    primaryActionLabel: String? = null,
    onPrimaryAction: (() -> Unit)? = null,
) {
    Column(
        modifier = modifier
            .fillMaxWidth()
            .padding(PdfCraftSpacing.xxl),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        if (icon != null) {
            Surface(
                modifier = Modifier.size(64.dp),
                shape = MaterialTheme.shapes.extraLarge,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
            ) {
                Box(contentAlignment = Alignment.Center) { icon() }
            }
            Spacer(Modifier.height(PdfCraftSpacing.lg))
        }
        Text(
            text = title,
            style = MaterialTheme.typography.titleLarge,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.semantics { heading() },
        )
        Spacer(Modifier.height(PdfCraftSpacing.sm))
        Text(
            text = body,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (primaryActionLabel != null && onPrimaryAction != null) {
            Spacer(Modifier.height(PdfCraftSpacing.xl))
            Button(
                onClick = onPrimaryAction,
                shape = MaterialTheme.shapes.large,
                modifier = Modifier.heightIn(min = PdfCraftSpacing.minTouchTarget),
            ) {
                Text(primaryActionLabel)
            }
        }
    }
}

@Composable
fun PdfCraftProgressCard(
    title: String,
    progress: JobProgress,
    onCancel: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier
            .fillMaxWidth()
            .semantics { liveRegion = LiveRegionMode.Polite },
        shape = MaterialTheme.shapes.large,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
    ) {
        Column(modifier = Modifier.padding(PdfCraftSpacing.lg)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(text = title, style = MaterialTheme.typography.titleMedium)
                Text(text = "${progress.percent}%", style = MaterialTheme.typography.labelLarge)
            }
            Spacer(Modifier.height(PdfCraftSpacing.sm))
            LinearProgressIndicator(
                progress = { progress.clampedFraction },
                modifier = Modifier
                    .fillMaxWidth()
                    .height(6.dp)
                    .clip(MaterialTheme.shapes.extraSmall),
            )
            Spacer(Modifier.height(PdfCraftSpacing.sm))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = progress.stageLabel,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.weight(1f),
                )
                OutlinedButton(
                    onClick = onCancel,
                    modifier = Modifier.heightIn(min = PdfCraftSpacing.minTouchTarget),
                ) {
                    Text("Cancel")
                }
            }
        }
    }
}

@Composable
fun PdfCraftConfirmDialog(
    title: String,
    body: String,
    confirmLabel: String,
    dismissLabel: String = "Cancel",
    destructive: Boolean = false,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        shape = MaterialTheme.shapes.extraLarge,
        title = { Text(text = title, style = MaterialTheme.typography.headlineSmall) },
        text = { Text(text = body, style = MaterialTheme.typography.bodyMedium) },
        confirmButton = {
            Button(
                onClick = onConfirm,
                colors = if (destructive) {
                    ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    )
                } else {
                    ButtonDefaults.buttonColors()
                },
                modifier = Modifier.heightIn(min = PdfCraftSpacing.minTouchTarget),
            ) {
                Text(confirmLabel)
            }
        },
        dismissButton = {
            TextButton(
                onClick = onDismiss,
                modifier = Modifier.heightIn(min = PdfCraftSpacing.minTouchTarget),
            ) {
                Text(dismissLabel)
            }
        },
    )
}
