package io.github.dikshant363.pdfcraft.feature.experience

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AddCircleOutline
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.DragIndicator
import androidx.compose.material.icons.outlined.FolderOpen
import androidx.compose.material.icons.outlined.GridView
import androidx.compose.material.icons.outlined.Home
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Shield
import androidx.compose.material.icons.outlined.Star
import androidx.compose.material.icons.outlined.StarBorder
import androidx.compose.material.icons.outlined.ViewList
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * PC-005 Material 3 Expressive destinations (matching phone 5-tab & tablet rail specs).
 */
enum class ExperienceDestination(val label: String, val testTag: String) {
    HOME("Home", "nav_home"),
    DOCUMENTS("Documents", "nav_documents"),
    CREATE("Create", "nav_create"),
    TOOLS("Tools", "nav_tools"),
    SETTINGS("Settings", "nav_settings"),
}

enum class LibraryFilter(val label: String) {
    ALL("All"),
    PINNED("Pinned"),
    COLLECTIONS("Collections"),
}

enum class ExperienceThemeChoice(val label: String) {
    SYSTEM("System"),
    LIGHT("Light"),
    DARK("Dark"),
}

data class ExperienceDocItem(
    val id: String,
    val title: String,
    val formatLabel: String,
    val pageCount: Int,
    val sizeLabel: String,
    val updatedLabel: String,
    val collection: String,
    val pinned: Boolean = false,
)

data class ConversionFormatEntry(
    val format: String,
    val previewSupport: String,
    val editSupport: String,
    val pdfConversion: String,
    val searchSupport: String,
)

/**
 * Honest capability catalog mirroring PC-003 (no fake Office editing/conversion claims).
 */
val DefaultConversionCatalog: List<ConversionFormatEntry> = listOf(
    ConversionFormatEntry("PDF", "Full", "Partial", "Source", "Full"),
    ConversionFormatEntry("DOCX", "Limited", "None", "Not yet", "None"),
    ConversionFormatEntry("XLSX", "Limited", "None", "Not yet", "None"),
    ConversionFormatEntry("PPTX", "Limited", "None", "Not yet", "None"),
    ConversionFormatEntry("TXT", "Full", "Full", "Full", "Full"),
    ConversionFormatEntry("CSV", "Full", "Full", "Partial", "Full"),
    ConversionFormatEntry("Markdown", "Full", "Full", "Partial", "Full"),
    ConversionFormatEntry("HTML", "Partial", "Full", "Partial", "Full"),
    ConversionFormatEntry("JPG", "Full", "None", "Full", "None"),
    ConversionFormatEntry("PNG", "Full", "None", "Full", "None"),
    ConversionFormatEntry("WebP", "Full", "None", "Partial", "None"),
)

data class ExperienceUiState(
    val destination: ExperienceDestination = ExperienceDestination.HOME,
    val docs: List<ExperienceDocItem> = emptyList(),
    val collections: List<String> = listOf("Work", "Personal", "Receipts"),
    val selectedCollection: String? = null,
    val filter: LibraryFilter = LibraryFilter.ALL,
    val searchQuery: String = "",
    val gridView: Boolean = false,
    val selectedDocId: String? = null,
    val activeCanvasDocId: String? = null,
    val assistantOpen: Boolean = false,
    val assistantWidthDp: Float = 320f,
    val contextualPanelOpen: Boolean = true,
    val isLoading: Boolean = false,
    val errorMessage: String? = null,
    val themeChoice: ExperienceThemeChoice = ExperienceThemeChoice.SYSTEM,
    val continuousScroll: Boolean = true,
    val nightModePages: Boolean = false,
    val lastPointerType: String = "Touch",
)

