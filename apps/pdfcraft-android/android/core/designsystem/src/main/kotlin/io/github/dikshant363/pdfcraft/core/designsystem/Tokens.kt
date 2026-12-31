package io.github.dikshant363.pdfcraft.core.designsystem

import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/**
 * PdfCraft Material 3 Expressive Design Tokens (PC-004).
 *
 * Asset compliance (AGENTS.md §1):
 * - Fonts map to open-licensed `Inter` (OFL-1.1) when wired by `:app` resources; defaults
 *   safely to `FontFamily.SansSerif` inside previews/modules without font resources.
 * - Icons are mapped semantically to Lucide vectors (zero Adobe icons or graphics).
 */

object PdfCraftSpacing {
    val none: Dp = 0.dp
    val xxs: Dp = 2.dp
    val xs: Dp = 4.dp
    val sm: Dp = 8.dp
    val md: Dp = 12.dp
    val lg: Dp = 16.dp
    val xl: Dp = 20.dp
    val xxl: Dp = 24.dp
    val xxxl: Dp = 32.dp
    val section: Dp = 40.dp

    /** WCAG / Material minimum interactive touch target. */
    val minTouchTarget: Dp = 48.dp

    /** Adaptive layout breakpoints & pane spacing (matches WindowSizeClass). */
    val mediumBreakpoint: Dp = 600.dp
    val expandedBreakpoint: Dp = 840.dp
    val railWidth: Dp = 80.dp
    val inspectorPaneWidth: Dp = 340.dp
    val paneGap: Dp = 16.dp
    val contentMaxWidth: Dp = 1040.dp
}

object PdfCraftRadius {
    val xs: Dp = 6.dp
    val sm: Dp = 10.dp
    val md: Dp = 14.dp
    val lg: Dp = 20.dp
    val xl: Dp = 28.dp
    val pill: Dp = 999.dp
}

val PdfCraftShapes = Shapes(
    extraSmall = RoundedCornerShape(PdfCraftRadius.xs),
    small = RoundedCornerShape(PdfCraftRadius.sm),
    medium = RoundedCornerShape(PdfCraftRadius.md),
    large = RoundedCornerShape(PdfCraftRadius.lg),
    extraLarge = RoundedCornerShape(PdfCraftRadius.xl),
)

@Immutable
object PdfCraftMotion {
    const val SHORT_DURATION_MS = 180
    const val MEDIUM_DURATION_MS = 280
    const val LONG_DURATION_MS = 380

    fun <T> expressiveSpatial(reducedMotion: Boolean = false): AnimationSpec<T> =
        if (reducedMotion) tween(durationMillis = 0)
        else spring(dampingRatio = 0.82f, stiffness = Spring.StiffnessMediumLow)

    fun <T> expressiveEffects(reducedMotion: Boolean = false): AnimationSpec<T> =
        if (reducedMotion) tween(durationMillis = 0)
        else tween(durationMillis = MEDIUM_DURATION_MS, easing = FastOutSlowInEasing)

    fun <T> snappyFeedback(reducedMotion: Boolean = false): AnimationSpec<T> =
        if (reducedMotion) tween(durationMillis = 0)
        else tween(durationMillis = SHORT_DURATION_MS, easing = FastOutSlowInEasing)
}

/**
 * Brand tool hues preserved 1:1 from existing `Theme.kt` and `src/theme.ts`.
 */
@Immutable
object PdfCraftToolHues {
    val combine = Color(0xFF8F8CF5)
    val compress = Color(0xFF3CC8C2)
    val protect = Color(0xFF8F8CF5)
    val organize = Color(0xFF9FD848)
    val crop = Color(0xFF6E9BF2)
    val ocr = Color(0xFF5BCB6B)
    val create = Color(0xFFF2615C)
    val text = Color(0xFFF2A93B)
    val scan = Color(0xFF3CC8C2)
    val read = Color(0xFF6E9BF2)
    val edit = Color(0xFFEC5BA6)
    val export = Color(0xFFF2615C)
    val sign = Color(0xFF9B7CF2)
    val comment = Color(0xFFF2A93B)
    val redact = Color(0xFFF2615C)

    fun tileTint(hue: Color, dark: Boolean): Color {
        val factor = if (dark) 0.22f else 0.12f
        val baseR = if (dark) 0.07f else 0.88f
        val baseG = if (dark) 0.07f else 0.88f
        val baseB = if (dark) 0.09f else 0.88f
        return Color(
            red = (hue.red * factor + baseR).coerceIn(0f, 1f),
            green = (hue.green * factor + baseG).coerceIn(0f, 1f),
            blue = (hue.blue * factor + baseB).coerceIn(0f, 1f),
            alpha = 1f,
        )
    }
}

/**
 * Semantic icon identifiers mapped to Lucide vector resources in `:app`
 * (`AGENTS.md §1.1`: zero Adobe iconography).
 */
enum class PdfCraftIcon {
    HOME,
    FILES,
    TOOLS,
    SEARCH,
    SETTINGS,
    BACK,
    CLOSE,
    ADD,
    SCAN,
    OCR,
    EXPORT,
    COMBINE,
    COMPRESS,
    ORGANIZE,
    CROP,
    PROTECT,
    SIGN,
    COMMENT,
    EDIT,
    READ_ALOUD,
    WARNING,
    ERROR,
    CHECK,
    CANCEL,
    SYNC,
    AI_LOCAL,
    DOCUMENT,
    FOLDER,
    MORE,
}

fun pdfCraftTypography(bodyFamily: FontFamily = FontFamily.SansSerif): Typography = Typography(
    displaySmall = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.SemiBold,
        fontSize = 34.sp,
        lineHeight = 40.sp,
        letterSpacing = (-0.5).sp,
    ),
    headlineMedium = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.SemiBold,
        fontSize = 26.sp,
        lineHeight = 32.sp,
        letterSpacing = (-0.25).sp,
    ),
    headlineSmall = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.SemiBold,
        fontSize = 22.sp,
        lineHeight = 28.sp,
    ),
    titleLarge = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.SemiBold,
        fontSize = 18.sp,
        lineHeight = 24.sp,
    ),
    titleMedium = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.Medium,
        fontSize = 16.sp,
        lineHeight = 22.sp,
        letterSpacing = 0.1.sp,
    ),
    titleSmall = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.Medium,
        fontSize = 14.sp,
        lineHeight = 20.sp,
        letterSpacing = 0.1.sp,
    ),
    bodyLarge = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.Normal,
        fontSize = 16.sp,
        lineHeight = 24.sp,
    ),
    bodyMedium = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.Normal,
        fontSize = 14.sp,
        lineHeight = 20.sp,
    ),
    bodySmall = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        letterSpacing = 0.2.sp,
    ),
    labelLarge = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.SemiBold,
        fontSize = 14.sp,
        lineHeight = 20.sp,
        letterSpacing = 0.1.sp,
    ),
    labelMedium = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.Medium,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        letterSpacing = 0.3.sp,
    ),
    labelSmall = TextStyle(
        fontFamily = bodyFamily,
        fontWeight = FontWeight.Medium,
        fontSize = 11.sp,
        lineHeight = 14.sp,
        letterSpacing = 0.4.sp,
    ),
)
