package io.github.dikshant363.pdfcraft.navigation

import io.github.dikshant363.pdfcraft.core.common.CancellationController
import io.github.dikshant363.pdfcraft.core.common.JobProgress
import io.github.dikshant363.pdfcraft.core.model.DocumentFormat
import io.github.dikshant363.pdfcraft.core.model.DocumentKey
import io.github.dikshant363.pdfcraft.core.model.WindowBucket
import io.github.dikshant363.pdfcraft.ui.foundation.computeWindowBucket
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NavigationAndFoundationTest {
    @Test
    fun navigationControllerManagesTabsAndBackStack() {
        val nav = NavigationController()
        assertEquals(AppRoute.Home, nav.state.value.current)
        assertFalse(nav.state.value.canPop)

        nav.selectTab("files")
        assertEquals(AppRoute.Files, nav.state.value.current)
        assertEquals("files", nav.state.value.selectedTabId)

        val viewer = AppRoute.DocumentViewer(
            key = DocumentKey("b".repeat(64)),
            displayName = "spec.pdf",
            format = DocumentFormat.PDF,
            sourceUri = "content://doc/1",
        )
        nav.navigate(viewer)
        assertTrue(nav.state.value.canPop)
        assertEquals("files", nav.state.value.selectedTabId)

        assertTrue(nav.pop())
        assertEquals(AppRoute.Files, nav.state.value.current)
        assertFalse(nav.pop())
    }

    @Test
    fun windowBucketMatchesPhoneFoldableAndTabletBreakpoints() {
        assertEquals(WindowBucket.COMPACT, computeWindowBucket(390f))
        assertEquals(WindowBucket.MEDIUM, computeWindowBucket(600f))
        assertEquals(WindowBucket.MEDIUM, computeWindowBucket(800f))
        assertEquals(WindowBucket.EXPANDED, computeWindowBucket(840f))
        assertEquals(WindowBucket.EXPANDED, computeWindowBucket(1280f))
    }

    @Test
    fun cancellationControllerNotifiesListenersOnceAndClampsProgress() {
        val controller = CancellationController()
        var hits = 0
        controller.onCancel { hits++ }
        controller.cancel("stop")
        controller.cancel("stop again")
        assertTrue(controller.isCancelled)
        assertEquals(1, hits)

        val clampedHigh = JobProgress(fraction = 1.8f, stageLabel = "Done")
        assertEquals(1f, clampedHigh.clampedFraction, 0.0001f)
        assertEquals(100, clampedHigh.percent)
        val clampedNaN = JobProgress(fraction = Float.NaN, stageLabel = "Init")
        assertEquals(0f, clampedNaN.clampedFraction, 0.0001f)
    }
}