interface ExperienceActions {
    fun onSelectDestination(destination: ExperienceDestination)
    fun onSelectFilter(filter: LibraryFilter)
    fun onSelectCollection(name: String?)
    fun onCreateCollection(name: String)
    fun onSearchQueryChange(query: String)
    fun onToggleGridView()
    fun onTogglePin(docId: String)
    fun onSelectDoc(docId: String)
    fun onOpenCanvas(docId: String)
    fun onCloseCanvas()
    fun onImportDocument()
    fun onCreateDocument()
    fun onOpenScanner()
    fun onCombineDocuments()
    fun onToggleAssistant(open: Boolean)
    fun onResizeAssistant(widthDp: Float)
    fun onToggleContextualPanel(open: Boolean)
    fun onThemeChange(choice: ExperienceThemeChoice)
    fun onToggleContinuousScroll(enabled: Boolean)
    fun onToggleNightModePages(enabled: Boolean)
    fun onDismissError()
}

private fun destinationIcon(destination: ExperienceDestination) = when (destination) {
    ExperienceDestination.HOME -> Icons.Outlined.Home
    ExperienceDestination.DOCUMENTS -> Icons.Outlined.FolderOpen
    ExperienceDestination.CREATE -> Icons.Outlined.AddCircleOutline
    ExperienceDestination.TOOLS -> Icons.Outlined.Build
    ExperienceDestination.SETTINGS -> Icons.Outlined.Settings
}

/**
 * Adaptive PC-005 root shell supporting Android phones (<600dp), foldables/medium (600..839dp),
 * and tablets/large (>=840dp) with persistent navigation rail, two-pane document library,
 * large canvas + contextual editing panel, and draggable resizable offline AI panel.
 */
