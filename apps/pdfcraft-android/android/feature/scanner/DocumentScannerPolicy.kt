package com.pdfcraft.feature.scanner

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/**
 * PC-019: Pure Kotlin mirror of the on-device document scanner policy.
 *
 * Keeps Android camera permissions, device compatibility tiers, document
 * presets, quad geometry invariants, and multi-page reorder/delete rules in
 * lockstep with `src/scanner/scannerModel.ts`. Zero cloud scanning calls.
 */
enum class ScanPresetId(
    val label: String,
    val defaultMode: ScanColorMode,
    val defaultContrast: Int,
    val defaultBrightness: Int,
    val defaultShadowRemoval: Int,
    val defaultSharpness: Int,
    val recommendedPageSize: ScanOutputPageSize,
) {
    RECEIPT("Receipt", ScanColorMode.BW, 35, 8, 88, 55, ScanOutputPageSize.RECEIPT),
    NOTES("Notes", ScanColorMode.ENHANCED, 22, 6, 65, 38, ScanOutputPageSize.A4),
    BOOK("Book", ScanColorMode.GRAYSCALE, 18, 10, 82, 30, ScanOutputPageSize.A4),
    PRINTED("Printed page", ScanColorMode.ENHANCED, 28, 10, 76, 46, ScanOutputPageSize.A4),
}

enum class ScanColorMode { ORIGINAL, ENHANCED, GRAYSCALE, BW }

enum class ScanOutputPageSize { AUTO, A4, LETTER, RECEIPT }

enum class CameraPermissionState {
    IDLE,
    GRANTED,
    DENIED,
    NOT_FOUND,
    IN_USE,
    UNSUPPORTED,
}

data class NormalizedPoint(val x: Double, val y: Double)

data class ScanQuad(
    val tl: NormalizedPoint,
    val tr: NormalizedPoint,
    val br: NormalizedPoint,
    val bl: NormalizedPoint,
)

data class DeviceCompatibilityProfile(
    val maxCaptureDim: Int,
    val liveEdgeIntervalMs: Long,
    val cameraSupported: Boolean,
    val galleryFallbackRequired: Boolean,
)

object DocumentScannerPolicy {
    fun clamp01(value: Double): Double = if (value.isNaN()) 0.0 else value.coerceIn(0.0, 1.0)

    fun clampQuad(quad: ScanQuad): ScanQuad = ScanQuad(
        tl = NormalizedPoint(clamp01(quad.tl.x), clamp01(quad.tl.y)),
        tr = NormalizedPoint(clamp01(quad.tr.x), clamp01(quad.tr.y)),
        br = NormalizedPoint(clamp01(quad.br.x), clamp01(quad.br.y)),
        bl = NormalizedPoint(clamp01(quad.bl.x), clamp01(quad.bl.y)),
    )

    fun quadArea(quad: ScanQuad): Double {
        val pts = listOf(quad.tl, quad.tr, quad.br, quad.bl)
        var sum = 0.0
        for (i in 0..3) {
            val a = pts[i]
            val b = pts[(i + 1) % 4]
            sum += a.x * b.y - b.x * a.y
        }
        return abs(sum) * 0.5
    }

    private fun cross(o: NormalizedPoint, a: NormalizedPoint, b: NormalizedPoint): Double =
        (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)

    fun isConvexQuad(quad: ScanQuad, minArea: Double = 0.01): Boolean {
        val q = clampQuad(quad)
        val pts = listOf(q.tl, q.tr, q.br, q.bl)
        var sign = 0
        for (i in 0..3) {
            val c = cross(pts[i], pts[(i + 1) % 4], pts[(i + 2) % 4])
            if (abs(c) < 1e-6) return false
            val cur = if (c > 0) 1 else -1
            if (sign == 0) sign = cur else if (sign != cur) return false
        }
        return quadArea(q) >= minArea
    }

    fun rotateQuad90CW(quad: ScanQuad): ScanQuad {
        fun mapPt(p: NormalizedPoint) = NormalizedPoint(clamp01(1.0 - p.y), clamp01(p.x))
        return ScanQuad(
            tl = mapPt(quad.bl),
            tr = mapPt(quad.tl),
            br = mapPt(quad.tr),
            bl = mapPt(quad.br),
        )
    }

    fun computeOutputDimensions(
        sourceWidth: Int,
        sourceHeight: Int,
        quad: ScanQuad,
        maxDim: Int = 2200,
    ): Pair<Int, Int> {
        val sw = max(1, sourceWidth).toDouble()
        val sh = max(1, sourceHeight).toDouble()
        val q = clampQuad(quad)
        fun dist(a: NormalizedPoint, b: NormalizedPoint) =
            hypot((b.x - a.x) * sw, (b.y - a.y) * sh)
        var w = max(32, max(dist(q.tl, q.tr), dist(q.bl, q.br)).toInt())
        var h = max(32, max(dist(q.tl, q.bl), dist(q.tr, q.br)).toInt())
        val longest = max(w, h)
        if (longest > maxDim) {
            val scale = maxDim.toDouble() / longest.toDouble()
            w = max(32, (w * scale).toInt())
            h = max(32, (h * scale).toInt())
        }
        return w to h
    }

    fun evaluateDeviceCompatibility(
        hasCameraHardware: Boolean,
        permissionGranted: Boolean,
        ramGb: Int,
    ): DeviceCompatibilityProfile {
        val cameraOk = hasCameraHardware && permissionGranted
        val (maxDim, interval) = when {
            ramGb <= 2 -> 1600 to 650L
            ramGb >= 8 -> 2400 to 220L
            else -> 2000 to 360L
        }
        return DeviceCompatibilityProfile(
            maxCaptureDim = maxDim,
            liveEdgeIntervalMs = interval,
            cameraSupported = cameraOk,
            galleryFallbackRequired = !cameraOk,
        )
    }

    fun resolveCameraState(hasCameraHardware: Boolean, permissionDenied: Boolean, cameraInUse: Boolean): CameraPermissionState =
        when {
            !hasCameraHardware -> CameraPermissionState.NOT_FOUND
            permissionDenied -> CameraPermissionState.DENIED
            cameraInUse -> CameraPermissionState.IN_USE
            else -> CameraPermissionState.GRANTED
        }

    fun <T> reorderPages(pages: List<T>, fromIndex: Int, toIndex: Int): List<T> {
        if (fromIndex !in pages.indices || toIndex !in pages.indices || fromIndex == toIndex) {
            return pages.toList()
        }
        val next = pages.toMutableList()
        val moved = next.removeAt(fromIndex)
        next.add(toIndex, moved)
        return next
    }
}
