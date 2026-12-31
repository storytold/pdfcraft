package io.github.dikshant363.pdfcraft.navigation

import io.github.dikshant363.pdfcraft.core.model.DocumentFormat
import io.github.dikshant363.pdfcraft.core.model.DocumentKey
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Type-safe, dependency-free navigation routes for PdfCraft Android (PC-004).
 * Pure Kotlin so routing and back-stack invariants run directly in fast JVM unit tests.
 */
sealed interface AppRoute {
    val tabId: String?

    data object Home : AppRoute { override val tabId: String = "home" }
    data object Files : AppRoute { override val tabId: String = "files" }
    data object Tools : AppRoute { override val tabId: String = "tools" }
    data object Search : AppRoute { override val tabId: String = "search" }
    data object Settings : AppRoute { override val tabId: String? = null }

    data class DocumentViewer(
        val key: DocumentKey,
        val displayName: String,
        val format: DocumentFormat,
        val sourceUri: String?,
        val initialPage: Int = 0,
    ) : AppRoute {
        override val tabId: String? = null
    }
}

data class NavigationState(
    val backStack: List<AppRoute> = listOf(AppRoute.Home),
) {
    val current: AppRoute get() = backStack.last()
    val canPop: Boolean get() = backStack.size > 1
    val selectedTabId: String
        get() = backStack.asReversed().firstNotNullOfOrNull { it.tabId } ?: "home"
}

class NavigationController(
    initialRoute: AppRoute = AppRoute.Home,
) {
    private val _state = MutableStateFlow(NavigationState(listOf(initialRoute)))
    val state: StateFlow<NavigationState> = _state.asStateFlow()

    fun selectTab(tabId: String) {
        val target = when (tabId) {
            "home" -> AppRoute.Home
            "files" -> AppRoute.Files
            "tools" -> AppRoute.Tools
            "search" -> AppRoute.Search
            else -> AppRoute.Home
        }
        _state.value = NavigationState(listOf(target))
    }

    fun navigate(route: AppRoute) {
        val stack = _state.value.backStack
        if (stack.lastOrNull() == route) return
        _state.value = NavigationState(stack + route)
    }

    fun pop(): Boolean {
        val stack = _state.value.backStack
        if (stack.size <= 1) return false
        _state.value = NavigationState(stack.dropLast(1))
        return true
    }

    fun popToRoot() {
        val root = _state.value.backStack.firstOrNull() ?: AppRoute.Home
        _state.value = NavigationState(listOf(root))
    }
}
