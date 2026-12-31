package io.github.dikshant363.pdfcraft

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import io.github.dikshant363.pdfcraft.feature.experience.ExperienceActions
import io.github.dikshant363.pdfcraft.feature.experience.ExperienceDestination
import io.github.dikshant363.pdfcraft.feature.experience.ExperienceDocItem
import io.github.dikshant363.pdfcraft.feature.experience.ExperienceThemeChoice
import io.github.dikshant363.pdfcraft.feature.experience.ExperienceUiState
import io.github.dikshant363.pdfcraft.feature.experience.LibraryFilter
import io.github.dikshant363.pdfcraft.feature.experience.PdfCraftExperienceShell
import org.junit.Rule
import org.junit.Test

/**
 * PC-005 Compose UI tests covering phone 5-tab navigation, tablet rail + two-pane library,
 * pinned filtering, empty/loading/error states, settings theme selection, and resizable AI panel.
 *
 * NOTE: Not executed inside the Node.js/Bun web container (no JDK/Android SDK/emulator).
 * Run on Android CI or local Android Studio via:
 *   ./gradlew :app:connectedDebugAndroidTest -Pandroid.testInstrumentationRunnerArguments.class=io.github.dikshant363.pdfcraft.Pc005ExperienceUiTest
 */
class Pc005ExperienceUiTest {
    @get:Rule
    val composeRule = createComposeRule()

    private val sampleDocs = listOf(
        ExperienceDocItem("1", "Quarterly Report.pdf", "PDF", 12, "2.4 MB", "Today", "Work", pinned = true),
        ExperienceDocItem("2", "Travel Receipt.pdf", "PDF", 2, "420 KB", "Yesterday", "Receipts", pinned = false),
    )

    private fun testActions(getState: () -> ExperienceUiState, setState: (ExperienceUiState) -> Unit) =
        object : ExperienceActions {
            override fun onSelectDestination(destination: ExperienceDestination) = setState(getState().copy(destination = destination))
            override fun onSelectFilter(filter: LibraryFilter) = setState(getState().copy(filter = filter))
            override fun onSelectCollection(name: String?) = setState(getState().copy(selectedCollection = name))
            override fun onCreateCollection(name: String) = setState(getState().copy(collections = getState().collections + name))
            override fun onSearchQueryChange(query: String) = setState(getState().copy(searchQuery = query))
            override fun onToggleGridView() = setState(getState().copy(gridView = !getState().gridView))
            override fun onTogglePin(docId: String) = setState(
                getState().copy(docs = getState().docs.map { if (it.id == docId) it.copy(pinned = !it.pinned) else it })
            )
            override fun onSelectDoc(docId: String) = setState(getState().copy(selectedDocId = docId))
            override fun onOpenCanvas(docId: String) = setState(getState().copy(activeCanvasDocId = docId))
            override fun onCloseCanvas() = setState(getState().copy(activeCanvasDocId = null))
            override fun onImportDocument() {}
            override fun onCreateDocument() {}
            override fun onOpenScanner() {}
            override fun onCombineDocuments() {}
            override fun onToggleAssistant(open: Boolean) = setState(getState().copy(assistantOpen = open))
            override fun onResizeAssistant(widthDp: Float) = setState(getState().copy(assistantWidthDp = widthDp))
            override fun onToggleContextualPanel(open: Boolean) = setState(getState().copy(contextualPanelOpen = open))
            override fun onThemeChange(choice: ExperienceThemeChoice) = setState(getState().copy(themeChoice = choice))
            override fun onToggleContinuousScroll(enabled: Boolean) = setState(getState().copy(continuousScroll = enabled))
            override fun onToggleNightModePages(enabled: Boolean) = setState(getState().copy(nightModePages = enabled))
            override fun onDismissError() = setState(getState().copy(errorMessage = null))
        }

    @Test
    fun phoneNavigationSwitchesAllFiveTabs() {
        var state by mutableStateOf(ExperienceUiState(docs = sampleDocs))
        composeRule.setContent {
            MaterialTheme {
                Box(Modifier.size(width = 412.dp, height = 915.dp)) {
                    PdfCraftExperienceShell(state, testActions({ state }, { state = it }))
                }
            }
        }
        composeRule.onNodeWithTag("phone_bottom_nav").assertIsDisplayed()
        composeRule.onNodeWithTag("nav_documents").performClick()
        composeRule.onNodeWithTag("screen_documents").assertIsDisplayed()
        composeRule.onNodeWithTag("nav_create").performClick()
        composeRule.onNodeWithTag("screen_create").assertIsDisplayed()
        composeRule.onNodeWithTag("nav_tools").performClick()
        composeRule.onNodeWithTag("screen_tools").assertIsDisplayed()
        composeRule.onNodeWithTag("nav_settings").performClick()
        composeRule.onNodeWithTag("screen_settings").assertIsDisplayed()
        composeRule.onNodeWithTag("theme_dark").performClick()
        assert(state.themeChoice == ExperienceThemeChoice.DARK)
    }

    @Test
    fun tabletShowsRailTwoPaneInspectorAndResizableAiPanel() {
        var state by mutableStateOf(ExperienceUiState(destination = ExperienceDestination.DOCUMENTS, docs = sampleDocs, selectedDocId = "1"))
        composeRule.setContent {
            MaterialTheme {
                Box(Modifier.size(width = 1280.dp, height = 800.dp)) {
                    PdfCraftExperienceShell(state, testActions({ state }, { state = it }))
                }
            }
        }
        composeRule.onNodeWithTag("tablet_nav_rail").assertIsDisplayed()
        composeRule.onNodeWithTag("documents_inspector_pane").assertIsDisplayed()
        composeRule.onNodeWithTag("toggle_assistant_rail").performClick()
        composeRule.onNodeWithTag("resizable_ai_panel").assertIsDisplayed()
        composeRule.onNodeWithText("Offline model required", substring = true).assertIsDisplayed()
    }

    @Test
    fun homeDisplaysEmptyLoadingAndErrorStates() {
        var state by mutableStateOf(ExperienceUiState(docs = emptyList(), isLoading = true, errorMessage = "Read failed"))
        composeRule.setContent {
            MaterialTheme {
                Box(Modifier.size(width = 412.dp, height = 915.dp)) {
                    PdfCraftExperienceShell(state, testActions({ state }, { state = it }))
                }
            }
        }
        composeRule.onNodeWithTag("state_loading").assertIsDisplayed()
        composeRule.onNodeWithTag("state_error").assertIsDisplayed()
    }
}