@Composable
fun PdfCraftExperienceShell(
    state: ExperienceUiState,
    actions: ExperienceActions,
    modifier: Modifier = Modifier,
) {
    BoxWithConstraints(modifier = modifier.fillMaxSize()) {
        val isTablet = maxWidth >= 840.dp
        val isMedium = maxWidth >= 600.dp

        if (state.activeCanvasDocId != null) {
            val activeDoc = state.docs.firstOrNull { it.id == state.activeCanvasDocId }
            TabletDocumentWorkspace(
                doc = activeDoc,
                state = state,
                isWide = isTablet,
                actions = actions,
            )
        } else if (isMedium) {
            Row(modifier = Modifier.fillMaxSize()) {
                NavigationRail(
                    modifier = Modifier.testTag("tablet_nav_rail"),
                    header = {
                        Text(
                            text = "PC",
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.Bold,
                            modifier = Modifier.padding(vertical = 8.dp),
                        )
                    },
                ) {
                    ExperienceDestination.entries.forEach { dest ->
                        NavigationRailItem(
                            selected = state.destination == dest,
                            onClick = { actions.onSelectDestination(dest) },
                            icon = { Icon(destinationIcon(dest), contentDescription = dest.label) },
                            label = { Text(dest.label, maxLines = 1) },
                            modifier = Modifier.testTag(dest.testTag),
                        )
                    }
                    Spacer(modifier = Modifier.weight(1f))
                    NavigationRailItem(
                        selected = state.assistantOpen,
                        onClick = { actions.onToggleAssistant(!state.assistantOpen) },
                        icon = { Icon(Icons.Outlined.Shield, contentDescription = "Local assistant") },
                        label = { Text("Assistant", maxLines = 1) },
                        modifier = Modifier.testTag("toggle_assistant_rail"),
                    )
                }

                Box(modifier = Modifier.weight(1f).fillMaxHeight()) {
                    DestinationBody(state = state, isTwoPane = isTablet, actions = actions)
                }

                if (isTablet && state.assistantOpen) {
                    ResizableOfflineAssistantPanel(
                        activeDoc = state.docs.firstOrNull { it.id == state.selectedDocId },
                        totalDocs = state.docs.size,
                        widthDp = state.assistantWidthDp,
                        onResize = actions::onResizeAssistant,
                        onClose = { actions.onToggleAssistant(false) },
                        onOpenLibrary = { actions.onSelectDestination(ExperienceDestination.DOCUMENTS) },
                    )
                }
            }
        } else {
            Scaffold(
                bottomBar = {
                    NavigationBar(modifier = Modifier.testTag("phone_bottom_nav")) {
                        ExperienceDestination.entries.forEach { dest ->
                            NavigationBarItem(
                                selected = state.destination == dest,
                                onClick = { actions.onSelectDestination(dest) },
                                icon = { Icon(destinationIcon(dest), contentDescription = dest.label) },
                                label = { Text(dest.label, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                                modifier = Modifier.testTag(dest.testTag),
                            )
                        }
                    }
                },
            ) { innerPadding ->
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(innerPadding),
                ) {
                    DestinationBody(state = state, isTwoPane = false, actions = actions)
                }
            }
        }
    }
}

@Composable
private fun DestinationBody(
    state: ExperienceUiState,
    isTwoPane: Boolean,
    actions: ExperienceActions,
) {
    when (state.destination) {
        ExperienceDestination.HOME -> HomeDashboardScreen(state, actions)
        ExperienceDestination.DOCUMENTS -> DocumentsLibraryScreen(state, isTwoPane, actions)
        ExperienceDestination.CREATE -> CreateConvertScreen(actions)
        ExperienceDestination.TOOLS -> ToolsHubScreen(actions)
        ExperienceDestination.SETTINGS -> SettingsExperienceScreen(state, actions)
    }
}

@Composable
private fun HomeDashboardScreen(
    state: ExperienceUiState,
    actions: ExperienceActions,
) {
    val pinnedDocs = remember(state.docs) { state.docs.filter { it.pinned } }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .testTag("screen_home"),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column {
                    Text(
                        text = if (state.docs.isEmpty()) "Welcome to PdfCraft" else "Welcome back",
                        style = MaterialTheme.typography.headlineSmall,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        text = if (state.docs.isEmpty()) {
                            "Offline-first document workstation"
                        } else {
                            "${state.docs.size} documents · ${pinnedDocs.size} pinned"
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Button(
                    onClick = actions::onImportDocument,
                    modifier = Modifier.heightIn(min = 48.dp),
                ) {
                    Text("Open file")
                }
            }
        }

        if (state.isLoading) {
            item {
                LoadingStateBanner("Loading local document library...")
            }
        }

        if (state.errorMessage != null) {
            item {
                ErrorStateBanner(
                    message = state.errorMessage,
                    onRetry = actions::onImportDocument,
                    onDismiss = actions::onDismissError,
                )
            }
        }

        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                QuickActionCard("Create PDF", Modifier.weight(1f), actions::onCreateDocument)
                QuickActionCard("Scan", Modifier.weight(1f), actions::onOpenScanner)
                QuickActionCard("Combine", Modifier.weight(1f), actions::onCombineDocuments)
            }
        }

        if (pinnedDocs.isNotEmpty()) {
            item {
                Text(
                    text = "Pinned",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                )
            }
            items(pinnedDocs.take(4), key = { "pin-${it.id}" }) { doc ->
                DocumentRowCard(
                    doc = doc,
                    selected = doc.id == state.selectedDocId,
                    onClick = { actions.onOpenCanvas(doc.id) },
                    onTogglePin = { actions.onTogglePin(doc.id) },
                )
            }
        }

        item {
            Text(
                text = "Collections",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )
            Spacer(modifier = Modifier.height(8.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                state.collections.forEach { name ->
                    val count = state.docs.count { it.collection == name }
                    FilterChip(
                        selected = state.selectedCollection == name,
                        onClick = {
                            actions.onSelectCollection(name)
                            actions.onSelectFilter(LibraryFilter.COLLECTIONS)
                            actions.onSelectDestination(ExperienceDestination.DOCUMENTS)
                        },
                        label = { Text("$name ($count)") },
                    )
                }
            }
        }

        item {
            Text(
                text = "Recent",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )
        }

        if (state.docs.isEmpty() && !state.isLoading) {
            item {
                EmptyStateCard(
                    title = "No documents yet",
                    description = "Open a PDF from your device or create a new document locally.",
                    primaryLabel = "Open PDF",
                    onPrimary = actions::onImportDocument,
                    modifier = Modifier.testTag("home_empty_state"),
                )
            }
        } else {
            items(state.docs.take(8), key = { it.id }) { doc ->
                DocumentRowCard(
                    doc = doc,
                    selected = doc.id == state.selectedDocId,
                    onClick = { actions.onOpenCanvas(doc.id) },
                    onTogglePin = { actions.onTogglePin(doc.id) },
                )
            }
        }
    }
}

