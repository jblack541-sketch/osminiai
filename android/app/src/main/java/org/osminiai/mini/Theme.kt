package org.osminiai.mini

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

object MiniColors {
    val Purple = Color(0xFF9B6BFF)
    val Teal = Color(0xFF2DD4BF)
    val Background = Color(0xFF0E0C1A)
    val Surface = Color(0xFF17142A)
    val SurfaceHigh = Color(0xFF221D3A)
    val Outline = Color(0xFF3A3358)
    val Text = Color(0xFFECE9F7)
    val Muted = Color(0xFF9D97B8)
    val Good = Color(0xFF34D399)
    val Warn = Color(0xFFFBBF24)
    val Bad = Color(0xFFF87171)
    /** Warm amber/gold used to highlight "needs you" items. */
    val Amber = Color(0xFFF59E0B)
    val AmberSurface = Color(0xFF2A2116)
}

private val scheme = darkColorScheme(
    primary = MiniColors.Purple,
    onPrimary = Color.White,
    primaryContainer = Color(0xFF3B2A6B),
    onPrimaryContainer = Color(0xFFE6DCFF),
    secondary = MiniColors.Teal,
    onSecondary = Color(0xFF00201C),
    secondaryContainer = Color(0xFF134E48),
    onSecondaryContainer = Color(0xFFB7F5EA),
    background = MiniColors.Background,
    onBackground = MiniColors.Text,
    surface = MiniColors.Surface,
    onSurface = MiniColors.Text,
    surfaceVariant = MiniColors.SurfaceHigh,
    onSurfaceVariant = MiniColors.Muted,
    surfaceContainer = MiniColors.Surface,
    surfaceContainerHigh = MiniColors.SurfaceHigh,
    surfaceContainerHighest = Color(0xFF2A2446),
    outline = MiniColors.Outline,
    outlineVariant = Color(0xFF2A2446),
    error = MiniColors.Bad,
)

@Composable
fun MiniTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = scheme, typography = Typography(), content = content)
}

@Composable
fun MiniAvatar(size: Dp, modifier: Modifier = Modifier) {
    Box(
        modifier
            .size(size)
            .clip(CircleShape)
            .background(Color(0xFF1B1730))
            .border(2.dp, Brush.sweepGradient(listOf(MiniColors.Purple, MiniColors.Teal, MiniColors.Purple)), CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        Image(
            painter = painterResource(R.drawable.mini_avatar),
            contentDescription = "Mini",
            contentScale = ContentScale.Fit,
            modifier = Modifier.padding(size * 0.08f).size(size),
        )
    }
}

/** Deterministic pleasant colour per bot name. */
fun botColor(bot: String): Color {
    val palette = listOf(
        Color(0xFF9B6BFF), Color(0xFF2DD4BF), Color(0xFFF472B6), Color(0xFF60A5FA),
        Color(0xFFFBBF24), Color(0xFF34D399), Color(0xFFFB923C), Color(0xFFA78BFA),
    )
    return palette[(bot.hashCode() and 0x7fffffff) % palette.size]
}
