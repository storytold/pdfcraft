package io.github.dikshant363.pdfcraft.core.designsystem

import android.os.Build
import android.provider.Settings
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import io.github.dikshant363.pdfcraft.core.model.ThemeMode

/**
 * PdfCraft brand color palettes aligned with existing `Theme.kt` and `src/index.css`.
 * Supports Dark, Light, System themes, and opt-in Android 12+ (API 31+) Dynamic Color.
 */
val PdfCraftLightColorScheme: ColorScheme = lightColorScheme(
    primary = Color(0xFF0265DC),
    onPrimary = Color(0xFFFFFFFF),
    primaryContainer = Color(0xFFD8E8FF),
    onPrimaryContainer = Color(0xFF001C3B),
    secondary = Color(0xFF147AF3),
    onSecondary = Color(0xFFFFFFFF),
    secondaryContainer = Color(0xFFE5F0FF),
    onSecondaryContainer = Color(0xFF0A2A52),
    tertiary = Color(0xFF3B63FB),
    onTertiary = Color(0xFFFFFFFF),
    background = Color(0xFFFFFFFF),
    onBackground = Color(0xFF202020),
    surface = Color(0xFFFFFFFF),
    onSurface = Color(0xFF202020),
    surfaceVariant = Color(0xFFF4F4F4),
    onSurfaceVariant = Color(0xFF5E5E5E),
    surfaceContainerLowest = Color(0xFFFFFFFF),
    surfaceContainerLow = Color(0xFFFAFAFA),
    surfaceContainer = Color(0xFFF4F4F4),
    surfaceContainerHigh = Color(0xFFE9E9E9),
    surfaceContainerHighest = Color(0xFFE1E1E1),
    outline = Color(0xFFD5D5D5),
    outlineVariant = Color(0xFFE6E6E6),
    error = Color(0xFFD7373F),
    onError = Color(0xFFFFFFFF),
    errorContainer = Color(0xFFFFDAD9),
    onErrorContainer = Color(0xFF410004),
    scrim = Color(0x66000000),
)

val PdfCraftDarkColorScheme: ColorScheme = darkColorScheme(
    primary = Color(0xFF5EAAF7),
    onPrimary = Color(0xFF001E3F),
    primaryContainer = Color(0xFF0265DC),
    onPrimaryContainer = Color(0xFFE3F1FF),
    secondary = Color(0xFF7CB9F8),
    onSecondary = Color(0xFF002348),
    secondaryContainer = Color(0xFF203854),
    onSecondaryContainer = Color(0xFFD8E8FF),
    tertiary = Color(0xFF4B75FF),
    onTertiary = Color(0xFFFFFFFF),
    background = Color(0xFF000000),
    onBackground = Color(0xFFFFFFFF),
    surface = Color(0xFF1D1D1D),
    onSurface = Color(0xFFFFFFFF),
    surfaceVariant = Color(0xFF2A2A2A),
    onSurfaceVariant = Color(0xFFB2B2B2),
    surfaceContainerLowest = Color(0xFF000000),
    surfaceContainerLow = Color(0xFF141414),
    surfaceContainer = Color(0xFF1D1D1D),
    surfaceContainerHigh = Color(0xFF2A2A2A),
    surfaceContainerHighest = Color(0xFF303030),
    outline = Color(0xFF4B4B4B),
    outlineVariant = Color(0xFF353535),
    error = Color(0xFFF2545B),
    onError = Color(0xFF3A0005),
    errorContainer = Color(0xFF6B1419),
    onErrorContainer = Color(0xFFFFDAD9),
    scrim = Color(0x99000000),
)

@Immutable
data class PdfCraftExtendedColors(
    val isDark: Boolean,
    val deskBackground: Color,
    val pageCard: Color,
    val pageEdge: Color,
    val toastBackground: Color,
    val onToast: Color,
    val reducedMotion: Boolean,
)

private val LocalPdfCraftExtendedColors = staticCompositionLocalOf {
    PdfCraftExtendedColors(
        isDark = false,
        deskBackground = Color(0xFFE1E1E1),
        pageCard = Color(0xFFE6E6E6),
        pageEdge = Color(0x1F000000),
        toastBackground = Color(0xFF474747),
        onToast = Color(0xFFFFFFFF),
        reducedMotion = false,
    )
}

object PdfCraftThemeTokens {
    val extended: PdfCraftExtendedColors
        @Composable
        @ReadOnlyComposable
        get() = LocalPdfCraftExtendedColors.current
}

/**
 * Root theme honoring Dark / Light / System preference, Android 12+ opt-in Dynamic Color,
 * and system reduced-motion setting (`ANIMATOR_DURATION_SCALE == 0f`).
 */
@Composable
fun PdfCraftTheme(
    themeMode: ThemeMode = ThemeMode.SYSTEM,
    useDynamicColor: Boolean = false,
    bodyFontFamily: FontFamily = FontFamily.SansSerif,
    content: @Composable () -> Unit,
) {
    val darkTheme = when (themeMode) {
        ThemeMode.SYSTEM -> isSystemInDarkTheme()
        ThemeMode.LIGHT -> false
        ThemeMode.DARK -> true
    }
    val context = LocalContext.current
    val colorScheme = if (useDynamicColor && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        if (darkTheme) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
    } else {
        if (darkTheme) PdfCraftDarkColorScheme else PdfCraftLightColorScheme
    }

    val reducedMotion = runCatching {
        Settings.Global.getFloat(
            context.contentResolver,
            Settings.Global.ANIMATOR_DURATION_SCALE,
            1f,
        ) == 0f
    }.getOrDefault(false)

    val extended = PdfCraftExtendedColors(
        isDark = darkTheme,
        deskBackground = if (darkTheme) Color(0xFF000000) else Color(0xFFE1E1E1),
        pageCard = if (darkTheme) Color(0xFF303030) else Color(0xFFE6E6E6),
        pageEdge = if (darkTheme) Color.Transparent else Color(0x1F000000),
        toastBackground = Color(0xFF474747),
        onToast = Color(0xFFFFFFFF),
        reducedMotion = reducedMotion,
    )

    CompositionLocalProvider(LocalPdfCraftExtendedColors provides extended) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography = pdfCraftTypography(bodyFontFamily),
            shapes = PdfCraftShapes,
            content = content,
        )
    }
}