@Composable
private fun DocumentsLibraryScreen(
    state: ExperienceUiState,
    isTwoPane: Boolean,
    actions: ExperienceActions,
) {
    val filtered = remember(state.docs, state.filter, state.selectedCollection, state.searchQuery) {
        val q = state.searchQuery.trim().lowercase()
        state.docs.filter { doc ->
            val filterMatch = when (state.filter) {
                LibraryFilter.ALL -> true
                LibraryFilter.PINNED -> doc.pinned
                LibraryFilter.COLLECTIONS -> state.selectedCollection == null || doc.collection == state.selectedCollection
            }
            val queryMatch = q.isEmpty() || doc.title.lowercase().contains(q) || doc.collection.lowercase().contains(q)
            filterMatch && queryMatch
        }
    }

    val inspected = remember(filtered, state.selectedDocId) {
        filtered.firstOrNull { it.id == state.selectedDocId } ?: filtered.firstOrNull()
    }

    Row(
        modifier = Modifier
            .fillMaxSize()
            .testTag("screen_documents"),
    ) {
        Column(
            modifier = Modifier
                .weight(1f)
                .fillMaxHeight()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "Documents (${filtered.size})",
                    style = MaterialTheme.typography.headlineSmall,
                    fontWeight = FontWeight.Bold,
                )
                IconButton(onClick = actions::onToggleGridView) {
                    Icon(
                        imageVector = if (state.gridView) Icons.Outlined.ViewList else Icons.Outlined.GridView,
                        contentDescription = if (state.gridView) "Switch to list view" else "Switch to grid view",
                    )
                }
            }

            OutlinedTextField(
                value = state.searchQuery,
                onValueChange = actions::onSearchQueryChange,
                leadingIcon = { Icon(Icons.Outlined.Search, contentDescription = null) },
                placeholder = { Text("Search documents or collections") },
                singleLine = true,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("documents_search_input"),
            )

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                LibraryFilter.entries.forEach { filter ->
                    FilterChip(
                        selected = state.filter == filter,
                        onClick = { actions.onSelectFilter(filter) },
                        label = { Text(filter.label) },
                        modifier = Modifier.testTag("filter_${filter.name.lowercase()}"),
                    )
                }
            }

            if (state.isLoading) {
                LoadingStateBanner("Loading documents...")
            } else if (state.errorMessage != null) {
                ErrorStateBanner(
                    message = state.errorMessage,
                    onRetry = actions::onImportDocument,
                    onDismiss = actions::onDismissError,
                )
            } else if (filtered.isEmpty()) {
                EmptyStateCard(
                    title = if (state.filter == LibraryFilter.PINNED) "No pinned documents" else "No matching documents",
                    description = "Adjust your filters or import a document from device storage.",
                    primaryLabel = "Import document",
                    onPrimary = actions::onImportDocument,
                    modifier = Modifier.testTag("documents_empty_state"),
                )
            } else if (state.gridView) {
                LazyVerticalGrid(
                    columns = GridCells.Adaptive(minSize = 172.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    items(filtered, key = { it.id }) { doc ->
                        DocumentRowCard(
                            doc = doc,
                            selected = doc.id == inspected?.id,
                            onClick = {
                                if (isTwoPane) actions.onSelectDoc(doc.id) else actions.onOpenCanvas(doc.id)
                            },
                            onTogglePin = { actions.onTogglePin(doc.id) },
                        )
                    }
                }
            } else {
                LazyColumn(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    items(filtered, key = { it.id }) { doc ->
                        DocumentRowCard(
                            doc = doc,
                            selected = doc.id == inspected?.id,
                            onClick = {
                                if (isTwoPane) actions.onSelectDoc(doc.id) else actions.onOpenCanvas(doc.id)
                            },
                            onTogglePin = { actions.onTogglePin(doc.id) },
                        )
                    }
                }
            }
        }

        if (isTwoPane) {
            VerticalDivider()
            Surface(
                modifier = Modifier
                    .width(300.dp)
                    .fillMaxHeight()
                    .testTag("documents_inspector_pane"),
                tonalElevation = 1.dp,
            ) {
                if (inspected != null) {
                    Column(
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(20.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text(
                            text = inspected.title,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = "${inspected.formatLabel} · ${inspected.pageCount} pages · ${inspected.sizeLabel}",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            text = "Collection: ${inspected.collection}",
                            style = MaterialTheme.typography.bodySmall,
                        )
                        Button(
                            onClick = { actions.onOpenCanvas(inspected.id) },
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 48.dp),
                        ) {
                            Text("Open in viewer")
                        }
                        OutlinedButton(
                            onClick = { actions.onTogglePin(inspected.id) },
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 48.dp),
                        ) {
                            Text(if (inspected.pinned) "Unpin document" else "Pin document")
                        }
                    }
                } else {
                    Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                        Text(
                            text = "Select a document to inspect",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun TabletDocumentWorkspace(
    doc: ExperienceDocItem?,
    state: ExperienceUiState,
    isWide: Boolean,
    actions: ExperienceActions,
) {
    Row(modifier = Modifier.fillMaxSize().testTag("document_canvas_workspace")) {
        Column(modifier = Modifier.weight(1f).fillMaxHeight()) {
            Surface(tonalElevation = 1.dp) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 56.dp)
                        .padding(horizontal = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    TextButton(onClick = actions::onCloseCanvas) { Text("Back") }
                    Text(
                        text = doc?.title ?: "Document",
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (isWide) {
                        TextButton(onClick = { actions.onToggleContextualPanel(!state.contextualPanelOpen) }) {
                            Text("Edit panel")
                        }
                        TextButton(onClick = { actions.onToggleAssistant(!state.assistantOpen) }) {
                            Text("Assistant")
                        }
                    }
                }
            }
            HorizontalDivider()
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .background(MaterialTheme.colorScheme.surfaceContainerLow)
                    .pointerInput(Unit) {
                        awaitPointerEventScope {
                            while (true) {
                                val event = awaitPointerEvent()
                                val type = event.changes.firstOrNull()?.type
                                if (type == PointerType.Stylus) {
                                    // Stylus input recognized for low-latency ink annotation routing
                                }
                            }
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = "Rust PDF canvas host · Pointer mode: ${state.lastPointerType}",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        if (isWide && state.contextualPanelOpen) {
            VerticalDivider()
            Column(
                modifier = Modifier
                    .width(260.dp)
                    .fillMaxHeight()
                    .padding(16.dp)
                    .testTag("contextual_edit_panel"),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text("Contextual Tools", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                OutlinedButton(onClick = {}, modifier = Modifier.fillMaxWidth()) { Text("Highlight & Comment") }
                OutlinedButton(onClick = {}, modifier = Modifier.fillMaxWidth()) { Text("Fill & Sign") }
                OutlinedButton(onClick = {}, modifier = Modifier.fillMaxWidth()) { Text("Organize Pages") }
                OutlinedButton(onClick = {}, modifier = Modifier.fillMaxWidth()) { Text("Crop Margins") }
            }
        }

        if (isWide && state.assistantOpen) {
            ResizableOfflineAssistantPanel(
                activeDoc = doc,
                totalDocs = state.docs.size,
                widthDp = state.assistantWidthDp,
                onResize = actions::onResizeAssistant,
                onClose = { actions.onToggleAssistant(false) },
                onOpenLibrary = actions::onCloseCanvas,
            )
        }
    }
}

@Composable
private fun ResizableOfflineAssistantPanel(
    activeDoc: ExperienceDocItem?,
    totalDocs: Int,
    widthDp: Float,
    onResize: (Float) -> Unit,
    onClose: () -> Unit,
    onOpenLibrary: () -> Unit,
) {
    var currentWidth by remember(widthDp) { mutableFloatStateOf(widthDp.coerceIn(260f, 480f)) }

    Row(
        modifier = Modifier
            .width(Dp(currentWidth))
            .fillMaxHeight()
            .testTag("resizable_ai_panel"),
    ) {
        Box(
            modifier = Modifier
                .width(12.dp)
                .fillMaxHeight()
                .semantics { contentDescription = "Resize assistant panel" }
                .pointerInput(Unit) {
                    detectHorizontalDragGestures { _, dragAmount ->
                        val next = (currentWidth - dragAmount / density).coerceIn(260f, 480f)
                        currentWidth = next
                        onResize(next)
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                imageVector = Icons.Outlined.DragIndicator,
                contentDescription = null,
                modifier = Modifier.size(14.dp),
            )
        }

        Surface(
            modifier = Modifier.weight(1f).fillMaxHeight(),
            tonalElevation = 1.dp,
        ) {
            Column(
                modifier = Modifier.fillMaxSize().padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Local Assistant", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                    IconButton(onClick = onClose) {
                        Icon(Icons.Outlined.Close, contentDescription = "Close assistant panel")
                    }
                }
                Surface(
                    shape = RoundedCornerShape(16.dp),
                    color = MaterialTheme.colorScheme.surfaceContainerHigh,
                ) {
                    Text(
                        text = "Offline model required. PdfCraft never sends documents to cloud AI or downloads weights automatically.",
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.padding(12.dp),
                    )
                }
                Text(
                    text = activeDoc?.title ?: "$totalDocs local documents indexed",
                    style = MaterialTheme.typography.bodyMedium,
                )
                OutlinedButton(onClick = onOpenLibrary, modifier = Modifier.fillMaxWidth()) {
                    Text("Browse local library")
                }
            }
        }
    }
}

@Composable
private fun CreateConvertScreen(actions: ExperienceActions) {
    LazyColumn(
        modifier = Modifier.fillMaxSize().testTag("screen_create"),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Text("Create & Convert", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
        }
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.fillMaxWidth()) {
                QuickActionCard("Create PDF", Modifier.weight(1f), actions::onCreateDocument)
                QuickActionCard("Camera scan", Modifier.weight(1f), actions::onOpenScanner)
                QuickActionCard("Combine", Modifier.weight(1f), actions::onCombineDocuments)
            }
        }
        item {
            Text("Format capabilities", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        }
        items(DefaultConversionCatalog, key = { it.format }) { entry ->
            Surface(
                shape = RoundedCornerShape(12.dp),
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(entry.format, fontWeight = FontWeight.SemiBold)
                    Text(
                        text = "Edit: ${entry.editSupport} · To PDF: ${entry.pdfConversion}",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

@Composable
private fun ToolsHubScreen(actions: ExperienceActions) {
    val tools = listOf("Fill & Sign", "Add Comment", "Read Aloud", "Organize Pages", "Crop Pages", "Compress PDF", "Export PDF", "Protect PDF")
    Column(
        modifier = Modifier.fillMaxSize().padding(16.dp).testTag("screen_tools"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Tools", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
        LazyVerticalGrid(
            columns = GridCells.Adaptive(minSize = 156.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            items(tools) { name ->
                Surface(
                    onClick = actions::onImportDocument,
                    shape = RoundedCornerShape(16.dp),
                    border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
                ) {
                    Box(modifier = Modifier.heightIn(min = 84.dp).padding(16.dp), contentAlignment = Alignment.CenterStart) {
                        Text(name, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingsExperienceScreen(
    state: ExperienceUiState,
    actions: ExperienceActions,
) {
    LazyColumn(
        modifier = Modifier.fillMaxSize().testTag("screen_settings"),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        item {
            Text("Settings", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
        }
        item {
            Text("Appearance", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            Spacer(modifier = Modifier.height(8.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                ExperienceThemeChoice.entries.forEach { choice ->
                    FilterChip(
                        selected = state.themeChoice == choice,
                        onClick = { actions.onThemeChange(choice) },
                        label = { Text(choice.label) },
                        modifier = Modifier.testTag("theme_${choice.name.lowercase()}"),
                    )
                }
            }
        }
        item {
            Row(
                modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Continuous scrolling")
                Switch(checked = state.continuousScroll, onCheckedChange = actions::onToggleContinuousScroll)
            }
            Row(
                modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Night mode on PDF pages")
                Switch(checked = state.nightModePages, onCheckedChange = actions::onToggleNightModePages)
            }
        }
        item {
            Surface(
                shape = RoundedCornerShape(16.dp),
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = "Offline privacy: Zero cloud AI, zero telemetry, zero automatic model downloads.",
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(14.dp),
                )
            }
        }
    }
}

@Composable
private fun QuickActionCard(
    label: String,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(16.dp),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier = modifier.heightIn(min = 64.dp),
    ) {
        Box(modifier = Modifier.padding(12.dp), contentAlignment = Alignment.Center) {
            Text(label, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

@Composable
private fun DocumentRowCard(
    doc: ExperienceDocItem,
    selected: Boolean,
    onClick: () -> Unit,
    onTogglePin: () -> Unit,
) {
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(16.dp),
        color = if (selected) MaterialTheme.colorScheme.secondaryContainer else MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Text(doc.title, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(
                    text = "${doc.formatLabel} · ${doc.pageCount} pages · ${doc.sizeLabel} · ${doc.updatedLabel}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            IconButton(onClick = onTogglePin) {
                Icon(
                    imageVector = if (doc.pinned) Icons.Outlined.Star else Icons.Outlined.StarBorder,
                    contentDescription = if (doc.pinned) "Unpin ${doc.title}" else "Pin ${doc.title}",
                )
            }
        }
    }
}

@Composable
private fun LoadingStateBanner(message: String) {
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        modifier = Modifier.fillMaxWidth().testTag("state_loading"),
    ) {
        Row(
            modifier = Modifier.padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CircularProgressIndicator(modifier = Modifier.size(20.dp), strokeWidth = 2.dp)
            Text(message, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

@Composable
private fun ErrorStateBanner(
    message: String,
    onRetry: () -> Unit,
    onDismiss: () -> Unit,
) {
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.errorContainer,
        modifier = Modifier.fillMaxWidth().testTag("state_error"),
    ) {
        Row(
            modifier = Modifier.padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = message,
                color = MaterialTheme.colorScheme.onErrorContainer,
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.weight(1f),
            )
            TextButton(onClick = onRetry) { Text("Retry") }
            TextButton(onClick = onDismiss) { Text("Dismiss") }
        }
    }
}

@Composable
private fun EmptyStateCard(
    title: String,
    description: String,
    primaryLabel: String,
    onPrimary: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        shape = RoundedCornerShape(24.dp),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier = modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            Text(description, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Spacer(modifier = Modifier.height(4.dp))
            Button(onClick = onPrimary, modifier = Modifier.heightIn(min = 48.dp)) {
                Text(primaryLabel)
            }
        }
    }
}
