package com.pdfcraft.feature.scanner

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DocumentScannerPolicyTest {
    @Test
    fun validatesConvexAndDegenerateQuads() {
        val valid = ScanQuad(
            NormalizedPoint(0.1, 0.1),
            NormalizedPoint(0.9, 0.12),
            NormalizedPoint(0.88, 0.9),
            NormalizedPoint(0.08, 0.88),
        )
        assertTrue(DocumentScannerPolicy.isConvexQuad(valid))

        val bowtie = ScanQuad(
            NormalizedPoint(0.1, 0.1),
            NormalizedPoint(0.9, 0.9),
            NormalizedPoint(0.9, 0.1),
            NormalizedPoint(0.1, 0.9),
        )
        assertFalse(DocumentScannerPolicy.isConvexQuad(bowtie))
    }

    @Test
    fun rotatesQuadFullCircleAndReordersPages() {
        val start = ScanQuad(
            NormalizedPoint(0.1, 0.2),
            NormalizedPoint(0.8, 0.2),
            NormalizedPoint(0.8, 0.9),
            NormalizedPoint(0.1, 0.9),
        )
        val rotated = (1..4).fold(start) { acc, _ -> DocumentScannerPolicy.rotateQuad90CW(acc) }
        assertEquals(start.tl.x, rotated.tl.x, 1e-6)
        assertEquals(start.tl.y, rotated.tl.y, 1e-6)
        assertEquals(listOf("b", "c", "a"), DocumentScannerPolicy.reorderPages(listOf("a", "b", "c"), 0, 2))
    }

    @Test
    fun capsLowMemoryDevicesAndFallsBackToGalleryWhenCameraUnavailable() {
        val low = DocumentScannerPolicy.evaluateDeviceCompatibility(hasCameraHardware = false, permissionGranted = false, ramGb = 2)
        assertEquals(1600, low.maxCaptureDim)
        assertTrue(low.galleryFallbackRequired)
        assertEquals(CameraPermissionState.NOT_FOUND, DocumentScannerPolicy.resolveCameraState(false, false, false))
    }
}
